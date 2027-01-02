//! Source control in the worktrees of the projects.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use kw_core::classes::ClassQuery;
use kw_core::forge::{Forge, Remote};
use kw_core::id::WorkspaceId;
use kw_core::path::CanonicalPath;
use kw_core::pull_request::{Agreed, PullAnswer, PullPlan, PullRequest, base_names, draft, is_into_itself};
use kw_core::source_control::{BaseState, Exchange, Scope};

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
            let message = "something is being staged, committed or pulled in it, or a pull request is being made; \
                           try again when that is done";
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

/// What the user wants.
#[derive(Debug, Clone)]
pub struct PullWish {
    /// As they wrote it.
    pub base: String,
    pub title: String,
    pub body: String,
    pub is_draft: bool,
    pub push: bool,
    pub agreed: Option<Agreed>,
}

/// Where a pull request of the current branch would go, when nothing is in the way.
#[derive(PartialEq)]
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

    /// The branch as the user sees it.
    fn name(&self) -> String {
        let branch = &self.place.branch;
        if self.is_from_the_project() { branch.clone() } else { format!("{}:{branch}", self.from.owner) }
    }

    fn into(&self) -> String {
        format!("{}/{}", self.forge.owner, self.forge.repo)
    }

    fn describe(&self) -> PullPlan {
        let (into, from) = (self.into(), self.name());
        PullPlan::Possible { into, from, needs_push: self.needs_push(), head: self.head.clone() }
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
            Look::ChangesAt { path } => Reply::WorkingTree(Box::new(self.git.working_file(worktree, &path)?)),
            Look::ChangesAtMany { paths } => Reply::WorkingTree(Box::new(self.git.working_files(worktree, &paths)?)),
            Look::ChangeAt { scope, path } => {
                let scope = match scope {
                    Scope::Since(None) => Scope::Since(Some(base()?)),
                    scope => scope,
                };
                Reply::ChangeSet(Box::new(self.git.change_at(worktree, &scope, &path)?))
            }
            Look::ChangeAtMany { scope, paths } => {
                let scope = match scope {
                    Scope::Since(None) => Scope::Since(Some(base()?)),
                    scope => scope,
                };
                Reply::ChangeSet(Box::new(self.git.changes_at_many(worktree, &scope, &paths)?))
            }
            Look::Versions { path, original, comparison } => {
                Reply::Versions(Box::new(self.git.versions(worktree, &path, original.as_deref(), &comparison)?))
            }
            Look::Since { base: named } => {
                let base = named.map_or_else(base, Ok)?;
                Reply::ChangeSet(Box::new(self.git.changes_since(worktree, &base)?))
            }
            Look::Incoming { base } => Reply::ChangeSet(Box::new(self.git.changes_of(worktree, &base)?)),
            Look::Commit { id } => Reply::ChangeSet(Box::new(self.git.changes_in(worktree, &id)?)),
            Look::Log { most } => Reply::Log(self.git.log(worktree, most.min(MOST_COMMITS))?),
            Look::Digest => {
                let base = match base().and_then(|base| Ok(self.git.full_name(worktree, &base).map(Some)?)) {
                    Ok(base) => base,
                    Err(failure) if failure.kind == FailureKind::Conflict => None,
                    Err(_) => {
                        let mut digest = self.git.digest(worktree, None)?;
                        if digest.base != BaseState::NoCommits {
                            digest.base = BaseState::Failed;
                        }
                        return Ok(Reply::Digest(digest));
                    }
                };
                Reply::Digest(self.git.digest(worktree, base.as_deref())?)
            }
            Look::Branches => Reply::Branches(self.git.branches(worktree)?),
            Look::PullRequest => Reply::PullRequest(self.pull_request(worktree, forge, |_| false)?.1),
            Look::PullDraft => {
                // Without one the user has to name it.
                let base = base().and_then(|base| Ok(self.git.full_name(worktree, &base)?)).unwrap_or_default();
                let messages = match self.git.messages(worktree, &base) {
                    // There is no base, or it has nothing to do with this branch.
                    Err(GitError::Refused(_)) => Vec::new(),
                    messages => messages?,
                };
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
                    ClassQuery::ChangesIn { scope: Scope::Since(None), paths } => {
                        ClassQuery::ChangesIn { scope: Scope::Since(Some(base()?)), paths }
                    }
                    query => query,
                };
                let answer = self.classes.classes(worktree, &query);
                Reply::Classes(answer.map_err(|message| Failure::new(FailureKind::Unavailable, message))?)
            }
        })
    }

    /// Also gives the branch that the answer is about. `had_one` says whether a branch had a pull request the last time: git
    /// forgets that a branch was pushed when somebody merges it and deletes it there.
    pub fn pull_request(
        &self,
        worktree: &CanonicalPath,
        forge: Option<&Forge>,
        had_one: impl FnOnce(&str) -> bool,
    ) -> Result<(Option<String>, PullAnswer), Failure> {
        let Some(forge) = forge.filter(|forge| forge.is_github()) else { return Ok((None, PullAnswer::Elsewhere)) };
        let place = match self.git.push_place(worktree) {
            Ok(place) => place,
            Err(GitError::Refused(_)) => return Ok((None, PullAnswer::Unpublished)),
            Err(e) => return Err(e.into()),
        };
        if place.gap.is_none() && !had_one(&place.local) {
            return Ok((Some(place.local), PullAnswer::Unpublished));
        }
        let from = Forge::read(&place.remote.url).filter(|from| from.host == forge.host);
        let Some(from) = from else { return Ok((None, PullAnswer::Elsewhere)) };
        let head = self.git.log(worktree, 1)?.pop().map(|commit| commit.id);
        let found = self.pulls.of_branch(forge, &from, &place.branch, head.as_deref())?;
        Ok((Some(place.local), found.map_or(PullAnswer::None, PullAnswer::Found)))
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

    /// The branch of the project that `written` means. GitHub would refuse any other one, but only after the push.
    fn base_there(&self, worktree: &CanonicalPath, plan: &Plan<'_>, written: &str) -> Result<String, Failure> {
        let is_project = |remote: &Remote| Forge::read(&remote.url).is_some_and(|forge| forge.is_same(plan.forge));
        let remotes: Vec<_> = self.git.sources(worktree)?.into_iter().filter(is_project).collect();
        let is_itself = |remote: &Remote| is_into_itself(written, &remote.name, &plan.place.branch);
        if plan.is_from_the_project() && remotes.iter().any(is_itself) {
            return Err(refusal("a branch cannot be merged into itself; make a worktree for the changes"));
        }
        for remote in &remotes {
            for name in base_names(written, &remote.name) {
                match self.git.gap_to(worktree, &remote.name, name)? {
                    Some(gap) if gap.ahead == 0 => {
                        return Err(refusal(format!("the branch has no commit that {name} does not have")));
                    }
                    Some(_) => return Ok(name.to_owned()),
                    None => {}
                }
            }
        }
        let (into, written) = (plan.into(), written.trim());
        // With both names, because a clone may be set up to fetch only one branch.
        let how = remotes.first().and_then(|Remote { name: remote, .. }| {
            let is_plain = |letter: char| letter.is_alphanumeric() || "/._-".contains(letter);
            let name = base_names(written, remote)
                .pop()
                .filter(|name| !name.starts_with('-') && name.chars().all(is_plain))?;
            Some(format!("; if it is new, run \"git fetch {remote} {name}:refs/remotes/{remote}/{name}\""))
        });
        let how = how.unwrap_or_default();
        Err(refusal(format!("{into} has no branch {written:?} as far as is known here{how}")))
    }

    /// Makes a pull request. With `push`, what the remote does not have is pushed before, but not before everything was
    /// checked that can be: what was pushed cannot be taken back. Meanwhile nothing else changes the worktree, except agents.
    ///
    /// `place` is asked once nobody else is at work, as for `edit`.
    pub fn create_pull(
        &self,
        workspace: &WorkspaceId,
        place: impl FnOnce() -> Result<(CanonicalPath, Option<Forge>), Failure>,
        wish: PullWish,
    ) -> Result<String, Failure> {
        let lock_of = self.lock_of(workspace);
        let _held = hold(&lock_of)?;
        let (worktree, forge) = &place()?;
        let plan = self.plan(worktree, forge.as_ref())?;
        let is_as_agreed = |agreed: &Agreed| agreed.from == plan.name() && agreed.head == plan.head;
        let has_changed = || refusal("the branch has changed since this was asked; look at it again and repeat");
        if !wish.agreed.as_ref().map_or(!wish.push, is_as_agreed) {
            return Err(has_changed());
        }
        if wish.title.trim().is_empty() {
            return Err(refusal("the title is empty"));
        }
        let base = self.base_there(worktree, &plan, &wish.base)?;
        if plan.needs_push() && !wish.push {
            let what = if plan.place.gap.is_none() { "branch" } else { "commits" };
            return Err(refusal(format!("push the {what} first")));
        }
        // This also tells whether `gh` is there and signed in.
        let found = self.pulls.of_branch(plan.forge, &plan.from, &plan.place.branch, plan.head.as_deref())?;
        if let Some(open) = found.filter(PullRequest::is_open) {
            return Err(refusal(format!("there is one already: {}", open.url)));
        }
        // GitHub can take its time, and agents go on.
        if self.plan(worktree, forge.as_ref())? != plan {
            return Err(has_changed());
        }
        if plan.needs_push() {
            self.git.push_to(worktree, &plan.place, plan.head.as_deref())?;
        }
        let PullWish { title, body, is_draft, .. } = wish;
        let new = NewPull { from: plan.from, branch: plan.place.branch, base, title, body, is_draft };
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

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use kw_core::classes::ClassAnswer;
    use kw_core::source_control::{Branch, ChangeSet, Commit, Comparison, Digest, Discard, Versions, WorkingTree};

    use super::*;
    use crate::ports::Gap;

    struct FailingBase;

    fn unused<T>() -> Result<T, GitError> {
        Err(GitError::Unavailable("unused".into()))
    }

    impl SourceControl for FailingBase {
        fn working_tree(&self, _: &CanonicalPath) -> Result<WorkingTree, GitError> {
            unused()
        }
        fn versions(
            &self,
            _: &CanonicalPath,
            _: &std::path::Path,
            _: Option<&std::path::Path>,
            _: &Comparison,
        ) -> Result<Versions, GitError> {
            unused()
        }
        fn stage(&self, _: &CanonicalPath, _: &[std::path::PathBuf]) -> Result<(), GitError> {
            unused()
        }
        fn unstage(&self, _: &CanonicalPath, _: &[std::path::PathBuf]) -> Result<(), GitError> {
            unused()
        }
        fn resolve(&self, _: &CanonicalPath, _: &[std::path::PathBuf]) -> Result<(), GitError> {
            unused()
        }
        fn discard(&self, _: &CanonicalPath, _: &[Discard]) -> Result<(), GitError> {
            unused()
        }
        fn commit(&self, _: &CanonicalPath, _: &str) -> Result<(), GitError> {
            unused()
        }
        fn exchange(&self, _: &CanonicalPath, _: Exchange) -> Result<(), GitError> {
            unused()
        }
        fn changes_since(&self, _: &CanonicalPath, _: &str) -> Result<ChangeSet, GitError> {
            unused()
        }
        fn changes_of(&self, _: &CanonicalPath, _: &str) -> Result<ChangeSet, GitError> {
            unused()
        }
        fn changes_in(&self, _: &CanonicalPath, _: &str) -> Result<ChangeSet, GitError> {
            unused()
        }
        fn ignored(
            &self,
            _: &CanonicalPath,
            _: &[std::path::PathBuf],
        ) -> Result<HashSet<std::path::PathBuf>, GitError> {
            unused()
        }
        fn log(&self, _: &CanonicalPath, _: u32) -> Result<Vec<Commit>, GitError> {
            unused()
        }
        fn digest(&self, _: &CanonicalPath, base: Option<&str>) -> Result<Digest, GitError> {
            let base = if base.is_some() { BaseState::Known } else { BaseState::Unknown };
            Ok(Digest { branch: Some("topic".into()), uncommitted: 2, conflicts: 1, base, ..Digest::default() })
        }
        fn full_name(&self, _: &CanonicalPath, name: &str) -> Result<String, GitError> {
            Ok(name.to_owned())
        }
        fn branches(&self, _: &CanonicalPath) -> Result<Vec<Branch>, GitError> {
            unused()
        }
        fn merge(&self, _: &CanonicalPath, _: &str) -> Result<(), GitError> {
            unused()
        }
        fn push_place(&self, _: &CanonicalPath) -> Result<PushPlace, GitError> {
            unused()
        }
        fn push_to(&self, _: &CanonicalPath, _: &PushPlace, _: Option<&str>) -> Result<(), GitError> {
            unused()
        }
        fn sources(&self, _: &CanonicalPath) -> Result<Vec<Remote>, GitError> {
            unused()
        }
        fn gap_to(&self, _: &CanonicalPath, _: &str, _: &str) -> Result<Option<Gap>, GitError> {
            unused()
        }
        fn followed(&self, _: &CanonicalPath, _: &str) -> Result<Option<(String, String)>, GitError> {
            unused()
        }
        fn messages(&self, _: &CanonicalPath, _: &str) -> Result<Vec<String>, GitError> {
            unused()
        }
        fn pull_template(&self, _: &CanonicalPath) -> Option<String> {
            None
        }
    }

    struct NoPulls;

    impl PullRequests for NoPulls {
        fn of_branch(&self, _: &Forge, _: &Forge, _: &str, _: Option<&str>) -> Result<Option<PullRequest>, PullError> {
            Err(PullError::Offline)
        }
        fn create(&self, _: &CanonicalPath, _: &Forge, _: &NewPull) -> Result<String, PullError> {
            Err(PullError::Offline)
        }
    }

    struct NoClasses;

    impl ClassReader for NoClasses {
        fn classes(&self, _: &CanonicalPath, _: &ClassQuery) -> Result<ClassAnswer, String> {
            Err("unused".into())
        }
    }

    #[test]
    fn given_digest_with_failing_base_lookup_when_looking_then_counts_stay_and_base_is_failed() {
        // Given
        let trees = WorkingTrees::new(Arc::new(FailingBase), Arc::new(NoPulls), Arc::new(NoClasses));
        let path = CanonicalPath::new("/w/fix").unwrap();

        // When
        let reply = trees
            .look(
                &path,
                Look::Digest,
                || Err(Failure::new(FailureKind::Unavailable, "the base could not be looked up")),
                None,
            )
            .unwrap();

        // Then
        let Reply::Digest(digest) = reply else { panic!("{reply:?}") };
        assert_eq!(
            (digest.base, digest.uncommitted, digest.conflicts, digest.review_scope()),
            (BaseState::Failed, 2, 1, Some(Scope::Uncommitted))
        );
    }
}
