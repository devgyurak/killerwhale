//! Keeps the files of worktrees at every turn of an agent, so that the user can go back.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::agent::{Agent, AgentKind};
use kw_core::checkpoint::{BATCH, Glance, History, Moment, Saved, is_below};
use kw_core::evidence::Changed;
use kw_core::id::{AgentId, WorkspaceId};
use kw_core::path::{CanonicalPath, FileName};
use kw_core::project::Millis;

use crate::api::{Failure, FailureKind};
use crate::ports::{Change, Checkpoints, Store};

const HISTORY: &str = "checkpoints";
const SETTING: &str = "keeps-checkpoints";
const ID: &str = "own";

struct Inner {
    is_on: bool,
    histories: BTreeMap<WorkspaceId, History>,
    /// What each agent did when it was looked at the last time.
    glances: HashMap<AgentId, Glance>,
    /// Why the files of a worktree could not be kept the last time.
    troubles: HashMap<WorkspaceId, String>,
    /// The checkpoints at which the turns that go on have begun.
    begun: HashMap<AgentId, (WorkspaceId, u32)>,
}

pub struct Rewinds {
    git: Arc<dyn Checkpoints>,
    store: Arc<dyn Store>,
    /// Has a folder for each worktree.
    place: PathBuf,
    inner: Mutex<Inner>,
    /// Files are kept or brought back one after the other.
    working: Mutex<()>,
}

/// What somebody has done to an agent's work by going back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewound {
    /// The checkpoint with what was there before.
    pub undo: u32,
    pub changes: Changes,
}

/// What going back does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub files: Vec<Changed>,
    /// Too large to be kept, so they stay as they are.
    pub staying: Vec<FileName>,
}

fn unsaved(e: impl ToString) -> Failure {
    Failure::new(FailureKind::Unavailable, format!("cannot save what is known about checkpoints: {}", e.to_string()))
}

impl Rewinds {
    pub fn open(git: Arc<dyn Checkpoints>, store: Arc<dyn Store>, place: PathBuf) -> Self {
        // Without their list the files are of no use, and they go with the worktree.
        let histories = store.load(HISTORY).unwrap_or_default();
        let histories = histories.iter().filter_map(|(_, json)| serde_json::from_str::<History>(json).ok());
        let is_on = store.load(SETTING).unwrap_or_default().iter().all(|(_, json)| json != "false");
        let histories = histories.map(|history| (history.workspace.clone(), history)).collect();
        let inner = Mutex::new(Inner {
            is_on,
            histories,
            glances: HashMap::new(),
            troubles: HashMap::new(),
            begun: HashMap::new(),
        });
        Self { git, store, place, inner, working: Mutex::new(()) }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn one_at_a_time(&self) -> MutexGuard<'_, ()> {
        self.working.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn folder(&self, workspace: &WorkspaceId, batch: u32) -> PathBuf {
        self.place.join(workspace.to_string()).join(batch.to_string())
    }

    pub fn is_on(&self) -> bool {
        self.inner().is_on
    }

    /// Off also deletes what was kept.
    pub fn turn(&self, is_on: bool) -> Result<(), Failure> {
        let _one = self.one_at_a_time();
        let mut inner = self.inner();
        let mut changes = vec![Change::Put { kind: SETTING, id: ID.into(), json: is_on.to_string() }];
        if !is_on {
            changes.extend(inner.histories.keys().map(|id| Change::Delete { kind: HISTORY, id: id.to_string() }));
        }
        self.store.commit(&changes).map_err(unsaved)?;
        inner.is_on = is_on;
        if !is_on {
            inner.histories.clear();
            inner.begun.clear();
            drop(inner);
            self.git.discard(&self.place)?;
        }
        Ok(())
    }

    pub fn history(&self, workspace: &WorkspaceId) -> History {
        self.inner().histories.get(workspace).cloned().unwrap_or_else(|| History::new(workspace.clone()))
    }

    /// The same for the user, who may wonder why there is none.
    pub fn shown(&self, workspace: &WorkspaceId) -> History {
        let trouble = self.inner().troubles.get(workspace).cloned();
        let mut history = History { trouble, ..self.history(workspace) };
        // Only needed to go back, and long for a worktree that is closed to others.
        history.checkpoints.iter_mut().for_each(|checkpoint| checkpoint.saved.closed.clear());
        history
    }

    /// Drops those of worktrees that are gone.
    pub fn keep_only(&self, workspaces: &HashSet<WorkspaceId>) {
        self.inner().troubles.retain(|id, _| workspaces.contains(id));
        let gone: Vec<_> = self.inner().histories.keys().filter(|id| !workspaces.contains(*id)).cloned().collect();
        for id in gone {
            let _one = self.one_at_a_time();
            // Tried again the next time.
            if self.git.discard(&self.place.join(id.to_string())).is_ok()
                && self.store.commit(&[Change::Delete { kind: HISTORY, id: id.to_string() }]).is_ok()
            {
                self.inner().histories.remove(&id);
            }
        }
    }

    /// Takes note of what the agents do now, and tells whose turns have begun or ended since the last time. An agent that
    /// is seen for the first time counts only when `is_new`.
    pub fn notice(&self, now: Vec<(AgentId, Glance)>, is_new: impl Fn(&AgentId) -> bool) -> Vec<(AgentId, Moment)> {
        let mut inner = self.inner();
        let turned = now.iter().filter_map(|(id, glance)| {
            let before = inner.glances.get(id).copied();
            let moment = glance.after(before).filter(|_| before.is_some() || is_new(id))?;
            Some((id.clone(), moment))
        });
        let turned = turned.collect();
        inner.glances = now.into_iter().collect();
        let Inner { glances, begun, .. } = &mut *inner;
        begun.retain(|id, _| glances.contains_key(id));
        turned
    }

    /// Keeps the files as they are now, unless they are the same as the last time. Tells how many lines were changed in
    /// the turn when it is over, also by others who worked there meanwhile: nobody knows who it was.
    pub fn save(
        &self,
        workspace: &WorkspaceId,
        path: &CanonicalPath,
        moment: Moment,
        agent: &Agent,
        now: Millis,
    ) -> Result<u32, Failure> {
        let _one = self.one_at_a_time();
        if !self.is_on() {
            return Ok(0);
        }
        let before = self.history(workspace).checkpoints.last().cloned();
        let kept = self.keep(workspace, path, moment, Some(agent.kind), now);
        match &kept {
            Ok(_) => self.inner().troubles.remove(workspace),
            Err(failure) => self.inner().troubles.insert(workspace.clone(), failure.message.clone()),
        };
        let begun = self.inner().begun.remove(&agent.id).filter(|(place, _)| place == workspace);
        let (number, saved) = kept?;
        if moment == Moment::Before {
            self.inner().begun.insert(agent.id.clone(), (workspace.clone(), number));
            return Ok(0);
        }
        // The begin of a short turn is not seen.
        let before = begun.and_then(|(_, number)| self.history(workspace).get(number).cloned()).or(before);
        let Some(before) = before.filter(|before| before.number != number) else { return Ok(0) };
        let stores = [before.batch(), number / BATCH].map(|batch| self.folder(workspace, batch));
        Ok(self.git.lines(path, [&stores[0], &stores[1]], &before.saved.tree, &saved.tree)?)
    }

    /// The number of the checkpoint that has the files as they are now, a new one if need be.
    fn keep(
        &self,
        workspace: &WorkspaceId,
        path: &CanonicalPath,
        moment: Moment,
        agent: Option<AgentKind>,
        now: Millis,
    ) -> Result<(u32, Saved), Failure> {
        let mut history = self.history(workspace);
        let folder = self.folder(workspace, history.next_batch());
        let saved = self.git.save(path, &folder)?;
        let (from, before) = match history.checkpoints.last() {
            Some(last) if last.saved.tree == saved.tree => return Ok((last.number, saved)),
            Some(last) => (last.saved.tree.clone(), self.folder(workspace, last.batch())),
            None => (saved.head.clone(), folder.clone()),
        };
        let files = self.git.between(path, [&before, &folder], &from, &saved.tree)?.len();
        let old: HashSet<_> = history.checkpoints.iter().map(kw_core::checkpoint::Checkpoint::batch).collect();
        let files = u32::try_from(files).unwrap_or(u32::MAX);
        let number = history.add(now, moment, agent, files, saved.clone());
        let json = serde_json::to_string(&history).map_err(unsaved)?;
        self.store.commit(&[Change::Put { kind: HISTORY, id: workspace.to_string(), json }]).map_err(unsaved)?;
        for batch in old.into_iter().filter(|batch| !history.has_batch(*batch)) {
            // They would only take up room, and go with the worktree.
            let _ = self.git.discard(&self.folder(workspace, batch));
        }
        self.inner().histories.insert(workspace.clone(), history);
        Ok((number, saved))
    }

    /// What would be different after going back to a checkpoint.
    pub fn preview(&self, workspace: &WorkspaceId, path: &CanonicalPath, to: u32) -> Result<Changes, Failure> {
        let _one = self.one_at_a_time();
        let history = self.history(workspace);
        let then = history.get(to).ok_or_else(|| missing(to))?;
        let folder = self.folder(workspace, history.next_batch());
        let now = self.git.save(path, &folder)?;
        let stores = [folder, self.folder(workspace, then.batch())];
        let mut files = self.git.between(path, [&stores[0], &stores[1]], &now.tree, &then.saved.tree)?;
        let staying = then.saved.staying(&now);
        // A file that is left alone may be a folder by now, whose files stay with it.
        files.retain(|file| !is_below(&staying, &file.path.0));
        Ok(Changes { files, staying: staying.into_iter().collect() })
    }

    /// Makes the files as they were in a checkpoint. How they are now is kept before.
    pub fn go_back(
        &self,
        workspace: &WorkspaceId,
        path: &CanonicalPath,
        to: u32,
        now: Millis,
    ) -> Result<Rewound, Failure> {
        let _one = self.one_at_a_time();
        let then = self.history(workspace).get(to).cloned().ok_or_else(|| missing(to))?;
        let (undo, saved) = self.keep(workspace, path, Moment::Rewind, None, now)?;
        let history = self.history(workspace);
        let (Some(own), Some(_)) = (history.get(undo), history.get(to)) else {
            // It was the oldest one, and has just made room.
            return Err(missing(to));
        };
        let stores = [self.folder(workspace, own.batch()), self.folder(workspace, then.batch())];
        let files = self.git.bring_back(path, [&stores[0], &stores[1]], &saved, &then.saved).map_err(|e| {
            let failure = Failure::from(e);
            let message = format!("{}. How the files were is in checkpoint {undo}", failure.message);
            Failure { message, ..failure }
        })?;
        let staying = then.saved.staying(&saved).into_iter().collect();
        Ok(Rewound { undo, changes: Changes { files, staying } })
    }
}

fn missing(number: u32) -> Failure {
    Failure::new(FailureKind::NotFound, format!("there is no checkpoint {number} of this worktree"))
}
