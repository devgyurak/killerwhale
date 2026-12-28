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

    /// `look` finds out what there is now, and gives it on. Nobody else notes anything meanwhile: what was found before the
    /// last change would take out what that has brought.
    pub fn follow(&self, look: impl FnOnce(&mut dyn FnMut(&Now<'_>))) -> Noted {
        self.change(|chronicle| look(&mut |now| chronicle.follow(now)))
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

    /// `now` is asked only when nobody else notes anything: what comes before it was there when the user looked.
    pub fn see(&self, seen: LookedAt, now: impl FnOnce() -> Millis) -> Noted {
        self.change(|chronicle| {
            let now = now();
            chronicle.see(seen, now);
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "helpers of tests")]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use kw_core::orchestration::Overview;
    use kw_core::project::Workspace;
    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct Nowhere;

    impl Store for Nowhere {
        fn load(&self, _: &str) -> Result<Vec<(String, String)>, StoreError> {
            Ok(Vec::new())
        }

        fn commit(&self, _: &[Change]) -> Result<(), StoreError> {
            Ok(())
        }
    }

    fn note(note: &mut dyn FnMut(&Now<'_>), workspaces: &[Workspace], agents: &[kw_core::agent::Agent]) {
        note(&Now { at: 100, workspaces, agents, teams: &Overview::default(), cards: &[], findings: &[] });
    }

    #[test]
    fn given_worktree_that_somebody_has_not_seen_yet_when_its_agent_is_done_meanwhile_then_that_stays() {
        // Given
        let chronicler = Chronicler::open(Arc::new(Nowhere), 0).unwrap();
        let workspace: Workspace = serde_json::from_value(json!({
            "id": "ws_1", "project": "prj_1", "name": "a", "path": "/w/a", "branch": "a", "head": null,
            "is_main": false, "locked": false, "present": true, "created_by_us": true, "base_ref": null,
            "port_base": null, "pinned": false, "note": "", "created_at": 0,
        }))
        .unwrap();
        let mut status = kw_core::agent::Status::found(50);
        status.activity = kw_core::agent::Activity::Done(kw_core::agent::Outcome::Completed);
        let agent = serde_json::from_value(json!({
            "id": "ag_1", "kind": "claude", "session": "se_1", "workspace": "ws_1", "cwd": "/w/a/packages/web",
            "conversation": null, "pid": null, "status": status, "started_at": 0, "ended_at": null,
        }))
        .unwrap();
        let (workspaces, agents) = ([workspace], [agent]);
        let (told, hears) = channel();

        // When
        std::thread::scope(|scope| {
            let _ = chronicler.follow(|tell| {
                scope.spawn(|| {
                    let _ = chronicler.follow(|tell| note(tell, &workspaces, &agents));
                    told.send(()).unwrap();
                });
                // The other one waits for this one. If it did not, it would be done by then.
                hears.recv_timeout(Duration::from_millis(300)).unwrap_err();
                note(tell, &[], &[]);
            });
        });

        // Then
        assert_eq!(chronicler.news().events.len(), 1);
    }

    #[test]
    fn given_news_that_are_being_noted_when_the_user_has_looked_then_the_time_is_asked_only_after_that() {
        // Given
        let chronicler = Chronicler::open(Arc::new(Nowhere), 0).unwrap();
        let (asked, hears) = channel();
        let mut is_early = false;

        // When
        std::thread::scope(|scope| {
            let _ = chronicler.follow(|_| {
                scope.spawn(|| {
                    let seen = LookedAt::These(Vec::new());
                    let _ = chronicler.see(seen, || asked.send(()).map_or(0, |()| 100));
                });
                is_early = hears.recv_timeout(Duration::from_millis(300)).is_ok();
            });
        });

        // Then
        assert_eq!((is_early, hears.recv_timeout(Duration::from_secs(10)).is_ok()), (false, true));
    }
}
