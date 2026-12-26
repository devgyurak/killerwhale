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
}

impl Comebacks {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_on(&self) -> bool {
        self.inner().choice == Some(true)
    }

    pub fn set(&self, choice: Option<bool>) {
        let mut inner = self.inner();
        inner.choice = choice;
        if choice == Some(false) {
            inner.waits.clear();
        }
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
    /// so the time is kept as it was.
    pub fn follow(&self, agents: &[Agent], limits: &[Limits], now: Millis) -> Vec<AgentId> {
        let mut inner = self.inner();
        if inner.choice == Some(false) {
            return Vec::new();
        }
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
        if inner.choice.is_none() {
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
