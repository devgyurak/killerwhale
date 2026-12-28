//! Lets agents go on that a usage limit has stopped, once it is over.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::agent::Agent;
use kw_core::comeback::{Comeback, stopped_since, time_of};
use kw_core::id::AgentId;
use kw_core::limits::Limits;
use kw_core::project::Millis;

use crate::api::Failure;
use crate::prompts::{Text, Unsent};

struct Wait {
    since: Millis,
    comeback: Comeback,
    /// It was told, or our text is on its line. Another one would only be in the way.
    is_done: bool,
}

#[derive(Default)]
struct Inner {
    /// None while the user has not said whether they want it.
    choice: Option<bool>,
    /// How often it was taken back.
    noes: u64,
    waits: HashMap<AgentId, Wait>,
    /// Those that are being told just now.
    under_way: HashSet<AgentId>,
}

#[derive(Default)]
pub struct Comebacks {
    inner: Mutex<Inner>,
    /// Held while an agent is told to go on, and while the user changes their mind.
    telling: Mutex<()>,
}

/// An agent that can go on now, and since when its limit has stopped it. Another limit can stop it before it is told.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Due {
    pub agent: AgentId,
    since: Millis,
}

/// Nobody else tells this agent as long as it is there.
pub struct UnderWay {
    comebacks: Arc<Comebacks>,
    agent: AgentId,
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.comebacks.inner().under_way.remove(&self.agent);
    }
}

impl Comebacks {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_on(&self) -> bool {
        self.inner().choice == Some(true)
    }

    /// Nobody can turn it off as long as this is held. None when it is off.
    pub fn permit(&self) -> Option<MutexGuard<'_, ()>> {
        let telling = self.telling.lock().unwrap_or_else(PoisonError::into_inner);
        self.is_on().then_some(telling)
    }

    pub fn set(&self, choice: Option<bool>) {
        let _telling = self.telling.lock().unwrap_or_else(PoisonError::into_inner);
        let mut inner = self.inner();
        inner.choice = choice;
        inner.noes += u64::from(choice != Some(true));
    }

    /// Writes the choice down with `save`. A no counts before it is written, so that nobody is told to go on in between.
    /// Whether it was written has to be told with [`Self::set`].
    pub fn change<T>(&self, choice: Option<bool>, save: impl FnOnce() -> T) -> T {
        if choice != Some(true) {
            self.set(choice);
        }
        save()
    }

    /// Those that go on by themselves, the next one first.
    pub fn all(&self) -> Vec<Comeback> {
        self.waiting(Some(true))
    }

    /// Those that would if the user wanted it, who has not said so yet.
    pub fn unasked(&self) -> Vec<Comeback> {
        self.waiting(None)
    }

    fn waiting(&self, choice: Option<bool>) -> Vec<Comeback> {
        let inner = self.inner();
        if inner.choice != choice {
            return Vec::new();
        }
        let mut all: Vec<_> =
            inner.waits.values().filter(|wait| !wait.is_done).map(|wait| wait.comeback.clone()).collect();
        all.sort_by(|a, b| (a.at, &a.agent).cmp(&(b.at, &b.agent)));
        all
    }

    /// Takes note of who was stopped, and tells who can go on now. The limits show the next window as soon as one is over,
    /// so the time is kept as it was. That is so after a no as well, because the user can change their mind.
    pub fn follow(&self, agents: &[Agent], limits: &[Limits], now: Millis) -> Vec<Due> {
        let mut inner = self.inner();
        let mut before = std::mem::take(&mut inner.waits);
        for agent in agents.iter().filter(|agent| agent.session.is_some()) {
            let Some(since) = stopped_since(agent) else { continue };
            let known = before.remove(&agent.id).filter(|wait| wait.since == since);
            let new = || {
                let at = time_of(limits.iter().find(|limits| limits.kind == agent.kind)?, since)?;
                let comeback = Comeback { agent: agent.id.clone(), at, trouble: None };
                Some(Wait { since, comeback, is_done: false })
            };
            if let Some(wait) = known.or_else(new) {
                inner.waits.insert(agent.id.clone(), wait);
            }
        }
        if inner.choice != Some(true) {
            return Vec::new();
        }
        let is_free = |wait: &&Wait| !inner.under_way.contains(&wait.comeback.agent);
        let due = inner.waits.values().filter(|wait| !wait.is_done && wait.comeback.at <= now).filter(is_free);
        due.map(|wait| Due { agent: wait.comeback.agent.clone(), since: wait.since }).collect()
    }

    /// None when somebody tells it already. It takes long when its program does not read.
    pub fn begin(self: &Arc<Self>, due: &Due) -> Option<UnderWay> {
        let is_new = self.inner().under_way.insert(due.agent.clone());
        is_new.then(|| UnderWay { comebacks: self.clone(), agent: due.agent.clone() })
    }

    /// Tells an agent to go on with `send`, which asks for the permit whenever it types something. `look` says since when
    /// it is stopped now, unless its screen does not allow that: a list can open between the text and Enter.
    pub fn tell<'a>(
        &'a self,
        due: &Due,
        look: impl Fn() -> Result<Option<Millis>, Failure>,
        send: impl FnOnce(&AgentId, &dyn Fn() -> Option<MutexGuard<'a, ()>>) -> Result<(), Unsent>,
    ) {
        let Due { agent: id, since } = due;
        let since = *since;
        let noes = {
            let inner = self.inner();
            // Another limit can have stopped it since, or somebody else has told it.
            if !inner.waits.get(id).is_some_and(|wait| wait.since == since && !wait.is_done) {
                return;
            }
            inner.noes
        };
        // The user may have said no while another one was told.
        if !self.is_on() {
            return;
        }
        let is_held = Cell::new(false);
        let obstacle = Cell::new(None);
        let permit = || {
            let why = match look() {
                Ok(now) if now == Some(since) => None,
                // It has gone on by itself, or another limit has stopped it, which is not over yet.
                Ok(_) => Some("it is not stopped by the same limit any more".to_owned()),
                Err(failure) => Some(failure.message),
            };
            if why.is_some() {
                obstacle.set(why);
                is_held.set(true);
                return None;
            }
            // After a no and another yes the line has to be looked at once more.
            let permit = self.permit().filter(|_| self.inner().noes == noes);
            is_held.set(permit.is_none());
            permit
        };
        match send(id, &permit) {
            // After a no in the middle of it the agent waits as before, for a user who changes their mind once more.
            // It is tried again also when a list was open or the program was too slow, once its line is empty.
            Err(unsent) if unsent.text != Text::Typed || is_held.get() => {
                let why = obstacle.take().unwrap_or(unsent.failure.message);
                self.settle(id, since, |wait| wait.comeback.trouble = Some(why));
            }
            // Otherwise the text is on its line, where the user sees it.
            _ => self.settle(id, since, |wait| wait.is_done = true),
        }
    }

    /// The wait that began then. The agent can have been stopped once more while it was told, and that is another one.
    fn settle(&self, agent: &AgentId, since: Millis, change: impl FnOnce(&mut Wait)) {
        if let Some(wait) = self.inner().waits.get_mut(agent).filter(|wait| wait.since == since) {
            change(wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;
    use crate::api::FailureKind;

    fn agent() -> Agent {
        let status = json!({ "activity": { "done": "failed" }, "source": "hook", "since": 100, "updated": 100, "seen": true, "pending": null });
        let agent = json!({ "id": "ag_1", "kind": "claude", "session": "se_1", "workspace": null, "cwd": "/code", "conversation": null, "pid": null, "status": status, "started_at": 1, "ended_at": null, "limited": 100 });
        serde_json::from_value(agent).unwrap()
    }

    fn limits(used: u8, resets_at: Millis) -> Vec<Limits> {
        let window = json!({ "minutes": 300, "used_percent": used, "resets_at": resets_at, "model": null });
        let limits = json!([{ "kind": "claude", "windows": [window], "plan": null, "updated": 0 }]);
        serde_json::from_value(limits).unwrap()
    }

    #[rstest]
    #[case::yes(&[true], 1)]
    #[case::yes_after_no(&[false, true], 1)]
    #[case::no(&[false], 0)]
    #[case::no_after_yes(&[true, false], 0)]
    fn given_agent_that_waits_when_answering_after_its_limit_is_over_then_only_the_last_answer_counts(
        #[case] answers: &[bool],
        #[case] expected: usize,
    ) {
        // Given
        let (agents, comebacks) = ([agent()], Comebacks::default());
        comebacks.follow(&agents, &limits(100, 900), 200);
        // The plan has its next window.
        comebacks.follow(&agents, &limits(2, 18_000_000), 70_000);

        // When
        answers.iter().for_each(|answer| {
            comebacks.set(Some(*answer));
            comebacks.follow(&agents, &limits(2, 18_000_000), 70_100);
        });

        // Then
        let due = comebacks.follow(&agents, &limits(2, 18_000_000), 70_200);
        assert_eq!((due.len(), comebacks.all().len()), (expected, expected));
        assert!(comebacks.unasked().is_empty());
    }

    #[test]
    fn given_agent_that_is_being_told_when_the_user_says_no_then_the_no_counts_only_after_that() {
        // Given
        let comebacks = Comebacks::default();
        comebacks.set(Some(true));
        let permit = comebacks.permit();
        let (tell, heard) = std::sync::mpsc::channel();

        // When
        let (early, late) = std::thread::scope(|scope| {
            scope.spawn(|| {
                comebacks.set(Some(false));
                tell.send(()).unwrap();
            });
            let early = heard.recv_timeout(std::time::Duration::from_millis(100)).is_ok();
            drop(permit);
            (early, heard.recv_timeout(std::time::Duration::from_secs(10)).is_ok())
        });

        // Then
        assert_eq!((early, late, comebacks.permit().is_none()), (false, true, true));
    }

    /// The limits of all of them are over, and the user wants that they go on.
    fn due(names: &[&str]) -> (Comebacks, Vec<Agent>, Vec<Due>) {
        let named = |name: &&str| Agent { id: AgentId::new(*name), ..agent() };
        let (comebacks, agents) = (Comebacks::default(), names.iter().map(named).collect::<Vec<_>>());
        comebacks.set(Some(true));
        comebacks.follow(&agents, &limits(100, 900), 200);
        let mut due = comebacks.follow(&agents, &limits(2, 18_000_000), 70_000);
        due.sort();
        (comebacks, agents, due)
    }

    fn unsent(text: Text) -> Unsent {
        Unsent { failure: Failure::new(FailureKind::Conflict, "not now"), text }
    }

    #[test]
    fn given_two_that_can_go_on_when_the_user_says_no_after_one_then_the_other_is_not_told() {
        // Given
        let (comebacks, _, due) = due(&["ag_1", "ag_2"]);
        let told = Mutex::new(Vec::new());

        // When
        due.iter().for_each(|id| {
            comebacks.tell(
                id,
                || Ok(Some(100)),
                |id, permit| {
                    drop(permit().ok_or_else(|| unsent(Text::NotTyped))?);
                    told.lock().unwrap().push(id.to_string());
                    comebacks.set(Some(false));
                    Ok(())
                },
            );
        });

        // Then
        assert_eq!((due.len(), told.into_inner().unwrap().len()), (2, 1));
    }

    #[test]
    fn given_agent_that_is_being_told_when_another_one_can_go_on_then_only_that_one_is_due() {
        // Given
        let (comebacks, agents, due) = due(&["ag_1", "ag_2"]);
        let comebacks = Arc::new(comebacks);
        let follow = || comebacks.follow(&agents, &limits(2, 18_000_000), 70_100);

        // When
        let under_way = comebacks.begin(&due[0]);
        let meanwhile = (comebacks.begin(&due[0]).is_none(), follow());
        // Also when there was no thread for it.
        drop(under_way);

        // Then
        assert_eq!((meanwhile, follow().len()), ((true, vec![due[1].clone()]), 2));
    }

    #[test]
    fn given_text_that_was_typed_when_the_user_says_no_and_yes_before_enter_then_it_is_not_submitted() {
        // Given
        let (comebacks, agents, due) = due(&["ag_1"]);
        let permits = Mutex::new(Vec::new());

        // When
        comebacks.tell(
            &due[0],
            || Ok(Some(100)),
            |_, permit| {
                permits.lock().unwrap().push(permit().is_some());
                comebacks.set(Some(false));
                comebacks.set(Some(true));
                permits.lock().unwrap().push(permit().is_some());
                Err(unsent(Text::Typed))
            },
        );

        // Then
        assert_eq!(permits.into_inner().unwrap(), [true, false]);
        assert_eq!(comebacks.follow(&agents, &limits(2, 18_000_000), 70_100).len(), 1);
    }

    #[test]
    fn given_agent_that_is_being_told_when_a_limit_stops_it_once_more_then_it_waits_for_the_end_of_that_one() {
        // Given
        let (comebacks, mut agents, due) = due(&["ag_1"]);

        // When
        comebacks.tell(
            &due[0],
            || Ok(Some(100)),
            |_, _| {
                (agents[0].status.since, agents[0].limited) = (71_000, Some(71_000));
                comebacks.follow(&agents, &limits(100, 90_000), 71_100);
                Ok(())
            },
        );

        // Then
        let next = Due { since: 71_000, ..due[0].clone() };
        assert_eq!(comebacks.follow(&agents, &limits(2, 18_000_000), 200_000), [next]);
    }

    #[test]
    fn given_agent_that_was_told_when_somebody_who_saw_it_due_before_tells_it_then_it_is_not_told_twice() {
        // Given
        let (comebacks, _, due) = due(&["ag_1"]);
        let told = Cell::new(0);
        let tell = || {
            comebacks.tell(
                &due[0],
                || Ok(Some(100)),
                |_, _| {
                    told.set(told.get() + 1);
                    Ok(())
                },
            );
        };
        tell();

        // When
        tell();

        // Then
        assert_eq!(told.get(), 1);
    }

    #[test]
    fn given_another_limit_has_stopped_the_agent_before_it_is_told_when_telling_it_then_that_one_is_not_taken_for_over()
    {
        // Given
        let (comebacks, mut agents, due) = due(&["ag_1"]);
        (agents[0].status.since, agents[0].limited) = (71_000, Some(71_000));
        comebacks.follow(&agents, &limits(100, 90_000), 71_100);
        let mut is_told = false;

        // When
        comebacks.tell(
            &due[0],
            || Ok(Some(71_000)),
            |_, _| {
                is_told = true;
                Ok(())
            },
        );

        // Then
        assert_eq!((is_told, comebacks.all().len()), (false, 1));
    }

    #[rstest]
    #[case::another_limit(Some(71_000))]
    #[case::gone_on_by_itself(None)]
    fn given_agent_that_is_not_stopped_by_that_limit_any_more_when_telling_it_to_go_on_then_nothing_is_typed(
        #[case] now: Option<Millis>,
    ) {
        // Given
        let (comebacks, _, due) = due(&["ag_1"]);
        let permits = Mutex::new(Vec::new());

        // When
        comebacks.tell(
            &due[0],
            || Ok(now),
            |_, permit| {
                permits.lock().unwrap().push(permit().is_some());
                Err(unsent(Text::NotTyped))
            },
        );

        // Then
        assert_eq!(permits.into_inner().unwrap(), [false]);
    }

    #[rstest]
    #[case::before_the_text(&[false], Text::NotTyped)]
    #[case::before_enter(&[true, false], Text::Typed)]
    fn given_agent_that_opens_a_list_when_telling_it_to_go_on_then_nothing_more_is_typed_and_it_is_tried_again(
        #[case] looks: &[bool],
        #[case] text: Text,
    ) {
        // Given
        let (comebacks, agents, due) = due(&["ag_1"]);
        let is_free = Mutex::new(looks.iter());
        let asks = || Failure::new(FailureKind::Conflict, "it asks something");
        let look = || is_free.lock().unwrap().next().filter(|is_free| **is_free).map(|_| Some(100)).ok_or_else(asks);
        let permits = Mutex::new(Vec::new());

        // When
        comebacks.tell(&due[0], look, |_, permit| {
            permits.lock().unwrap().extend(looks.iter().map(|_| permit().is_some()));
            Err(unsent(text))
        });

        // Then
        assert_eq!(permits.into_inner().unwrap(), looks);
        assert_eq!(comebacks.follow(&agents, &limits(2, 18_000_000), 70_100).len(), 1);
        let trouble = comebacks.all().into_iter().find_map(|next| next.trouble);
        assert_eq!(trouble.as_deref(), Some("it asks something"));
    }

    #[rstest]
    #[case::no_before_enter(false, Text::Typed, 1)]
    #[case::somebody_types_there(true, Text::Typed, 0)]
    #[case::program_that_does_not_read(true, Text::Unread, 1)]
    fn given_text_that_was_typed_but_not_submitted_when_the_user_wants_it_again_then_not_when_somebody_types_there(
        #[case] still_wanted: bool,
        #[case] text: Text,
        #[case] expected: usize,
    ) {
        // Given
        let (comebacks, agents, due) = due(&["ag_1"]);

        // When
        comebacks.tell(
            &due[0],
            || Ok(Some(100)),
            |_, permit| {
                comebacks.set(Some(still_wanted));
                drop(permit());
                Err(unsent(text))
            },
        );
        comebacks.set(Some(true));

        // Then
        assert_eq!(comebacks.follow(&agents, &limits(2, 18_000_000), 70_100).len(), expected);
    }

    #[rstest]
    #[case::no(Some(false), false)]
    #[case::yes(Some(true), true)]
    fn given_agents_that_go_on_when_the_choice_is_being_written_then_a_no_counts_already(
        #[case] choice: Option<bool>,
        #[case] expected: bool,
    ) {
        // Given
        let comebacks = Comebacks::default();
        comebacks.set(Some(true));

        // When
        let is_permitted = comebacks.change(choice, || comebacks.permit().is_some());

        // Then
        assert_eq!(is_permitted, expected);
    }
}
