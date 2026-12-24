//! Source control in the worktrees of the projects.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use kw_core::classes::ClassQuery;
use kw_core::id::WorkspaceId;
use kw_core::path::CanonicalPath;
use kw_core::source_control::{Exchange, Scope};

use crate::api::{Edit, Failure, FailureKind, FileName, Look, Reply};
use crate::ports::{ClassReader, GitError, SourceControl};

/// More commits than anybody reads in a list.
const MOST_COMMITS: u32 = 1000;

pub struct WorkingTrees {
    git: Arc<dyn SourceControl>,
    classes: Arc<dyn ClassReader>,
    /// Held while the index or the files of a worktree are changed.
    locks: Mutex<HashMap<WorkspaceId, Arc<Mutex<()>>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Holds the lock of a worktree, unless a change is being made to it.
pub fn hold(lock: &Mutex<()>) -> Result<MutexGuard<'_, ()>, Failure> {
    match lock.try_lock() {
        Ok(held) => Ok(held),
        Err(TryLockError::Poisoned(e)) => Ok(e.into_inner()),
        Err(TryLockError::WouldBlock) => {
            let message = "its changes are being staged, committed or pulled; try again when that is done";
            Err(Failure::new(FailureKind::Conflict, message))
        }
    }
}

impl From<GitError> for Failure {
    fn from(e: GitError) -> Self {
        let kind = match e {
            GitError::Refused(_) => FailureKind::Conflict,
            GitError::NotARepository(_) => FailureKind::Invalid,
            _ => FailureKind::Unavailable,
        };
        Self::new(kind, e.to_string())
    }
}

impl WorkingTrees {
    pub fn new(git: Arc<dyn SourceControl>, classes: Arc<dyn ClassReader>) -> Self {
        Self { git, classes, locks: Mutex::default() }
    }

    /// Is a change being made somewhere?
    pub fn is_busy(&self) -> bool {
        lock(&self.locks).values().any(|lock| hold(lock).is_err())
    }

    /// Keeps everybody from changing the worktree until it is unlocked.
    pub fn lock_of(&self, workspace: &WorkspaceId) -> Arc<Mutex<()>> {
        lock(&self.locks).entry(workspace.clone()).or_default().clone()
    }

    /// `base` is what the worktree is compared with when nobody names something else.
    pub fn look(
        &self,
        worktree: &CanonicalPath,
        look: Look,
        base: impl FnOnce() -> Result<String, Failure>,
    ) -> Result<Reply, Failure> {
        Ok(match look {
            Look::Changes => Reply::WorkingTree(Box::new(self.git.working_tree(worktree)?)),
            Look::Versions { path, original, comparison } => {
                Reply::Versions(Box::new(self.git.versions(worktree, &path, original.as_deref(), &comparison)?))
            }
            Look::Since { base: named } => {
                let base = named.map_or_else(base, Ok)?;
                Reply::ChangeSet(Box::new(self.git.changes_since(worktree, &base)?))
            }
            Look::Commit { id } => Reply::ChangeSet(Box::new(self.git.changes_in(worktree, &id)?)),
            Look::Log { most } => Reply::Log(self.git.log(worktree, most.min(MOST_COMMITS))?),
            Look::Classes { query } => {
                let query = match query {
                    ClassQuery::Changes(Scope::Since(None)) => ClassQuery::Changes(Scope::Since(Some(base()?))),
                    query => query,
                };
                let answer = self.classes.classes(worktree, &query);
                Reply::Classes(answer.map_err(|message| Failure::new(FailureKind::Unavailable, message))?)
            }
        })
    }

    /// `worktree` is asked once nobody else is at work: it may have been removed while we waited.
    pub fn edit(
        &self,
        workspace: &WorkspaceId,
        worktree: impl FnOnce() -> Result<CanonicalPath, Failure>,
        edit: Edit,
    ) -> Result<(), Failure> {
        // These two change neither files nor index, and can take long.
        if let Edit::Exchange { exchange: exchange @ (Exchange::Fetch | Exchange::Push) } = edit {
            return Ok(self.git.exchange(&worktree()?, exchange)?);
        }
        let lock_of = self.lock_of(workspace);
        let _held = lock(&lock_of);
        let worktree = &worktree()?;
        let paths = |files: Vec<FileName>| files.into_iter().map(|file| file.0).collect::<Vec<PathBuf>>();
        let result = match edit {
            Edit::Stage { files } => self.git.stage(worktree, &paths(files)),
            Edit::Unstage { files } => self.git.unstage(worktree, &paths(files)),
            Edit::Resolve { files } => self.git.resolve(worktree, &paths(files)),
            Edit::Discard { files } => self.git.discard(worktree, &files),
            Edit::Commit { message } => self.git.commit(worktree, &message),
            Edit::Exchange { exchange } => self.git.exchange(worktree, exchange),
        };
        Ok(result?)
    }
}
