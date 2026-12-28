//! Lets agents go on that a usage limit has stopped, once it is over.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kw_core::agent::Agent;
use kw_core::comeback::{Comeback, stopped_since, time_of};
use kw_core::id::AgentId;
use kw_core::limits::Limits;
use kw_core::project::Millis;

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
}

#[derive(Default)]
pub struct Comebacks {
    inner: Mutex<Inner>,
    /// Held while an agent is told to go on, and while the user changes their mind.
    telling: Mutex<()>,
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
    pub fn follow(&self, agents: &[Agent], limits: &[Limits], now: Millis) -> Vec<AgentId> {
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
        let due = inner.waits.values().filter(|wait| !wait.is_done && wait.comeback.at <= now);
        due.map(|wait| wait.comeback.agent.clone()).collect()
    }

    /// Tells these to go on with `send`, which asks for the permit whenever it types something.
    pub fn tell<'a>(
        &'a self,
        due: &[AgentId],
        send: impl Fn(&AgentId, &dyn Fn() -> Option<MutexGuard<'a, ()>>) -> Result<(), Unsent> + Sync,
    ) {
        // All at once, because a terminal whose program does not read takes long, and the others must not wait for it.
        std::thread::scope(|scope| due.iter().for_each(|id| drop(scope.spawn(|| self.tell_one(id, &send)))));
    }

    fn tell_one<'a>(
        &'a self,
        id: &AgentId,
        send: &impl Fn(&AgentId, &dyn Fn() -> Option<MutexGuard<'a, ()>>) -> Result<(), Unsent>,
    ) {
        let noes = self.inner().noes;
        // The user may have said no while another one was told.
        if !self.is_on() {
            return;
        }
        let is_refused = Cell::new(false);
        let permit = || {
            // After a no and another yes the line has to be looked at once more.
            let permit = self.permit().filter(|_| self.inner().noes == noes);
            is_refused.set(permit.is_none());
            permit
        };
        match send(id, &permit) {
            // After a no in the middle of it the agent waits as before, for a user who changes their mind once more.
            // It is tried again also when the program was too slow, once its line is empty.
            Err(unsent) if unsent.text != Text::Typed || is_refused.get() => self.not_told(id, unsent.failure.message),
            // Otherwise the text is on its line, where the user sees it.
            _ => self.told(id),
        }
    }

    fn told(&self, agent: &AgentId) {
        if let Some(wait) = self.inner().waits.get_mut(agent) {
            wait.is_done = true;
        }
    }

    fn not_told(&self, agent: &AgentId, why: String) {
        if let Some(wait) = self.inner().waits.get_mut(agent) {
            wait.comeback.trouble = Some(why);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Condvar;
    use std::time::Duration;

    use rstest::rstest;
    use serde_json::json;

    use super::*;
    use crate::api::{Failure, FailureKind};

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
    fn due(names: &[&str]) -> (Comebacks, Vec<Agent>, Vec<AgentId>) {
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
        let (no, is_said) = std::sync::mpsc::channel();
        let is_said = Mutex::new(is_said);

        // When
        comebacks.tell(&due, |id, permit| {
            // The second one gets its turn only after the no.
            (*id == due[1]).then(|| is_said.lock().unwrap().recv_timeout(Duration::from_secs(10)).unwrap());
            drop(permit().ok_or_else(|| unsent(Text::NotTyped))?);
            told.lock().unwrap().push(id.to_string());
            comebacks.set(Some(false));
            no.send(()).unwrap();
            Ok(())
        });

        // Then
        assert_eq!((due.len(), told.into_inner().unwrap().len()), (2, 1));
    }

    #[test]
    fn given_two_that_can_go_on_when_the_program_of_one_does_not_read_then_the_other_is_told_meanwhile() {
        // Given
        let (comebacks, _, due) = due(&["ag_1", "ag_2"]);
        let under_way = (Mutex::new(0), Condvar::new());

        // When
        comebacks.tell(&due, |_, _| {
            *under_way.0.lock().unwrap() += 1;
            under_way.1.notify_all();
            // Neither of them ends before the other one is under way.
            let count = under_way.0.lock().unwrap();
            let waited = under_way.1.wait_timeout_while(count, Duration::from_secs(10), |count| *count < 2).unwrap().1;
            (!waited.timed_out()).then_some(()).ok_or_else(|| unsent(Text::NotTyped))
        });

        // Then
        assert!(comebacks.all().is_empty());
    }

    #[test]
    fn given_text_that_was_typed_when_the_user_says_no_and_yes_before_enter_then_it_is_not_submitted() {
        // Given
        let (comebacks, agents, due) = due(&["ag_1"]);
        let permits = Mutex::new(Vec::new());

        // When
        comebacks.tell(&due, |_, permit| {
            permits.lock().unwrap().push(permit().is_some());
            comebacks.set(Some(false));
            comebacks.set(Some(true));
            permits.lock().unwrap().push(permit().is_some());
            Err(unsent(Text::Typed))
        });

        // Then
        assert_eq!(permits.into_inner().unwrap(), [true, false]);
        assert_eq!(comebacks.follow(&agents, &limits(2, 18_000_000), 70_100).len(), 1);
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
        comebacks.tell(&due, |_, permit| {
            comebacks.set(Some(still_wanted));
            drop(permit());
            Err(unsent(text))
        });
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
