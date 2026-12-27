//! Lets agents go on that a usage limit has stopped, once it is over.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kw_core::agent::Agent;
use kw_core::comeback::{Comeback, stopped_since, time_of};
use kw_core::id::AgentId;
use kw_core::limits::Limits;
use kw_core::project::Millis;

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
        self.inner().choice = choice;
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

    pub fn told(&self, agent: &AgentId) {
        if let Some(wait) = self.inner().waits.get_mut(agent) {
            wait.is_done = true;
        }
    }

    pub fn not_told(&self, agent: &AgentId, why: String) {
        if let Some(wait) = self.inner().waits.get_mut(agent) {
            wait.comeback.trouble = Some(why);
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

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
}
