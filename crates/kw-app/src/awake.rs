//! Keeps the computer awake while agents work.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kw_core::agent::{Activity, Agent};
use kw_core::awake::{Awake, AwakeMode};
use kw_core::project::Millis;

use crate::api::{Failure, FailureKind};
use crate::ports::{Change, Hold, Power, Store};

const KIND: &str = "awake";
const ID: &str = "mode";
/// An agent that is told to go on right after it has finished must find the computer awake.
const LINGER: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(30);
/// Every failure doubles the time to the next try, this many times at most.
const MOST_DOUBLED: u32 = 4;

#[derive(Default)]
struct Inner {
    mode: AwakeMode,
    hold: Option<Box<dyn Hold>>,
    /// It was still there at a later look. The system may refuse, and then the program ends at once.
    is_sure: bool,
    worked: Option<Instant>,
    failures: u32,
    not_before: Option<Instant>,
}

pub struct Wakefulness {
    store: Arc<dyn Store>,
    power: Arc<dyn Power>,
    inner: Mutex<Inner>,
}

/// A tool can run for long without a word of the agent. Orca: `AGENT_AWAKE_STATUS_STALE_AFTER_MS`.
const SILENT: Millis = 2 * 60 * 60 * 1000;

/// Those in terminals of other applications are not ours to keep alive. One that worked when it was heard last counts,
/// also when nobody would say any more that it does.
pub fn is_at_work(agent: &Agent, now: Millis) -> bool {
    let is_working = match agent.status.activity {
        Activity::Working => true,
        Activity::Unknown => agent.status.was_working && now.saturating_sub(agent.status.updated) < SILENT,
        _ => false,
    };
    agent.is_alive() && agent.session.is_some() && is_working
}

impl Wakefulness {
    pub fn open(store: Arc<dyn Store>, power: Arc<dyn Power>) -> Self {
        let stored = store.load(KIND).unwrap_or_default();
        let mode = stored.iter().find(|(id, _)| id == ID).and_then(|(_, json)| serde_json::from_str(json).ok());
        let inner = Inner { mode: mode.unwrap_or_default(), ..Inner::default() };
        Self { store, power, inner: Mutex::new(inner) }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn state(&self) -> Awake {
        let inner = self.inner();
        Awake { mode: inner.mode, is_held: inner.is_sure }
    }

    /// Takes effect with the next look at the agents.
    pub fn set(&self, mode: AwakeMode) -> Result<(), Failure> {
        let failed = |e: String| Failure::new(FailureKind::Unavailable, format!("cannot save when to stay awake: {e}"));
        let mut inner = self.inner();
        let json = serde_json::to_string(&mode).map_err(|e| failed(e.to_string()))?;
        self.store.commit(&[Change::Put { kind: KIND, id: ID.into(), json }]).map_err(|e| failed(e.to_string()))?;
        // What was held for another reason ends at once, and the user has asked, so a failure is no reason to wait.
        *inner = Inner { mode, hold: inner.hold.take(), is_sure: inner.is_sure, ..Inner::default() };
        Ok(())
    }

    /// Called every few seconds. Returns whether something has changed.
    pub fn follow(&self, is_working: bool, now: Instant) -> bool {
        let mut inner = self.inner();
        if is_working {
            inner.worked = Some(now);
        }
        let is_wanted = match inner.mode {
            AwakeMode::Off => false,
            AwakeMode::Always => true,
            AwakeMode::Agents => inner.worked.is_some_and(|at| now.saturating_duration_since(at) < LINGER),
        };
        let was_sure = inner.is_sure;
        // Somebody may have ended the program that keeps it awake.
        match inner.hold.as_mut().map(|hold| hold.is_held()) {
            Some(true) => (inner.failures, inner.is_sure) = (0, true),
            Some(false) => {
                (inner.hold, inner.is_sure) = (None, false);
                inner.failed(now);
            }
            None => {}
        }
        if !is_wanted {
            (inner.hold, inner.is_sure) = (None, false);
        } else if inner.hold.is_none() && inner.not_before.is_none_or(|at| now >= at) {
            match self.power.hold() {
                Ok(hold) => inner.hold = Some(hold),
                Err(_) => inner.failed(now),
            }
        }
        inner.is_sure != was_sure
    }
}

impl Inner {
    fn failed(&mut self, now: Instant) {
        self.not_before = Some(now + RETRY * 2_u32.pow(self.failures.min(MOST_DOUBLED)));
        self.failures += 1;
    }
}
