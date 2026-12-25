//! Source control in the worktrees of the projects.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use kw_core::classes::ClassQuery;
use kw_core::forge::Forge;
use kw_core::id::WorkspaceId;
use kw_core::path::CanonicalPath;
use kw_core::pull_request::{PullAnswer, PullRequest, draft};
use kw_core::source_control::{Exchange, Scope};

use crate::api::{Edit, Failure, FailureKind, FileName, Look, Reply};
use crate::ports::{ClassReader, GitError, NewPull, PullError, PullRequests, SourceControl};

/// More commits than anybody reads in a list.
const MOST_COMMITS: u32 = 1000;

pub struct WorkingTrees {
    git: Arc<dyn SourceControl>,
    pulls: Arc<dyn PullRequests>,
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

impl From<PullError> for Failure {
    fn from(e: PullError) -> Self {
        Self::new(FailureKind::Unavailable, e.to_string())
    }
}

/// A branch as its remote calls it. Empty for what is no branch, like a commit.
fn name_there(base: &str) -> &str {
    let of_remote = base.strip_prefix("refs/remotes/").and_then(|rest| rest.split_once('/'));
    of_remote.map(|(_, name)| name).or_else(|| base.strip_prefix("refs/heads/")).unwrap_or_default()
}

impl WorkingTrees {
    pub fn new(git: Arc<dyn SourceControl>, pulls: Arc<dyn PullRequests>, classes: Arc<dyn ClassReader>) -> Self {
        Self { git, pulls, classes, locks: Mutex::default() }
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
        forge: Option<&Forge>,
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
            Look::Digest => {
                let base = base().and_then(|base| Ok(self.git.full_name(worktree, &base)?)).ok();
                Reply::Digest(self.git.digest(worktree, base.as_deref())?)
            }
            Look::Branches => Reply::Branches(self.git.branches(worktree)?),
            Look::PullRequest => Reply::PullRequest(self.pull_request(worktree, forge)?),
            Look::PullDraft => {
                let base = self.git.full_name(worktree, &base()?)?;
                let messages = self.git.messages(worktree, &base)?;
                let branch = self.git.published(worktree)?.map(|published| published.branch);
                let branch = branch.or(self.git.working_tree(worktree)?.branch).unwrap_or_default();
                let template = self.git.pull_template(worktree);
                Reply::PullDraft(draft(&branch, &messages, template, name_there(&base).to_owned()))
            }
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

    fn pull_request(&self, worktree: &CanonicalPath, forge: Option<&Forge>) -> Result<PullAnswer, Failure> {
        let Some(forge) = forge.filter(|forge| forge.is_github()) else { return Ok(PullAnswer::Elsewhere) };
        let Some(published) = self.git.published(worktree)? else { return Ok(PullAnswer::Unpublished) };
        let Some(from) = Forge::read(&published.remote.url) else { return Ok(PullAnswer::Elsewhere) };
        let head = self.git.log(worktree, 1)?.pop().map(|commit| commit.id);
        let found = self.pulls.of_branch(forge, &from.owner, &published.branch, head.as_deref())?;
        Ok(found.map_or(PullAnswer::None, PullAnswer::Found))
    }

    /// Makes a pull request of what was pushed. In the order of Orca, the first thing that is in the way is told.
    pub fn create_pull(
        &self,
        worktree: &CanonicalPath,
        forge: Option<&Forge>,
        mut new: NewPull,
    ) -> Result<String, Failure> {
        let refuse = |message: &str| Err(Failure::new(FailureKind::Conflict, message));
        let Some(forge) = forge.filter(|forge| forge.is_github()) else {
            return refuse("the project is not on GitHub");
        };
        let tree = self.git.working_tree(worktree)?;
        let Some(branch) = &tree.branch else { return refuse("no branch is checked out") };
        if *branch == new.base {
            return refuse("a branch cannot be merged into itself; make a worktree for the changes");
        }
        if tree.operation.is_some() || !tree.files.is_empty() {
            return refuse("commit or discard the changes first");
        }
        let published = self.git.published(worktree)?;
        let Some(published) = published.filter(|_| tree.upstream.is_some()) else {
            return refuse("push the branch first");
        };
        match (tree.ahead, tree.behind) {
            (_, 1..) => return refuse("the remote has commits that are not here; pull first"),
            (1.., _) => return refuse("push the commits first"),
            _ => {}
        }
        let Some(from) = Forge::read(&published.remote.url) else { return refuse("the branch is not on GitHub") };
        let found = self.pulls.of_branch(forge, &from.owner, &published.branch, tree.head.as_deref())?;
        if let Some(open) = found.filter(PullRequest::is_open) {
            return refuse(&format!("there is one already: {}", open.url));
        }
        if new.title.trim().is_empty() {
            return refuse("the title is empty");
        }
        (new.owner, new.branch) = (from.owner, published.branch);
        self.pulls.create(worktree, forge, &new).map_err(|e| match e {
            PullError::Offline => {
                let message = "GitHub did not answer in time. It may have been made; look there before you try again";
                Failure::new(FailureKind::Unavailable, message)
            }
            e => e.into(),
        })
    }

    /// `worktree` is asked once nobody else is at work: it may have been removed while we waited.
    pub fn edit(
        &self,
        workspace: &WorkspaceId,
        worktree: impl FnOnce() -> Result<CanonicalPath, Failure>,
        edit: Edit,
        base: impl FnOnce() -> Result<String, Failure>,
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
            Edit::MergeBase => self.git.full_name(worktree, &base()?).and_then(|base| self.git.merge(worktree, &base)),
        };
        Ok(result?)
    }
}
