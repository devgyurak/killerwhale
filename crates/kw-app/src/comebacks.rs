//! Lets agents go on that a usage limit has stopped, once it is over.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::agent::Agent;
use kw_core::comeback::{Comeback, stopped_since, time_of};
use kw_core::id::AgentId;
use kw_core::limits::Limits;
use kw_core::project::Millis;

use crate::api::{Failure, FailureKind};
use crate::ports::{Change, Store};

const KIND: &str = "comebacks";
const ID: &str = "own";

struct Wait {
    since: Millis,
    comeback: Comeback,
    /// It was told, or our text is on its line. Another one would only be in the way.
    is_done: bool,
}

struct Inner {
    is_on: bool,
    waits: HashMap<AgentId, Wait>,
}

pub struct Comebacks {
    store: Arc<dyn Store>,
    inner: Mutex<Inner>,
}

impl Comebacks {
    pub fn open(store: Arc<dyn Store>) -> Self {
        let is_on = store.load(KIND).unwrap_or_default().iter().all(|(_, json)| json != "false");
        Self { store, inner: Mutex::new(Inner { is_on, waits: HashMap::new() }) }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_on(&self) -> bool {
        self.inner().is_on
    }

    pub fn turn(&self, is_on: bool) -> Result<(), Failure> {
        let mut inner = self.inner();
        let change = Change::Put { kind: KIND, id: ID.into(), json: is_on.to_string() };
        self.store
            .commit(&[change])
            .map_err(|e| Failure::new(FailureKind::Unavailable, format!("cannot save the setting: {e}")))?;
        inner.is_on = is_on;
        if !is_on {
            inner.waits.clear();
        }
        Ok(())
    }

    /// Those that wait, the next one first.
    pub fn all(&self) -> Vec<Comeback> {
        let inner = self.inner();
        let mut all: Vec<_> =
            inner.waits.values().filter(|wait| !wait.is_done).map(|wait| wait.comeback.clone()).collect();
        all.sort_by(|a, b| (a.at, &a.agent).cmp(&(b.at, &b.agent)));
        all
    }

    /// Takes note of who was stopped, and tells who can go on now. The limits show the next window as soon as one is over,
    /// so the time is kept as it was.
    pub fn follow(&self, agents: &[Agent], limits: &[Limits], now: Millis) -> Vec<AgentId> {
        let mut inner = self.inner();
        if !inner.is_on {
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
