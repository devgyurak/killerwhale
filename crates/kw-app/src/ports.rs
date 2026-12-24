//! Boundaries implemented by adapters.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use kw_core::agent::{AgentKind, Signal};
use kw_core::archive::Snapshot;
use kw_core::classes::{ClassAnswer, ClassQuery};
use kw_core::git::{ListedWorktree, Status};
use kw_core::id::SessionId;
use kw_core::limits::Limits;
use kw_core::path::CanonicalPath;
use kw_core::project::{Millis, Workspace};
use kw_core::removal::{Known, Working};
use kw_core::session::GridSize;
use kw_core::source_control::{ChangeSet, Commit, Comparison, Discard, Exchange, Versions, WorkingTree};

pub trait Clock: Send + Sync {
    fn now(&self) -> Millis;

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
    fn status(&self, worktree: &CanonicalPath) -> Result<Status, GitError>;
    /// Full name of the ref to base new worktrees on, which nothing else can be called. An error when there are no commits.
    fn default_base(&self, repo: &CanonicalPath) -> Result<String, GitError>;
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
    fn changes_in(&self, worktree: &CanonicalPath, commit: &str) -> Result<ChangeSet, GitError>;
    /// The newest first.
    fn log(&self, worktree: &CanonicalPath, most: u32) -> Result<Vec<Commit>, GitError>;
}

/// Reads the classes in the source files of a worktree. The query names the base of what it compares.
pub trait ClassReader: Send + Sync {
    fn classes(&self, worktree: &CanonicalPath, query: &ClassQuery) -> Result<ClassAnswer, String>;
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

/// Terminals and other programs working in a workspace.
pub trait LiveSessions: Send + Sync {
    fn count_in(&self, workspace: &Workspace) -> Known<Working>;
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

pub trait Terminal: Send + Sync {
    fn attach(&self) -> Result<Attachment, TerminalError>;
    fn write(&self, bytes: &[u8]) -> Result<(), TerminalError>;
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
    /// Leader of the terminal session a process belongs to.
    fn session_of(&self, pid: u32) -> Option<u32>;
    /// Process group, which is what a terminal has in front.
    fn group_of(&self, pid: u32) -> Option<u32>;
    /// When it began, in a unit of the system. Numbers of processes are used again; together with this they are not.
    fn started(&self, pid: u32) -> Option<u64>;
    /// What happens in the terminal of a process. None when that cannot be told.
    fn terminal_of(&self, pid: u32) -> Option<TerminalUse>;
}

/// The agent programs on this computer.
pub trait AgentPrograms: Send + Sync {
    /// The ones the user's shell finds.
    fn installed(&self) -> Vec<AgentKind>;
    /// Command line that runs a program from the user's login shell, with everything the profile sets up, and leaves the
    /// user in that shell afterwards.
    fn in_shell(&self, command: &[String]) -> Vec<String>;
    /// Arguments that make an agent report to us for as long as it runs. The user's configuration is not touched.
    fn reporting(&self, kind: AgentKind) -> Vec<String>;
    /// Asks a program how much of the plan is used. None when it cannot tell.
    fn limits(&self, kind: AgentKind, now: Millis) -> Result<Option<Limits>, String>;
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
