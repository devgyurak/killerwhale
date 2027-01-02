//! Boundaries implemented by adapters.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime};

use kw_core::agent::{AgentHooks, AgentKind, Signal};
use kw_core::archive::Snapshot;
use kw_core::backup::{Key, Readers, Recipe, Secret};
use kw_core::checkpoint::Saved;
use kw_core::classes::{ClassAnswer, ClassQuery};
use kw_core::computer;
use kw_core::evidence::Changed;
use kw_core::files::{Entry, Found, Search};
use kw_core::forge::{Forge, Remote};
use kw_core::git::{ListedWorktree, Status};
use kw_core::id::{SessionId, WorkspaceId};
use kw_core::limits::Limits;
use kw_core::path::CanonicalPath;
use kw_core::project::{Millis, Workspace};
use kw_core::pull_request::PullRequest;
use kw_core::removal::{Known, Working};
use kw_core::session::GridSize;
use kw_core::source_control::{
    Branch, ChangeSet, Commit, Comparison, Digest, Discard, Exchange, Scope, Versions, WorkingTree,
};
use kw_core::transcript::Record;
use zeroize::Zeroizing;

pub trait Clock: Send + Sync {
    fn now(&self) -> Millis;

    /// Only to measure how long something takes. It goes on evenly, also when somebody sets the clock.
    fn ticks(&self) -> Millis {
        self.now()
    }

    fn wait(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// A short random string that does not repeat.
pub trait Ids: Send + Sync {
    fn fresh(&self) -> String;
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("cannot open or read the store: {0}")]
    Unavailable(String),
    #[error("data was written by a newer killerwhale (version {found}, supported {supported})")]
    TooNew { found: u32, supported: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Put { kind: &'static str, id: String, json: String },
    Delete { kind: &'static str, id: String },
}

/// JSON documents addressed by kind and id. The daemon is the only writer.
pub trait Store: Send + Sync {
    fn load(&self, kind: &str) -> Result<Vec<(String, String)>, StoreError>;
    /// Applies all changes or none.
    fn commit(&self, changes: &[Change]) -> Result<(), StoreError>;
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum GitError {
    #[error("not a git repository: {}", .0.display())]
    NotARepository(PathBuf),
    #[error("git {command} failed: {message}")]
    Failed { command: String, message: String },
    #[error("git {0} did not finish in time")]
    TimedOut(String),
    #[error("cannot run git: {0}")]
    Unavailable(String),
    #[error("{0}")]
    Refused(String),
    /// The worktree was moved aside for removal and could not be moved back.
    #[error("{message}; the worktree is now at {}", .path.display())]
    Stranded { path: PathBuf, message: String },
}

/// The repository that contains a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoLocation {
    /// Root of the working tree the folder belongs to. None in a bare repository.
    pub toplevel: Option<CanonicalPath>,
    /// Root of the main working tree, or the repository folder when bare. None when git cannot tell: a linked worktree of
    /// a repository made with `--separate-git-dir` leads only to the git data.
    pub main_root: Option<CanonicalPath>,
    /// Git data that all worktrees of the repository share.
    pub common_dir: CanonicalPath,
}

#[derive(Debug, Clone)]
pub struct NewWorktree<'a> {
    pub repo: &'a CanonicalPath,
    pub path: &'a Path,
    pub branch: &'a str,
    pub base: &'a str,
}

/// What could disappear together with a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeInspection {
    pub uncommitted: Known<u32>,
    pub orphan_commits: Known<u32>,
    pub unpushed_commits: Known<u32>,
    /// Without what can be rebuilt.
    pub ignored_files: Known<u32>,
    pub operation_in_progress: Known<bool>,
    pub submodules: Known<bool>,
    pub hidden_changes: Known<bool>,
    /// Differs when the list of changed and ignored files does.
    pub digest: Option<u64>,
}

/// What is left of a removed worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Retired {
    /// Set when something could not be deleted.
    pub leftover: Option<PathBuf>,
    /// Files that git cannot store stayed next to the original place.
    pub kept: bool,
    /// Ignored folders that were deleted because they can be rebuilt.
    pub dropped: Vec<PathBuf>,
    /// Branch that was deleted, too, because the default branch has all of it.
    pub branch: Option<String>,
    /// New branch that holds the commits of a worktree without a branch.
    pub preserved: Option<String>,
}

pub trait Git: Send + Sync {
    fn locate(&self, dir: &CanonicalPath) -> Result<RepoLocation, GitError>;
    /// The first entry is the main working tree.
    fn worktrees(&self, repo: &CanonicalPath) -> Result<Vec<ListedWorktree>, GitError>;
    /// Something else when `worktrees` would say something else by now. Cheap enough to be asked all the time. None when the
    /// repository cannot be read.
    fn stamp(&self, repo: &CanonicalPath) -> Option<u64>;
    fn status(&self, worktree: &CanonicalPath) -> Result<Status, GitError>;
    /// Full name of the ref to base new worktrees on, which nothing else can be called. An error when there are no commits.
    fn default_base(&self, repo: &CanonicalPath) -> Result<String, GitError>;
    fn remotes(&self, repo: &CanonicalPath) -> Result<Vec<Remote>, GitError>;
    fn branch_exists(&self, repo: &CanonicalPath, branch: &str) -> Result<bool, GitError>;
    fn add_worktree(&self, new: &NewWorktree<'_>) -> Result<(), GitError>;
    fn inspect(&self, worktree: &CanonicalPath) -> WorktreeInspection;
    /// Saves the working tree and index as commits held by `ref_name`. Does not change the working tree.
    fn snapshot(&self, worktree: &CanonicalPath, ref_name: &str) -> Result<Snapshot, GitError>;
    /// Removes only if nothing changed since the snapshot. Ignored files that cannot be rebuilt are kept in
    /// `Archive::aside`. `may_hide`: also when git was told not to look at some files, whose changes are lost then. After an
    /// error other than `Stranded` the worktree is in its place and complete. `is_free`: see `remove`.
    fn remove_snapshotted(
        &self,
        repo: &CanonicalPath,
        worktree: &CanonicalPath,
        snapshot: &Snapshot,
        may_hide: bool,
        is_free: &dyn Fn(&CanonicalPath) -> bool,
    ) -> Result<Retired, GitError>;
    /// Does git still keep repositories of submodules for a worktree whose folder is gone?
    fn has_left_submodules(&self, repo: &CanonicalPath, worktree: &CanonicalPath, ignores_case: bool) -> Known<bool>;
    /// Deletes a worktree if it still is as `seen`. After an error other than `Stranded` it is in its place and complete.
    /// `ignores_case`: what `Files::ignores_case` says, which finds a folder that is gone. `is_free` is asked about the
    /// place the worktree was moved to, right before it is deleted: whoever came in the meantime is there, too.
    fn remove(
        &self,
        repo: &CanonicalPath,
        worktree: &CanonicalPath,
        ignores_case: bool,
        seen: &WorktreeInspection,
        is_free: &dyn Fn(&CanonicalPath) -> bool,
    ) -> Result<Retired, GitError>;
    /// Recreates the worktree from a snapshot, on its branch if that has not moved, otherwise detached, and puts the kept
    /// files back. Can be repeated after a failure.
    fn restore(
        &self,
        repo: &CanonicalPath,
        path: &Path,
        branch: Option<&str>,
        snapshot: &Snapshot,
    ) -> Result<(), GitError>;
    fn delete_ref(&self, repo: &CanonicalPath, name: &str) -> Result<(), GitError>;
    /// Deletes the files kept for an archive. A folder that somebody else put there since then stays.
    fn discard_kept(&self, worktree: &CanonicalPath, snapshot: &Snapshot) -> Result<(), GitError>;
}

/// Work with the changes of one working tree. Paths are relative to its root and always meant literally.
pub trait SourceControl: Send + Sync {
    fn working_tree(&self, worktree: &CanonicalPath) -> Result<WorkingTree, GitError>;
    /// The changes of some paths, without the cap of the whole working tree.
    fn working_files(&self, _: &CanonicalPath, _: &[PathBuf]) -> Result<WorkingTree, GitError> {
        Err(GitError::Refused("single file changes are not supported".into()))
    }
    /// The changes of one path, without the cap of the whole working tree.
    fn working_file(&self, worktree: &CanonicalPath, path: &Path) -> Result<WorkingTree, GitError> {
        self.working_files(worktree, &[path.to_path_buf()])
    }
    /// What one scope changed at some paths, without the cap of the whole list.
    fn changes_at_many(&self, _: &CanonicalPath, _: &Scope, _: &[PathBuf]) -> Result<ChangeSet, GitError> {
        Err(GitError::Refused("single path changes are not supported".into()))
    }
    /// What one scope changed at one path, without the cap of the whole list.
    fn change_at(&self, worktree: &CanonicalPath, scope: &Scope, path: &Path) -> Result<ChangeSet, GitError> {
        self.changes_at_many(worktree, scope, &[path.to_path_buf()])
    }
    /// Both versions of a file. `original` is its name in the first one, if that was another.
    fn versions(
        &self,
        worktree: &CanonicalPath,
        path: &Path,
        original: Option<&Path>,
        comparison: &Comparison,
    ) -> Result<Versions, GitError>;
    /// Refuses files with conflicts: git would take them for solved.
    fn stage(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<(), GitError>;
    fn unstage(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<(), GitError>;
    /// Takes the files as they are now for the solution.
    fn resolve(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<(), GitError>;
    /// Throws away what is not staged. Nothing happens when one of the files is not as the user saw it.
    fn discard(&self, worktree: &CanonicalPath, files: &[Discard]) -> Result<(), GitError>;
    fn commit(&self, worktree: &CanonicalPath, message: &str) -> Result<(), GitError>;
    fn exchange(&self, worktree: &CanonicalPath, exchange: Exchange) -> Result<(), GitError>;
    /// Everything that was done since the branch left `base`, committed or not.
    fn changes_since(&self, worktree: &CanonicalPath, base: &str) -> Result<ChangeSet, GitError>;
    /// Everything that `base` has got since the branch left it.
    fn changes_of(&self, worktree: &CanonicalPath, base: &str) -> Result<ChangeSet, GitError>;
    fn changes_in(&self, worktree: &CanonicalPath, commit: &str) -> Result<ChangeSet, GitError>;
    /// Those of the paths that git ignores.
    fn ignored(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<HashSet<PathBuf>, GitError>;
    /// The newest first.
    fn log(&self, worktree: &CanonicalPath, most: u32) -> Result<Vec<Commit>, GitError>;
    /// `base` is None when nobody can tell what the worktree was made from.
    fn digest(&self, worktree: &CanonicalPath, base: Option<&str>) -> Result<Digest, GitError>;
    /// The whole name of a ref the user may have written short. What is none, like a commit, stays as it is.
    fn full_name(&self, worktree: &CanonicalPath, name: &str) -> Result<String, GitError>;
    /// Those of the repository and of its remotes, the last one with a commit first.
    fn branches(&self, worktree: &CanonicalPath) -> Result<Vec<Branch>, GitError>;
    /// Merges what is new in `base` into the current branch. One of a remote is fetched before.
    fn merge(&self, worktree: &CanonicalPath, base: &str) -> Result<(), GitError>;
    /// Where a push of the current branch would go. Refused when that is not clear, or is no branch there.
    fn push_place(&self, worktree: &CanonicalPath) -> Result<PushPlace, GitError>;
    /// Pushes to a place that was found before. Refused when the branch is not at `head` any more.
    fn push_to(&self, worktree: &CanonicalPath, place: &PushPlace, head: Option<&str>) -> Result<(), GitError>;
    /// The remotes with the addresses they are fetched from.
    fn sources(&self, worktree: &CanonicalPath) -> Result<Vec<Remote>, GitError>;
    /// How the current branch differs from a branch of a remote. None when the remote has none with exactly this name, as far
    /// as is known here.
    fn gap_to(&self, worktree: &CanonicalPath, remote: &str, branch: &str) -> Result<Option<Gap>, GitError>;
    /// The remote of a ref like `refs/remotes/origin/main`, and the name of the branch there. None for other refs.
    fn followed(&self, worktree: &CanonicalPath, name: &str) -> Result<Option<(String, String)>, GitError>;
    /// Messages of the commits since the branch left `base`, the newest first.
    fn messages(&self, worktree: &CanonicalPath, base: &str) -> Result<Vec<String>, GitError>;
    /// What the project wants a pull request to begin with.
    fn pull_template(&self, worktree: &CanonicalPath) -> Option<String>;
}

/// Tries merges of worktrees out, with what is not committed, too. Nothing is written into the repository.
pub trait Rehearsals: Send + Sync {
    /// `repo` is any working tree of the repository, or the repository itself. What is made here is gone with the result.
    fn open<'a>(&'a self, repo: &CanonicalPath) -> Result<Box<dyn Rehearsal + 'a>, GitError>;
}

/// A worktree as it was at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    /// Its last commit.
    pub head: String,
    /// Stands for the content of all its files that git does not ignore, except new ones that are very large.
    pub tree: String,
    /// Holds that content, and comes after `head`. It is `head` itself when everything is committed.
    pub commit: String,
}

/// Names of commits are valid for as long as this lives.
pub trait Rehearsal {
    fn take(&self, worktree: &CanonicalPath) -> Result<Taken, GitError>;
    /// None when there is no such commit.
    fn commit_of(&self, name: &str) -> Result<Option<String>, GitError>;
    /// Is a commit a part of what `later` has?
    fn is_in(&self, commit: &str, later: &str) -> Result<bool, GitError>;
    /// Merges two commits. Answers the merged one, or the files that somebody has to put together.
    fn merge(&self, ours: &str, theirs: &str) -> Result<Result<String, Vec<PathBuf>>, GitError>;
    /// The files a commit changes since it left `base`.
    fn changes(&self, base: &str, commit: &str) -> Result<Vec<Changed>, GitError>;
    /// The commit where two have parted.
    fn fork_of(&self, one: &str, other: &str) -> Result<Option<String>, GitError>;
    /// A repository of its own with the files of a commit, below a temporary folder. It is gone with the result.
    fn copy<'a>(&'a self, commit: &str) -> Result<Box<dyn WorkCopy + 'a>, GitError>;
}

/// Keeps the files of worktrees in folders outside of the repository. Neither its commits nor what is staged change.
pub trait Checkpoints: Send + Sync {
    /// Keeps all files that git does not ignore in `store`.
    fn save(&self, worktree: &CanonicalPath, store: &Path) -> Result<Saved, GitError>;
    /// The files that are different in two trees, each with the folder it is in.
    fn between(
        &self,
        worktree: &CanonicalPath,
        stores: [&Path; 2],
        from: &str,
        to: &str,
    ) -> Result<Vec<Changed>, GitError>;
    /// How many lines were added or deleted between two trees.
    fn lines(&self, worktree: &CanonicalPath, stores: [&Path; 2], from: &str, to: &str) -> Result<u32, GitError>;
    /// Deletes a folder with files that were kept. One that is not there is as good.
    fn discard(&self, folder: &Path) -> Result<(), GitError>;
    /// Makes the files as they were `then`. Refuses when they are not as in `now`, or when something would be lost that is
    /// in no checkpoint. `stores` has the folders of the two.
    fn bring_back(
        &self,
        worktree: &CanonicalPath,
        stores: [&Path; 2],
        now: &Saved,
        then: &Saved,
    ) -> Result<Vec<Changed>, GitError>;
}

/// Files somebody can run programs in without touching a worktree.
pub trait WorkCopy {
    fn path(&self) -> &Path;
    /// Makes these files as they are in another commit.
    fn take(&self, commit: &str, files: &[Changed]) -> Result<(), GitError>;
}

/// The current branch on its remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPlace {
    /// With the address it is pushed to, which can be another one than it is fetched from.
    pub remote: Remote,
    /// Its name here, without `refs/heads/`.
    pub local: String,
    /// Does it follow a branch already? The first push makes it follow the one it goes to.
    pub is_following: bool,
    /// Its name there, without `refs/heads/`.
    pub branch: String,
    /// None when it is not there, as far as is known here.
    pub gap: Option<Gap>,
}

/// Commits that only one of two sides has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Gap {
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PullError {
    #[error("gh, the program of GitHub, is not installed")]
    Missing,
    #[error("gh is not signed in; run `gh auth login`")]
    SignedOut,
    #[error("GitHub takes no more questions for now; this is asked again in a few minutes")]
    RateLimited,
    #[error("the account gh is signed in with may not see this repository")]
    Denied,
    #[error("GitHub does not answer")]
    Offline,
    #[error("{0}")]
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPull {
    /// The project that has the branch.
    pub from: Forge,
    pub branch: String,
    pub base: String,
    pub title: String,
    pub body: String,
    pub is_draft: bool,
}

pub trait PullRequests: Send + Sync {
    /// The one for `forge` of a branch in the project `from`, whose last commit here is `head`.
    fn of_branch(
        &self,
        forge: &Forge,
        from: &Forge,
        branch: &str,
        head: Option<&str>,
    ) -> Result<Option<PullRequest>, PullError>;
    /// Returns its address.
    fn create(&self, worktree: &CanonicalPath, forge: &Forge, new: &NewPull) -> Result<String, PullError>;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    #[error("{} does not exist", .0.display())]
    Missing(PathBuf),
    #[error("{} exists already", .0.display())]
    Exists(PathBuf),
    #[error("{} is outside of this workspace", .0.display())]
    Outside(PathBuf),
    #[error("{path}: {1}", path = .0.display())]
    Unfit(PathBuf, &'static str),
    #[error("{path}: {1}", path = .0.display())]
    Failed(PathBuf, String),
}

/// `mark` tells whether a file was written since, without reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileRead {
    /// The mark is still the one that was given.
    Same,
    Bytes {
        bytes: Vec<u8>,
        mark: u64,
    },
    TooLarge {
        mark: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    Done {
        mark: u64,
    },
    /// It has other content than the one that was to be replaced.
    Changed,
    Missing,
}

/// The files of a worktree. Paths are relative to its root, and nothing outside of it is changed, not through links
/// either.
///
/// `keep`: folders that nobody may move or delete, not even with one around them. Links may lead into them under another
/// name, so whoever follows the links compares. The same goes for the data of git, which nothing here changes.
pub trait FileTree: Send + Sync {
    /// Without the names nobody edits (`kw_core::files::HIDDEN`). An empty path is the root.
    fn list(&self, root: &CanonicalPath, folder: &Path) -> Result<Vec<Entry>, FileError>;
    /// `mark`: of the last time it was read. Follows links.
    fn read(&self, root: &CanonicalPath, file: &Path, mark: Option<u64>, most: u64) -> Result<FileRead, FileError>;
    /// Replaces a file if its content has the stamp `over`, or whatever it has without one. The file stays the same one,
    /// with its mode and links. `may_create`: also when it does not exist any more.
    fn write(
        &self,
        root: &CanonicalPath,
        file: &Path,
        bytes: &[u8],
        over: Option<u64>,
        may_create: bool,
    ) -> Result<Written, FileError>;
    /// Makes the folders above it, too. Never replaces anything.
    fn create(&self, root: &CanonicalPath, path: &Path, is_folder: bool) -> Result<(), FileError>;
    /// Copies a file next to itself, under a new name.
    fn copy(&self, root: &CanonicalPath, file: &Path) -> Result<PathBuf, FileError>;
    /// Copies a file or folder from outside into `into`, under a new name where its own is taken. What is there
    /// under that name is whole, and nothing stays when it fails or `stop` is set. Links are left out and counted, because
    /// they would lead somewhere else, or out of the workspace.
    fn bring(
        &self,
        root: &CanonicalPath,
        from: &Path,
        into: &Path,
        stop: &AtomicBool,
    ) -> Result<(PathBuf, usize), FileError>;
    /// Never replaces anything.
    fn rename(&self, root: &CanonicalPath, from: &Path, to: &Path, keep: &[CanonicalPath]) -> Result<(), FileError>;
    /// `Failed` when there is no trash for it.
    fn trash(&self, root: &CanonicalPath, path: &Path, keep: &[CanonicalPath]) -> Result<(), FileError>;
    /// Cannot be undone.
    fn delete(&self, root: &CanonicalPath, path: &Path, keep: &[CanonicalPath]) -> Result<(), FileError>;
    /// The files that git does not ignore, at most so many, and whether there are more. Nothing below `skip`.
    fn names(
        &self,
        root: &CanonicalPath,
        skip: &[CanonicalPath],
        most: usize,
    ) -> Result<(Vec<PathBuf>, bool), FileError>;
    /// Looks through the same files. Ends early once `stop` is set.
    fn search(
        &self,
        root: &CanonicalPath,
        skip: &[CanonicalPath],
        search: &Search,
        stop: &AtomicBool,
    ) -> Result<Found, FileError>;
}

/// Paths of a workspace to watch. They are relative to its root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchPaths {
    pub folders: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WatchError {
    #[error("this file system does not report changes")]
    Remote,
    #[error("too many paths are watched")]
    TooMany,
    #[error("other watches hold the slots")]
    Busy,
    #[error("this workspace is still being opened for watching")]
    Pending,
    #[error("too few descriptors remain for this watch")]
    LowDescriptors,
    #[error("the file system watcher is not available: {0}")]
    Failed(String),
    #[error("{0}")]
    Invalid(String),
    #[error("watched paths changed while they were registered")]
    Changed,
    #[error("no file system watcher runs here")]
    Unavailable,
}

/// Watches visible paths of a worktree without following folders.
pub trait Watches: Send + Sync {
    fn watch(&self, root: &CanonicalPath, paths: &WatchPaths) -> Result<Box<dyn Watched>, WatchError>;
}

/// A watch that ends when dropped.
pub trait Watched: Send {
    /// Waits for changed paths, relative to the root. None when the time passed with nothing.
    fn next(&mut self, timeout: Duration) -> Result<Option<Vec<PathBuf>>, WatchError>;
    /// Wakes a waiting `next`, so a watch whose client left can be dropped promptly.
    fn waker(&self) -> Box<dyn Fn() + Send + Sync>;
    /// Paths that this watch left out, to be polled by the client.
    fn dropped(&self) -> WatchPaths {
        WatchPaths::default()
    }
}

/// Reads the classes in the source files of a worktree. The query names the base of what it compares.
pub trait ClassReader: Send + Sync {
    fn classes(&self, worktree: &CanonicalPath, query: &ClassQuery) -> Result<ClassAnswer, String>;
}

/// Reads and operates windows of other applications. `scope` says whose element indexes these are.
pub trait ComputerUse: Send + Sync {
    fn ask(&self, scope: &str, ask: &computer::Ask) -> Result<computer::Answer, computer::Refusal>;
}

pub trait Files: Send + Sync {
    /// Resolves symlinks and letter case. An error when the path does not exist.
    fn canonicalize(&self, path: &Path) -> std::io::Result<CanonicalPath>;
    /// For a missing path, resolves the nearest existing ancestor and appends the rest. For agents running in a deleted folder.
    fn canonicalize_lossy(&self, path: &Path) -> std::io::Result<CanonicalPath>;
    /// Does the volume of a folder, which may be gone, take names in any letter case? False when it does not tell.
    fn ignores_case(&self, path: &Path) -> bool;
    /// The same for a folder however it is moved or renamed on its volume, and different for one that is made later. None
    /// when that cannot be told.
    fn identity(&self, path: &Path) -> Option<String>;
    fn is_dir(&self, path: &Path) -> bool;
    /// Counts as present when it cannot be checked.
    fn may_exist(&self, path: &Path) -> bool;
    fn create_dir_all(&self, path: &Path) -> std::io::Result<()>;
    /// Follows a folder from now on, wherever it is moved. An error when it is not there.
    fn hold(&self, path: &Path) -> std::io::Result<Box<dyn HeldFolder>>;
}

pub trait HeldFolder: Send + Sync {
    /// Where it is now, without links. None when it was deleted or that cannot be told.
    fn path(&self) -> Option<PathBuf>;
}

/// Keeps the computer awake until it is dropped.
pub trait Hold: Send {
    /// False when it has ended by itself.
    fn is_held(&mut self) -> bool;
}

pub trait Power: Send + Sync {
    fn hold(&self) -> std::io::Result<Box<dyn Hold>>;
}

/// Terminals and other programs working in a workspace.
pub trait LiveSessions: Send + Sync {
    fn count_in(&self, workspace: &Workspace) -> Known<Working>;
}

/// Text that the user has typed into files and not saved.
pub trait Unsaved: Send + Sync {
    /// In how many files.
    fn count_in(&self, workspace: &WorkspaceId) -> u32;
}

/// What to run in a new terminal.
#[derive(Debug, Clone)]
pub struct TerminalSpec {
    /// Program and arguments. Empty means the user's login shell.
    pub command: Vec<String>,
    pub cwd: PathBuf,
    /// Added on top of the inherited environment.
    pub env: Vec<(String, String)>,
    pub size: GridSize,
    /// Screen of an earlier run, shown above the new output.
    pub previous: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    Output(Arc<[u8]>),
    Resized(GridSize),
    /// None when a signal killed the program. Always the last event.
    Exited(Option<i32>),
}

/// A client's view of a terminal: its state now, and everything after it with no gap or overlap.
pub struct Attachment {
    pub size: GridSize,
    /// Terminal state in libghostty's snapshot format.
    pub snapshot: Vec<u8>,
    /// Ends without `Exited` when the client fell too far behind. Attach again to catch up.
    pub events: Receiver<TerminalEvent>,
}

/// Facts about a running terminal, reported as they change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalNotice {
    Title(String),
    /// A title with the foreground group sampled around the terminal read.
    TitleAt {
        title: String,
        foreground: Option<u32>,
        after: Option<u32>,
        stable: bool,
        at: Millis,
    },
    /// Folder reported by the shell through OSC 7.
    Cwd(PathBuf),
    Bell,
    /// Notification sent by a program through OSC 9 or 777.
    Notification {
        title: String,
        body: String,
    },
    /// The program said what it is doing (OSC 7501).
    Program(Signal),
    /// A program report with the foreground group sampled around the terminal read.
    ProgramAt {
        signal: Signal,
        foreground: Option<u32>,
        after: Option<u32>,
        stable: bool,
    },
    /// The last notice. `screen` is the final state, in the same format as `Attachment::snapshot`.
    Exited {
        code: Option<i32>,
        screen: Option<Vec<u8>>,
    },
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum TerminalError {
    #[error("cannot start {program}: {message}")]
    Spawn { program: String, message: String },
    #[error("the terminal has ended")]
    Ended,
    #[error("the program is not reading its input")]
    InputFull,
    #[error("terminal failure: {0}")]
    Failed(String),
}

/// Whether a guarded paste or Enter may still go to the recipient it was checked for.
pub trait Delivery: Send + Sync {
    fn allowed(&self) -> bool;
}

/// What became of a guarded write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivered {
    All,
    /// The guard refused it before any byte was written.
    Rejected,
    /// Some bytes were written before the guard refused, the queue timed out, or writing failed.
    Partial,
}

/// The eventual outcome of a guarded write.
pub trait DeliveryReceipt: Send + Sync {
    /// None when no outcome arrived before the timeout.
    fn wait(&self, timeout: Duration) -> Option<Result<Delivered, TerminalError>>;
    /// Keeps what has not been written yet from being written. True when that is all of it, so nothing has reached or will
    /// reach the program. Otherwise the outcome follows.
    fn cancel(&self) -> bool;
}

struct Settled(Result<Delivered, TerminalError>);

impl DeliveryReceipt for Settled {
    fn wait(&self, _: Duration) -> Option<Result<Delivered, TerminalError>> {
        Some(match &self.0 {
            Ok(delivered) => Ok(*delivered),
            Err(e) => Err(e.clone()),
        })
    }

    fn cancel(&self) -> bool {
        matches!(self.0, Ok(Delivered::Rejected) | Err(_))
    }
}

pub trait Terminal: Send + Sync {
    fn attach(&self) -> Result<Attachment, TerminalError>;
    fn write(&self, bytes: &[u8]) -> Result<(), TerminalError>;
    /// Writes bytes that may only reach the terminal while the delivery guard allows it. The returned receipt reports
    /// whether the whole paste, none of it, or only part of it was written.
    fn write_guarded(
        &self,
        bytes: &[u8],
        delivery: Arc<dyn Delivery>,
    ) -> Result<Arc<dyn DeliveryReceipt>, TerminalError> {
        if !delivery.allowed() {
            return Ok(Arc::new(Settled(Ok(Delivered::Rejected))));
        }
        let outcome = self.write(bytes).map(|()| Delivered::All);
        Ok(Arc::new(Settled(outcome)))
    }
    /// Gives the program a key before this returns, or fails with `InputFull` while it has not taken what came before. What
    /// `write` takes may wait, and cannot be taken back when the user says no meanwhile. A short text that the system holds
    /// for the program counts as taken: nobody is told when it has read that.
    fn press(&self, key: u8) -> Result<(), TerminalError>;
    /// Presses a key only if the delivery guard still allows it.
    fn press_guarded(&self, key: u8, delivery: Arc<dyn Delivery>) -> Result<bool, TerminalError> {
        if !delivery.allowed() {
            return Ok(false);
        }
        self.press(key)?;
        Ok(true)
    }
    /// Does the program in front take bracketed paste, so line breaks in a paste do not submit it?
    fn bracketed_paste(&self) -> Result<bool, TerminalError>;
    fn resize(&self, size: GridSize) -> Result<(), TerminalError>;
    /// Screen and scrollback as plain text.
    fn text(&self) -> Result<String, TerminalError>;
    fn snapshot(&self) -> Result<Vec<u8>, TerminalError>;
    /// Grows with every piece of output. Tells whether a stored screen is out of date.
    fn output_count(&self) -> u64;
    /// Process of the program. It leads the terminal session, to which everything started from it belongs.
    fn leader(&self) -> Option<u32>;
    /// Process group that is in front now and reads what is typed.
    fn foreground(&self) -> Option<u32>;
    /// Hangs up, then kills what is still there after a grace period. Returns at once.
    fn terminate(&self);
}

/// A running program, of any user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    /// It has a terminal.
    pub interactive: bool,
    /// Program and arguments. May hold secrets, so they are never logged or stored.
    pub arguments: Vec<String>,
}

pub trait Processes: Send + Sync {
    /// Everything that runs. Does not include programs that ended and wait to be reaped.
    fn list(&self) -> std::io::Result<Vec<Process>>;
    /// Current folder of a process. None when it is gone or belongs to somebody else.
    fn cwd(&self, pid: u32) -> Option<PathBuf>;
    /// Leader of the terminal session a process belongs to. None when it is gone. 0 when it is there without one that has a
    /// number here, as parts of the Linux kernel are.
    fn session_of(&self, pid: u32) -> Option<u32>;
    /// Process group, which is what a terminal has in front. None and 0 mean the same as for the session.
    fn group_of(&self, pid: u32) -> Option<u32>;
    /// Parent process. None when it is gone or belongs to somebody else.
    fn parent_of(&self, pid: u32) -> Option<u32>;
    /// When it began, in a unit of the system. Numbers of processes are used again; together with this they are not.
    fn started(&self, pid: u32) -> Option<u64>;
    /// The same as a time, to compare with that of a file and with title times. Precise enough to tell 100 ms apart.
    fn began(&self, pid: u32) -> Option<SystemTime>;
    /// What happens in the terminal of a process. None when that cannot be told.
    fn terminal_of(&self, pid: u32) -> Option<TerminalUse>;
}

/// The agent programs on this computer.
pub trait AgentPrograms: Send + Sync {
    /// The ones the user's shell finds.
    fn installed(&self) -> Vec<AgentKind>;
    /// The ones the user's shell finds when it starts in `dir`.
    fn installed_in(&self, dir: &Path) -> Vec<AgentKind>;
    /// Command line that runs a program from the user's login shell, with everything the profile sets up, and leaves the
    /// user in that shell afterwards.
    fn in_shell(&self, command: &[String]) -> Vec<String>;
    /// Runs one line of the user in their login shell, which ends with it.
    fn line(&self, line: &str) -> Vec<String>;
    /// Arguments that make an agent report to us for as long as it runs. The user's configuration is not touched.
    fn reporting(&self, kind: AgentKind) -> Vec<String>;
    /// Whether our entries are in the settings of the agents that can have them.
    fn hooks(&self) -> Vec<AgentHooks>;
    /// Adds our entries to the settings of an agent, or takes them out. Everything else there stays. None when it can have
    /// none.
    fn set_hooks(&self, kind: AgentKind, installed: bool) -> Option<AgentHooks>;
    /// Takes out of the settings of all agents what [`Self::add_hooks`] has added, as if it had never been there: it may be
    /// added again. Tells of those where that did not work.
    fn withdraw_hooks(&self) -> Vec<AgentHooks>;
    /// Whether [`Self::add_hooks`] does anything here.
    fn adds_hooks(&self) -> bool;
    /// Adds our entries for agents that run, and for all that are installed, without having been asked, and brings old ones
    /// up to date. Not where the user has taken them out. False when it did not work for one of them.
    fn add_hooks(&self, running: &[AgentKind], with_installed: bool) -> bool;
    /// The conversation a program that runs is in, where it can be found out without its hooks. `known` is the one it had
    /// before. What was written down before the program `began` is about another one with the same number.
    fn conversation(&self, kind: AgentKind, pid: u32, began: SystemTime, known: Option<&str>) -> Option<String>;
    /// Tells what an agent has written down about a conversation, in its order. `whole` is with what its subagents have
    /// used. False when nothing was found.
    fn transcript(
        &self,
        kind: AgentKind,
        conversation: &str,
        whole: bool,
        each: &mut dyn FnMut(Record),
    ) -> Result<bool, String>;
    /// Something that is different after a conversation has got longer, without reading it. None when nothing was found.
    fn transcript_state(&self, kind: AgentKind, conversation: &str) -> Option<u64>;
    /// Asks a program how much of the plan is used. The error says for the user why it is not known.
    fn limits(&self, kind: AgentKind, now: Millis) -> Result<Limits, String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalUse {
    /// Process group that has it now.
    pub foreground: u32,
    /// Is that the group of the process itself?
    pub is_own: bool,
    /// Somebody edits a line, or uses a program that fills the screen. A shell turns this off before it runs anything.
    pub reads_keys: bool,
}

/// Screens of terminals, kept so that they survive the daemon.
pub trait Screens: Send + Sync {
    fn save(&self, session: &SessionId, screen: &[u8]) -> std::io::Result<()>;
    /// None when nothing was saved.
    fn load(&self, session: &SessionId) -> std::io::Result<Option<Vec<u8>>>;
    fn delete(&self, session: &SessionId) -> std::io::Result<()>;
}

/// Called from the terminal's own thread. Must not block or call back into the terminal.
pub type NoticeSink = Box<dyn Fn(TerminalNotice) + Send>;

pub trait Terminals: Send + Sync {
    fn spawn(&self, spec: &TerminalSpec, notices: NoticeSink) -> Result<Arc<dyn Terminal>, TerminalError>;
    /// Text of a saved screen.
    fn text_of(&self, screen: &[u8]) -> Result<String, TerminalError>;
}

/// The settings the user can edit as text.
pub trait SettingsFile: Send + Sync {
    fn path(&self) -> &Path;
    /// None when there is none.
    fn read(&self) -> Result<Option<String>, String>;
    /// Replaces it in one step, unless it is no longer what it was before. With None there is no file afterwards.
    fn write(&self, before: Option<&str>, new: Option<&str>) -> Result<(), Unwritten>;
}

/// Why a file is as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unwritten {
    /// Somebody else was faster. It can be tried again with what is there now.
    Changed,
    /// Trying again would not help, or could do harm.
    Failed(String),
}

/// Why a sealed file is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unsealed {
    /// With another password, or changed since. Nobody can tell which.
    Closed,
    /// It would take too long to try the password on it.
    Costly,
    Newer,
    Foreign,
}

/// Encrypts settings with a password.
pub trait Vault: Send + Sync {
    /// Why a new password is not taken.
    fn weakness(&self, password: &Secret) -> Option<String>;
    /// For a new password.
    fn new_recipe(&self) -> Result<Recipe, String>;
    /// Takes long, on purpose.
    fn key(&self, password: &Secret, recipe: &Recipe) -> Result<Key, String>;
    fn recipe(&self, sealed: &str) -> Result<Recipe, Unsealed>;
    fn seal(&self, key: &Key, text: &str) -> Result<String, String>;
    fn open(&self, key: &Key, sealed: &str) -> Result<Zeroizing<String>, Unsealed>;
}

/// Where the system keeps secrets of the user.
pub trait Keychain: Send + Sync {
    /// In one step, in the place of those that were there.
    fn keep(&self, keys: &[Key]) -> Result<(), String>;
    /// The newest one first. Never asks the user.
    fn keys(&self) -> Result<Vec<Key>, String>;
    fn forget(&self) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedVersion {
    pub id: String,
    pub sealed: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlaceError {
    #[error("the repository does not answer; is there a network?")]
    Offline,
    #[error("git may not do that in this repository: {0}")]
    Denied(String),
    #[error("there is no such repository, or you may not see it")]
    Missing,
    /// Somebody else has added a version meanwhile.
    #[error("another computer adds backups to this repository all the time; try again")]
    Faster,
    #[error("the branch {} of this repository has something else in it", kw_core::backup::BRANCH)]
    Foreign,
    #[error("{0}")]
    Failed(String),
}

/// The branch with the backups in a repository of the user.
pub trait BackupPlace: Send + Sync {
    /// The newest one first. Empty when there is no such branch.
    fn fetch(&self, address: &str) -> Result<Vec<SealedVersion>, PlaceError>;
    /// Adds a version after the one with this id. Nothing there is ever replaced.
    fn add(&self, address: &str, after: Option<&str>, sealed: &str) -> Result<(), PlaceError>;
    /// Gives up what is going on, and whatever comes after it, because this program ends.
    fn end(&self);
}

/// Tells who can read a repository, as far as somebody knows.
pub trait Audience: Send + Sync {
    fn readers(&self, address: &str) -> Readers;
}
