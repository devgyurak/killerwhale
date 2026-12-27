//! Keeps what the user has not looked at, also while the daemon does not run.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::absence::{Chronicle, Event, LookedAt, Now};
use kw_core::id::WorkspaceId;
use kw_core::project::Millis;
use kw_core::pull_request::PullAnswer;

use crate::api::{Failure, FailureKind, News};
use crate::ports::{Change, Store, StoreError};

const KIND: &str = "chronicle";
const ID: &str = "chronicle";

pub struct Chronicler {
    store: Arc<dyn Store>,
    inner: Mutex<Inner>,
}

/// What came of a change.
#[must_use]
pub struct Noted {
    /// Something else is told now.
    pub is_new: bool,
    /// What could not be stored is stored with the next change.
    pub stored: Result<(), Failure>,
}

struct Inner {
    now: Chronicle,
    /// What the store has.
    kept: Chronicle,
}

impl Chronicler {
    /// One that cannot be read begins anew: the sidebar still shows what waits.
    pub fn open(store: Arc<dyn Store>, now: Millis) -> Result<Self, StoreError> {
        let stored = store.load(KIND)?.into_iter().find(|(id, _)| id == ID);
        let known = stored.and_then(|(_, json)| serde_json::from_str::<Chronicle>(&json).ok());
        let is_known = known.is_some();
        let now = known.unwrap_or_else(|| Chronicle::begin(now));
        let kept = if is_known { now.clone() } else { Chronicle::default() };
        Ok(Self { store, inner: Mutex::new(Inner { now, kept }) })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn news(&self) -> News {
        let inner = self.inner();
        News { events: inner.now.events(), open_pulls: inner.now.open_pulls() }
    }

    fn change(&self, change: impl FnOnce(&mut Chronicle)) -> Noted {
        let mut inner = self.inner();
        let told = |chronicle: &Chronicle| (chronicle.events(), chronicle.open_pulls());
        let before: (Vec<Event>, Vec<WorkspaceId>) = told(&inner.now);
        change(&mut inner.now);
        let is_new = told(&inner.now) != before;
        Noted { is_new, stored: self.keep(&mut inner) }
    }

    fn keep(&self, inner: &mut Inner) -> Result<(), Failure> {
        if inner.now == inner.kept {
            return Ok(());
        }
        let failed = |e: String| Failure::new(FailureKind::Unavailable, format!("cannot keep what is new: {e}"));
        let json = serde_json::to_string(&inner.now).map_err(|e| failed(e.to_string()))?;
        let put = Change::Put { kind: KIND, id: ID.into(), json };
        self.store.commit(&[put]).map_err(|e| failed(e.to_string()))?;
        inner.kept = inner.now.clone();
        Ok(())
    }

    pub fn follow(&self, now: &Now<'_>) -> Noted {
        self.change(|chronicle| chronicle.follow(now))
    }

    pub fn knows_pull(&self, workspace: &WorkspaceId, branch: &str) -> bool {
        self.inner().now.knows_pull(workspace, branch)
    }

    /// `asked` is when the question began.
    pub fn hear(
        &self,
        workspace: &WorkspaceId,
        branch: &str,
        answer: &PullAnswer,
        asked: Millis,
        now: Millis,
    ) -> Noted {
        self.change(|chronicle| chronicle.hear(workspace, branch, answer, asked, now))
    }

    pub fn see(&self, seen: LookedAt) -> Noted {
        self.change(|chronicle| chronicle.see(seen))
    }
}
