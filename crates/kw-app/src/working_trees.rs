//! Source control in the worktrees of the projects.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use kw_core::classes::ClassQuery;
use kw_core::forge::Forge;
use kw_core::id::WorkspaceId;
use kw_core::path::CanonicalPath;
use kw_core::pull_request::{PullAnswer, PullPlan, PullRequest, draft};
use kw_core::source_control::{Exchange, Scope};

use crate::api::{Edit, Failure, FailureKind, FileName, Look, Reply};
use crate::ports::{ClassReader, GitError, NewPull, PullError, PullRequests, PushPlace, SourceControl};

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

fn refusal(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Conflict, message)
}

/// Where a pull request of the current branch would go, when nothing is in the way.
struct Plan<'a> {
    forge: &'a Forge,
    place: PushPlace,
    /// The project the branch is in, or will be.
    from: Forge,
    head: Option<String>,
}

impl Plan<'_> {
    fn is_from_the_project(&self) -> bool {
        self.from.is_same(self.forge)
    }

    fn needs_push(&self) -> bool {
        self.place.gap.is_none_or(|gap| gap.ahead > 0)
    }

    fn describe(&self) -> PullPlan {
        let branch = &self.place.branch;
        let from = if self.is_from_the_project() { branch.clone() } else { format!("{}:{branch}", self.from.owner) };
        let into = format!("{}/{}", self.forge.owner, self.forge.repo);
        PullPlan::Possible { into, from, needs_push: self.needs_push() }
    }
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
                // Without one the user has to name it.
                let base = base().and_then(|base| Ok(self.git.full_name(worktree, &base)?)).unwrap_or_default();
                let messages = self.git.messages(worktree, &base).unwrap_or_default();
                let own = self.git.working_tree(worktree)?.branch.unwrap_or_default();
                let template = self.git.pull_template(worktree);
                let there = self.git.followed(worktree, &base)?.map(|(_, name)| name);
                let there = there.or_else(|| base.strip_prefix("refs/heads/").map(str::to_owned)).unwrap_or_default();
                let (branch, plan) = match self.plan(worktree, forge) {
                    Ok(plan) => (plan.place.branch.clone(), plan.describe()),
                    Err(why) if why.kind == FailureKind::Conflict => (own, PullPlan::Blocked { why: why.message }),
                    Err(why) => return Err(why),
                };
                Reply::PullDraft(draft(&branch, &messages, template, there, plan))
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
        let place = match self.git.push_place(worktree) {
            Ok(place) if place.gap.is_some() => place,
            Ok(_) | Err(GitError::Refused(_)) => return Ok(PullAnswer::Unpublished),
            Err(e) => return Err(e.into()),
        };
        let from = Forge::read(&place.remote.url).filter(|from| from.host == forge.host);
        let Some(from) = from else { return Ok(PullAnswer::Elsewhere) };
        let head = self.git.log(worktree, 1)?.pop().map(|commit| commit.id);
        let found = self.pulls.of_branch(forge, &from, &place.branch, head.as_deref())?;
        Ok(found.map_or(PullAnswer::None, PullAnswer::Found))
    }

    /// What is in the way is told as a conflict, the first thing in the order of Orca.
    fn plan<'a>(&self, worktree: &CanonicalPath, forge: Option<&'a Forge>) -> Result<Plan<'a>, Failure> {
        let forge = forge.filter(|forge| forge.is_github());
        let forge = forge.ok_or_else(|| refusal("the project is not on GitHub"))?;
        let tree = self.git.working_tree(worktree)?;
        if tree.branch.is_none() {
            return Err(refusal("no branch is checked out"));
        }
        if let Some(operation) = tree.operation {
            return Err(refusal(format!("finish or abort the {} first", operation.label())));
        }
        if !tree.files.is_empty() {
            return Err(refusal("commit or discard the changes first; they would not be in it"));
        }
        let place = self.git.push_place(worktree)?;
        if place.gap.is_some_and(|gap| gap.behind > 0) {
            return Err(refusal("the remote has commits that are not here; pull first"));
        }
        let from = Forge::read(&place.remote.url).filter(|from| from.host == forge.host);
        let from = from.ok_or_else(|| {
            refusal(format!("the branch is pushed to {}, which is not on {}", place.remote.name, forge.host))
        })?;
        Ok(Plan { forge, place, from, head: tree.head })
    }

    /// Makes a pull request. With `push`, what the remote does not have is pushed before, but not before everything was
    /// checked that can be: what was pushed cannot be taken back.
    pub fn create_pull(
        &self,
        worktree: &CanonicalPath,
        forge: Option<&Forge>,
        mut new: NewPull,
        push: bool,
    ) -> Result<String, Failure> {
        let plan = self.plan(worktree, forge)?;
        if new.title.trim().is_empty() {
            return Err(refusal("the title is empty"));
        }
        if plan.is_from_the_project() && plan.place.branch == new.base {
            return Err(refusal("a branch cannot be merged into itself; make a worktree for the changes"));
        }
        if plan.needs_push() && !push {
            let what = if plan.place.gap.is_none() { "branch" } else { "commits" };
            return Err(refusal(format!("push the {what} first")));
        }
        // This also tells whether `gh` is there and signed in.
        let found = self.pulls.of_branch(plan.forge, &plan.from, &plan.place.branch, plan.head.as_deref())?;
        if let Some(open) = found.filter(PullRequest::is_open) {
            return Err(refusal(format!("there is one already: {}", open.url)));
        }
        if plan.needs_push() {
            self.git.exchange(worktree, Exchange::Push)?;
        }
        (new.owner, new.branch) = (plan.from.owner, plan.place.branch);
        self.pulls.create(worktree, plan.forge, &new).map_err(|e| match e {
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
