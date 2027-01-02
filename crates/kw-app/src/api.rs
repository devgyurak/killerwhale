//! What clients can ask the daemon. The `kw` command and the GUI use the same requests.

use std::path::PathBuf;

use kw_core::absence::{Event, LookedAt};
use kw_core::agent::{Agent, AgentHooks, AgentKind, HookWord};
use kw_core::archive::Archive;
use kw_core::awake::{Awake, AwakeMode};
use kw_core::backup::{BackupView, Origin, Readers, Secret, Shelf};
use kw_core::checkpoint::History;
use kw_core::classes::{ClassAnswer, ClassQuery};
use kw_core::comeback::Comeback;
use kw_core::computer;
use kw_core::evidence::{Card, CheckPlan};
use kw_core::files::{Entry, Found, Search};
use kw_core::id::{AgentId, ArchiveId, DecisionId, MailId, ProjectId, RunId, SessionId, TaskId, WorkerId, WorkspaceId};
use kw_core::ledger::{Report, TaskCost, WorktreeCost};
use kw_core::limits::{Limits, Untold};
use kw_core::orchestration::{Decision, Mail, NewTask, Overview, Run, Task, Worker};
pub use kw_core::path::FileName;
use kw_core::path::any_path;
use kw_core::project::{Millis, Project, Workspace};
use kw_core::pull_request::{Agreed, PullAnswer, PullDraft};
use kw_core::radar::{Findings, MergeOrder, RadarMode};
use kw_core::removal::{Blocker, RemovalFacts, RemovalMode};
use kw_core::session::{GridSize, Session};
use kw_core::settings::Settings;
use kw_core::source_control::{
    Branch, ChangeSet, Commit, Comparison, Digest, Discard, Exchange, Scope, Versions, WorkingTree,
};
use kw_core::text::{Document, Form};
use kw_core::ui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::backup::BackUp;
use crate::rewinds::Changes;

/// Raised on every incompatible change of the types below or of the framing, once a version has been released.
pub const PROTOCOL: u32 = 3;

/// The answer to a look while the same look of the workspace is still running.
pub const LOOK_BUSY: &str = "another look is still waiting for this workspace";

/// Who is asking, from the environment of the client process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    /// Set when the client runs inside one of our terminals.
    pub session: Option<SessionId>,
    #[serde(default, with = "any_path::option")]
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSession {
    /// Folder to start in. The workspace follows from it, and has to be the one below when that is given, too.
    #[serde(default, with = "any_path::option")]
    pub dir: Option<PathBuf>,
    /// Starts in this workspace's start folder when `dir` is not given.
    pub workspace: Option<WorkspaceId>,
    /// Empty means the login shell.
    #[serde(default)]
    pub command: Vec<String>,
    pub name: Option<String>,
    pub size: Option<GridSize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAgent {
    pub kind: AgentKind,
    #[serde(default, with = "any_path::option")]
    pub dir: Option<PathBuf>,
    pub workspace: Option<WorkspaceId>,
    pub prompt: Option<String>,
    pub model: Option<String>,
    /// Conversation to continue. Agents find it only from the folder it was held in.
    pub resume: Option<String>,
    pub name: Option<String>,
    pub size: Option<GridSize>,
}

/// What the user has agreed to lose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accepted {
    #[default]
    Nothing,
    /// What these refusals have said, and nothing else that has come up meanwhile.
    To(Vec<String>),
    Everything,
}

/// Who goes on for an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Successor {
    pub kind: AgentKind,
    pub model: Option<String>,
    /// What the user adds to the request.
    pub more: Option<String>,
}

/// Where a new worker works.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkPlace {
    Folder(#[serde(with = "any_path")] PathBuf),
    Workspace(WorkspaceId),
    /// A worktree made for it.
    NewWorktree {
        project: ProjectId,
        name: String,
        base: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Candidate {
    /// An agent started for the task.
    New { kind: AgentKind, model: Option<String>, place: WorkPlace },
    /// One that runs already.
    Running {
        agent: AgentId,
        /// Also when it has not told what it is doing.
        #[serde(default)]
        unsure: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewWorker {
    pub task: TaskId,
    pub who: Candidate,
    /// Try a failed task again.
    #[serde(default)]
    pub retry: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Recipient {
    /// Whoever coordinates the run.
    Coordinator,
    Worker(WorkerId),
    /// Every worker of the run that has a task, except the sender.
    Workers,
}

/// What to see of the source control of a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "see", rename_all = "snake_case")]
pub enum Look {
    /// What is not committed.
    Changes,
    /// What is not committed for one path, also when the full list is capped.
    ChangesAt {
        #[serde(with = "any_path")]
        path: PathBuf,
    },
    /// What is not committed for several paths in one scan.
    ChangesAtMany {
        #[serde(with = "any_path::list")]
        paths: Vec<PathBuf>,
    },
    /// What one scope changed at one path, also when the full list is capped.
    ChangeAt {
        scope: Scope,
        #[serde(with = "any_path")]
        path: PathBuf,
    },
    /// What one scope changed at several paths in one comparison.
    ChangeAtMany {
        scope: Scope,
        #[serde(with = "any_path::list")]
        paths: Vec<PathBuf>,
    },
    /// A file before and after.
    Versions {
        #[serde(with = "any_path")]
        path: PathBuf,
        /// Its name before, if that was another.
        #[serde(default, with = "any_path::option")]
        original: Option<PathBuf>,
        comparison: Comparison,
    },
    /// Everything since the branch left another one. None means the one the worktree was made from.
    Since {
        base: Option<String>,
    },
    /// What another branch has got since this one left it.
    Incoming {
        base: String,
    },
    /// What a commit changed.
    Commit {
        id: String,
    },
    Log {
        most: u32,
    },
    /// How far it has come, in a few numbers.
    Digest,
    /// Branches to start another one from.
    Branches,
    /// The pull request of its branch. Asks GitHub.
    PullRequest,
    /// Text for a new pull request.
    PullDraft,
    /// Changes class by class, or the classes there are.
    Classes {
        query: ClassQuery,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "edit", rename_all = "snake_case")]
pub enum Edit {
    Stage {
        files: Vec<FileName>,
    },
    Unstage {
        files: Vec<FileName>,
    },
    /// Takes files that had conflicts as they are now for the solution.
    Resolve {
        files: Vec<FileName>,
    },
    /// Cannot be undone.
    Discard {
        files: Vec<Discard>,
    },
    /// Commits what is staged.
    Commit {
        message: String,
    },
    Exchange {
        exchange: Exchange,
    },
    /// Merges what is new in the branch the worktree was made from.
    MergeBase,
}

/// A file or folder, and the mark it had when the client last heard of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    #[serde(with = "any_path")]
    pub path: PathBuf,
    pub mark: Option<u64>,
}

/// About the files of a workspace. Paths begin at its root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum FileAsk {
    /// What has changed about these since they were seen. Answers come in the same order.
    Look { folders: Vec<Seen>, files: Vec<Seen> },
    /// All files, to choose one by its name.
    Names,
    /// A new search in the same workspace ends the one before.
    Search { search: Search },
    Save {
        #[serde(with = "any_path")]
        path: PathBuf,
        text: String,
        form: Form,
        /// Only if the file still has this content. None replaces whatever is there.
        over: Option<u64>,
        /// Also when it was deleted meanwhile.
        may_create: bool,
    },
    Create {
        #[serde(with = "any_path")]
        path: PathBuf,
        is_folder: bool,
    },
    Copy {
        #[serde(with = "any_path")]
        path: PathBuf,
    },
    /// Copies a file or folder from anywhere into a folder of the workspace.
    Bring {
        #[serde(with = "any_path")]
        from: PathBuf,
        #[serde(with = "any_path")]
        into: PathBuf,
    },
    /// Ends what `Bring` copies into this workspace now.
    StopBringing,
    Move {
        #[serde(with = "any_path")]
        from: PathBuf,
        #[serde(with = "any_path")]
        to: PathBuf,
    },
    Trash {
        #[serde(with = "any_path")]
        path: PathBuf,
    },
    /// For files that cannot be put in the trash. Cannot be undone.
    Delete {
        #[serde(with = "any_path")]
        path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderState {
    Same,
    Entries { mark: u64, entries: Vec<Entry> },
    Missing,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    Same,
    Text { mark: u64, document: Box<Document> },
    Binary { mark: u64 },
    TooLarge { mark: u64 },
    Missing,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileAnswer {
    Done,
    Look {
        folders: Vec<FolderState>,
        files: Vec<FileState>,
    },
    Names {
        names: Vec<FileName>,
        is_cut: bool,
    },
    Found(Found),
    Saved {
        stamp: u64,
        mark: u64,
    },
    /// Nothing was written: somebody else has changed the file.
    ChangedMeanwhile,
    /// Nothing was written: the file was deleted.
    GoneMeanwhile,
    Copied(FileName),
    Brought {
        name: FileName,
        /// Links, and what is neither a file nor a folder.
        left_out: usize,
    },
    /// Nothing was deleted.
    NoTrash {
        why: String,
    },
}

/// Everything about a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunDetails {
    pub run: Run,
    pub tasks: Vec<Task>,
    pub workers: Vec<Worker>,
    pub decisions: Vec<Decision>,
    pub mail: Vec<Mail>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Request {
    Ping,
    State,
    /// Which workspace a folder belongs to.
    Resolve {
        #[serde(with = "any_path")]
        dir: PathBuf,
    },
    AddProject {
        #[serde(with = "any_path")]
        path: PathBuf,
        #[serde(default)]
        as_folder: bool,
        /// The group it goes into, also when the project is there already. A daemon before 0.1.1 does not know this.
        #[serde(default)]
        group: Option<String>,
    },
    /// Refused while there is unsaved text in it that the user has not given up.
    ForgetProject {
        project: ProjectId,
        #[serde(default)]
        confirmed: Vec<Blocker>,
    },
    RefreshProject {
        project: ProjectId,
    },
    /// Puts a project under a name, or takes it out of its group.
    GroupProject {
        project: ProjectId,
        group: Option<String>,
    },
    /// Gives a group another name, or takes all projects out of it.
    RenameGroup {
        from: String,
        to: Option<String>,
    },
    /// When the computer is kept from falling asleep.
    StayAwake {
        mode: AwakeMode,
    },
    CreateWorktree {
        project: ProjectId,
        name: String,
        base: Option<String>,
        #[serde(default)]
        exact: bool,
    },
    PlanRemoval {
        workspace: WorkspaceId,
        mode: RemovalMode,
    },
    RemoveWorktree {
        workspace: WorkspaceId,
        /// Where the user has seen it. Refused when it is somewhere else by now: they may mean what is there instead.
        #[serde(with = "any_path")]
        path: PathBuf,
        mode: RemovalMode,
        #[serde(default)]
        confirmed: Vec<Blocker>,
    },
    RestoreArchive {
        archive: ArchiveId,
    },
    DiscardArchive {
        archive: ArchiveId,
    },
    /// Shows changes and history. Changes nothing.
    Look {
        workspace: WorkspaceId,
        look: Look,
    },
    /// Works with the changes. Answered when it is done.
    Edit {
        workspace: WorkspaceId,
        edit: Edit,
    },
    /// Looks now which worktrees of a project would conflict.
    FindConflicts {
        project: ProjectId,
    },
    /// The branch that the worktrees of a project are merged into, by its full name.
    DefaultBranch {
        project: ProjectId,
    },
    /// In which order its worktrees are merged with the least to solve.
    OrderMerges {
        project: ProjectId,
    },
    /// What is done about conflicts without being asked.
    WatchConflicts {
        mode: RadarMode,
    },
    /// Sets how the worktrees of a project are checked. Only for the user.
    SetCheck(CheckPlan),
    UnsetCheck {
        project: ProjectId,
    },
    /// The command that tests a project, as far as its files tell. Nothing is run or set.
    SuggestCheck {
        project: ProjectId,
    },
    /// Checks a worktree when it is its turn. `swaps` tries the new tests with the old code, too, or does not, whatever is
    /// set for the project.
    RunCheck {
        workspace: WorkspaceId,
        swaps: Option<bool>,
    },
    /// What the last check has shown, compared with the files as they are now.
    ShowCheck {
        workspace: WorkspaceId,
    },
    /// Lets another agent go on in the terminal of this one, which ends. Only for the user.
    HandOver {
        agent: AgentId,
        to: Successor,
        #[serde(default)]
        accepted: Accepted,
    },
    /// Whether agents go on by themselves when a usage limit is over. Only for the user.
    TurnComebacks {
        is_on: bool,
    },
    /// What the work of agents has cost, and how it went. None for all projects.
    ShowLedger {
        project: Option<ProjectId>,
    },
    /// Whether files are kept at the turns of agents. Off deletes what there is. Only for the user.
    KeepTurns {
        is_on: bool,
    },
    ShowTurns {
        workspace: WorkspaceId,
    },
    /// Which files would be different after going back.
    PreviewRewind {
        workspace: WorkspaceId,
        to: u32,
    },
    /// Makes the files as they were in a checkpoint. Only for the user, and while no agent works there. It has to be sure
    /// when nobody can tell whether one does.
    Rewind {
        workspace: WorkspaceId,
        to: u32,
        is_sure: bool,
    },
    /// Makes one on GitHub for the branch. Answered with its address.
    CreatePullRequest {
        workspace: WorkspaceId,
        /// Branch it goes into, as the remote calls it.
        base: String,
        title: String,
        body: String,
        #[serde(default)]
        draft: bool,
        /// Pushes the branch before, once nothing else is in the way. Without it, one that was not pushed is refused.
        #[serde(default)]
        push: bool,
        /// Refused when the branch is another one by now, or has another commit. A push needs it.
        #[serde(default)]
        agreed: Option<Agreed>,
    },
    Files {
        workspace: WorkspaceId,
        #[serde(flatten)]
        ask: FileAsk,
    },
    /// Reads or operates windows of other applications.
    Computer {
        /// Whose element indexes these are. Follows from the caller when nobody says it.
        scope: Option<String>,
        ask: computer::Ask,
    },
    CreateSession(NewSession),
    /// Runs an ended session again in its last folder, below its old output.
    RestartSession {
        session: SessionId,
        size: Option<GridSize>,
    },
    RenameSession {
        session: SessionId,
        name: Option<String>,
    },
    WriteSession {
        session: SessionId,
        text: String,
        /// Press Enter afterwards.
        #[serde(default)]
        submit: bool,
    },
    ReadSession {
        session: SessionId,
    },
    StopSession {
        session: SessionId,
    },
    /// Ends a session, waits for that, and drops its record.
    CloseSession {
        session: SessionId,
        /// Also when something runs in it. Refused otherwise.
        force: bool,
    },
    /// Drops the record and screen of an ended session.
    ForgetSession {
        session: SessionId,
    },
    ResizeSession {
        session: SessionId,
        size: GridSize,
    },
    /// Starts an agent in a new terminal.
    StartAgent(NewAgent),
    /// Starts an agent with notes from a review, waiting until the harness appears before the notes count as given.
    StartAgentWithNotes(NewAgent),
    /// Starts an agent for notes and returns its terminal before the notes are delivered.
    StartAgentForNotes(NewAgent),
    /// Delivers notes to a new agent's verified terminal.
    DeliverStartNotes {
        session: SessionId,
        kind: AgentKind,
        text: String,
    },
    /// Takes back notes that wait for a new agent to report before they are typed.
    CancelStartNotes {
        session: SessionId,
    },
    /// Types a prompt into the terminal of an agent and submits it.
    PromptAgent {
        agent: AgentId,
        text: String,
        /// Also when the agent has not told what it is doing.
        #[serde(default)]
        unsure: bool,
        /// It has remarks of the user about what the agent has changed.
        #[serde(default)]
        is_review: bool,
    },
    /// Types a review note only into an agent on an empty line in its worktree, and refuses older daemons that do not know it.
    ReviewAgent {
        agent: AgentId,
        text: String,
        /// Also when the agent has not told what it is doing.
        #[serde(default)]
        unsure: bool,
        /// The worktree the note belongs to; the agent must still be there when the note is typed.
        #[serde(default)]
        workspace: Option<WorkspaceId>,
    },
    /// The user has looked at what the agent finished.
    SeeAgent {
        agent: AgentId,
    },
    /// Looks for agents now instead of within the next seconds.
    FindAgents,
    /// Which agents are installed.
    InstalledAgents,
    /// Which agents are installed when the login shell starts in this workspace's start folder.
    InstalledAgentsIn {
        workspace: WorkspaceId,
    },
    /// Whether our entries are in the settings of the agents.
    Hooks,
    /// Adds them to one of these, or takes them out. Only for the user.
    SetHooks {
        kind: AgentKind,
        installed: bool,
    },
    /// The user has heard that installed agents get them by themselves, and says whether they want that. When not, it is
    /// turned off, and what is there is taken out. Only for the user.
    AnswerHooks {
        wanted: bool,
    },
    /// An event from a hook, sent by the program the hook runs.
    ReportEvent {
        kind: AgentKind,
        /// Process of the agent.
        pid: u32,
        event: Value,
    },
    /// What Claude Code gives its status line.
    ReportStatusLine {
        status: Value,
    },
    /// Asks the agent programs how much of the plan is used.
    /// Asks the agents for their limits. Refused for a while after somebody did.
    RefreshLimits,
    /// Starts to coordinate a run in the terminal of the caller, if it has one.
    CreateRun {
        objective: String,
    },
    /// Makes the terminal of the caller the coordinator.
    UseRun {
        run: RunId,
    },
    CloseRun {
        run: RunId,
    },
    ForgetRun {
        run: RunId,
    },
    /// Closed ones, too.
    ListRuns,
    /// None means the run of the caller, here and below.
    ShowRun {
        run: Option<RunId>,
    },
    AddTask {
        run: Option<RunId>,
        task: NewTask,
    },
    /// The coordinator did it itself, or gives it up.
    SettleTask {
        task: TaskId,
        succeeded: bool,
        result: Option<String>,
    },
    ReopenTask {
        task: TaskId,
    },
    StartWorker(NewWorker),
    /// Ends its terminal. The task is free again.
    StopWorker {
        worker: WorkerId,
    },
    /// Takes the task away and leaves the agent alone.
    AbandonWorker {
        worker: WorkerId,
    },
    /// The worker in the terminal of the caller is finished.
    ReportWork {
        /// Who it says it is. One terminal can have had several tasks.
        #[serde(default)]
        worker: Option<WorkerId>,
        succeeded: bool,
        report: String,
    },
    /// The worker in the terminal of the caller says where it is.
    NoteWork {
        note: String,
    },
    SendMail {
        run: Option<RunId>,
        to: Recipient,
        body: String,
    },
    /// The next unread mail of the terminal of the caller. It stays unread until `ReadMail`, so that a client that dies
    /// loses none.
    NextMail,
    ReadMail {
        mail: Vec<MailId>,
    },
    /// The worker in the terminal of the caller asks its coordinator.
    Ask {
        question: String,
    },
    Answer {
        mail: MailId,
        text: String,
    },
    /// The letter that answers a question of the worker in the terminal of the caller, or nothing yet.
    AnswerTo {
        mail: MailId,
    },
    /// Asks the user. The task waits until they have decided.
    AskUser {
        task: TaskId,
        question: String,
        #[serde(default)]
        options: Vec<String>,
    },
    Decide {
        decision: DecisionId,
        answer: String,
    },
    /// The user has looked at something new.
    SeeNews {
        seen: LookedAt,
    },
    /// How the window looked the last time.
    Ui,
    SaveUi {
        ui: Box<Ui>,
    },
    /// Writes what differs between the two into the settings, and makes the file when there is none.
    ChangeSettings {
        from: Box<Settings>,
        to: Box<Settings>,
    },
    /// Puts the settings, encrypted, into a git repository of the user. With another repository than before that one counts
    /// from now on.
    BackUpSettings(BackUp),
    /// Changes are not backed up by themselves any more. What is in the repository stays.
    StopBackups {
        /// Also which repository it was.
        #[serde(default)]
        forgets: bool,
    },
    /// What can be restored from a repository, or from the one that is set up.
    ListBackups {
        repository: Option<String>,
        password: Secret,
    },
    /// Takes all settings of a backup. Those from before are kept.
    RestoreSettings {
        repository: Option<String>,
        password: Secret,
        backup: String,
    },
    /// Takes the settings from before the last time that others were restored.
    UndoRestore,
    AskReaders {
        repository: String,
    },
    /// Where the projects come from, to choose one of these repositories.
    ListOrigins,
    /// Watches these paths of the workspace until the connection ends. Answers `Watching`, then sends `Watched` events.
    Watch {
        workspace: WorkspaceId,
        #[serde(with = "any_path::list")]
        folders: Vec<PathBuf>,
        #[serde(with = "any_path::list")]
        files: Vec<PathBuf>,
    },
    /// Turns this connection into the stream of one terminal.
    Attach {
        session: SessionId,
        size: Option<GridSize>,
    },
    /// Turns this connection into a stream of `State` replies, one after every change.
    Subscribe,
    /// Ends the daemon. Refused while terminals run, unless forced.
    Shutdown {
        #[serde(default)]
        force: bool,
    },
}

/// Everything a client shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The daemon change count at the start of this state, so answers can wait for a newer state.
    #[serde(default)]
    pub revision: u64,
    pub projects: Vec<Project>,
    pub workspaces: Vec<Workspace>,
    pub archives: Vec<Archive>,
    pub sessions: Vec<Session>,
    #[serde(default)]
    pub agents: Vec<Agent>,
    #[serde(default)]
    pub limits: Vec<Limits>,
    #[serde(default)]
    pub untold_limits: Vec<Untold>,
    /// Until when nobody may ask the agents for them again.
    #[serde(default)]
    pub limits_held_until: Option<Millis>,
    #[serde(default)]
    pub teams: Overview,
    #[serde(default)]
    pub awake: Awake,
    /// Whether installed agents get our hooks without anybody asking for it.
    #[serde(default)]
    pub adds_hooks: bool,
    /// Whether they have heard about it.
    #[serde(default)]
    pub hook_word: HookWord,
    /// Worktrees that would conflict, by project.
    #[serde(default)]
    pub conflicts: Vec<Findings>,
    #[serde(default)]
    pub radar: RadarMode,
    #[serde(default)]
    pub checks: Vec<Card>,
    #[serde(default)]
    pub plans: Vec<CheckPlan>,
    /// Agents that a usage limit has stopped and that go on by themselves.
    #[serde(default)]
    pub comebacks: Vec<Comeback>,
    #[serde(default)]
    pub has_comebacks: bool,
    /// Agents that a usage limit has stopped, while the user has not said whether such agents go on by themselves.
    #[serde(default)]
    pub unasked_comebacks: Vec<Comeback>,
    /// Of the worktrees that are there.
    #[serde(default)]
    pub costs: Vec<WorktreeCost>,
    #[serde(default)]
    pub task_costs: Vec<TaskCost>,
    #[serde(default)]
    pub settings: SettingsView,
    #[serde(default)]
    pub backup: BackupView,
    #[serde(default)]
    pub news: News,
}

/// What the user has not looked at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct News {
    /// What needs the user first.
    pub events: Vec<Event>,
    /// Worktrees whose pull request can still change. Only the window asks for it.
    pub open_pulls: Vec<WorkspaceId>,
}

/// What the user has chosen, as it counts now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsView {
    pub settings: Settings,
    /// What is wrong in the file.
    pub problems: Vec<String>,
    /// Otherwise the last settings that could be read count, and nothing is written.
    pub is_readable: bool,
    pub file: String,
    /// Grows with every change while the daemon runs.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reply", content = "value", rename_all = "snake_case")]
pub enum Reply {
    Done,
    Pong {
        version: String,
        pid: u32,
    },
    State(Box<State>),
    /// None when the folder belongs to no registered workspace.
    Owner(Option<Workspace>),
    Project(Box<Project>),
    Workspace(Workspace),
    Session(Session),
    Installed(Vec<AgentKind>),
    Settings(Box<SettingsView>),
    Backup(Box<BackupView>),
    Shelf(Box<Shelf>),
    Readers(Readers),
    Origins(Vec<Origin>),
    Hooks(Vec<AgentHooks>),
    Ledger(Report),
    Plan {
        facts: Box<RemovalFacts>,
        blockers: Vec<Blocker>,
    },
    /// Set when the workspace was archived.
    Restored {
        workspace: Box<Workspace>,
        /// Folder with the files git could not store, if somebody has deleted it.
        #[serde(default, with = "any_path::option")]
        missing: Option<PathBuf>,
    },
    Removed {
        archive: Option<ArchiveId>,
        /// Where what could not be deleted is.
        #[serde(default, with = "any_path::option")]
        leftover: Option<PathBuf>,
        /// Ignored folders that were deleted although the archive does not have them: they can be rebuilt.
        #[serde(default)]
        dropped: Vec<String>,
        /// Merged branch that was deleted with the worktree.
        #[serde(default)]
        branch: Option<String>,
        /// New branch that holds the commits of a worktree without a branch.
        #[serde(default)]
        preserved: Option<String>,
    },
    Files(FileAnswer),
    WorkingTree(Box<WorkingTree>),
    Versions(Box<Versions>),
    ChangeSet(Box<ChangeSet>),
    Log(Vec<Commit>),
    Digest(Digest),
    Branches(Vec<Branch>),
    PullRequest(PullAnswer),
    /// Like `PullRequest`, with the daemon change count after noting its answer.
    PullRequestAt {
        answer: PullAnswer,
        revision: u64,
    },
    PullDraft(PullDraft),
    Classes(ClassAnswer),
    Conflicts(Findings),
    DefaultBranch(String),
    MergeOrder(MergeOrder),
    Check(Box<Card>),
    /// None when nothing tells it, or more than one thing does.
    Suggestion(Option<String>),
    Turns(History),
    /// `undo` is the checkpoint with what was there before. None when nothing was done.
    Rewound {
        undo: Option<u32>,
        /// All that are different.
        files: Vec<FileName>,
        /// Those of them that are deleted, because they were not there then. None from a daemon that does not tell.
        #[serde(default)]
        gone: Option<Vec<FileName>>,
        /// Too large to be kept, so they stay as they are.
        #[serde(default)]
        staying: Vec<FileName>,
    },
    Computer(Result<computer::Answer, computer::Refusal>),
    Text(String),
    Run(Run),
    Runs(Vec<Run>),
    RunDetails(Box<RunDetails>),
    Task(Task),
    Worker(Worker),
    Mail(Vec<Mail>),
    Reported {
        worker: Worker,
        /// The task had moved on, so the coordinator got only a message.
        late: bool,
    },
    Decision(Decision),
    Ui(Box<Ui>),
    /// The snapshot follows as a binary frame, then output.
    Attached {
        size: GridSize,
    },
    /// Watches are set up. Changed paths follow as `StreamEvent::Watched`.
    Watching {
        /// Paths of the request that the watcher left out, for the client to poll.
        #[serde(default, with = "any_path::list")]
        dropped_folders: Vec<PathBuf>,
        #[serde(default, with = "any_path::list")]
        dropped_files: Vec<PathBuf>,
    },
}

impl Reply {
    pub(crate) fn rewound(undo: Option<u32>, changes: Changes) -> Self {
        let gone = changes.files.iter().filter(|file| file.is_gone).map(|file| file.path.clone()).collect();
        let files = changes.files.into_iter().map(|file| file.path).collect();
        Self::Rewound { undo, files, gone: Some(gone), staying: changes.staying }
    }
}

/// Parts of a terminal stream that are not output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StreamEvent {
    /// Paths that changed, relative to the root of the watched workspace.
    Watched {
        #[serde(with = "any_path::list")]
        paths: Vec<PathBuf>,
    },
    Resized {
        size: GridSize,
    },
    Exited {
        code: Option<i32>,
    },
    /// The client was too slow. Attach again to catch up.
    Lagged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Invalid,
    NotFound,
    /// Would lose something. `blockers` says what to confirm.
    Blocked,
    /// Not possible in the current state.
    Conflict,
    /// git, the disk or a program failed.
    Unavailable,
    /// The request took too long on this computer.
    #[serde(rename = "timeout")]
    Timeout,
    /// Too few descriptors remain for this watch.
    #[serde(rename = "busy")]
    Busy,
    /// This workspace is still being registered for watching.
    #[serde(rename = "pending")]
    Pending,
    /// The request names more than the limit allows.
    #[serde(rename = "too_many")]
    TooMany,
    /// The key that is kept here is not enough.
    NeedsPassword,
    /// This file system does not report changes.
    Remote,
    /// A kind from a newer daemon.
    #[serde(other)]
    Unknown,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
    #[serde(default)]
    pub blockers: Vec<Blocker>,
    /// A terminal that started even though the request failed afterwards, such as notes that could not be delivered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Box<Session>>,
    /// The daemon ended and forgot the terminal that the failed request had started.
    #[serde(default, skip_serializing_if = "is_false")]
    pub terminal_ended: bool,
    /// The user took the notes back before they were typed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cancelled: bool,
    /// The refusal may clear up while an agent finishes starting.
    #[serde(skip)]
    pub retryable: bool,
    /// The agent is alive but has not reported its activity yet, so waiting can last until it does.
    #[serde(skip)]
    pub waiting_for_activity: bool,
}

impl Failure {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            blockers: Vec::new(),
            session: None,
            terminal_ended: false,
            cancelled: false,
            retryable: false,
            waiting_for_activity: false,
        }
    }

    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    pub fn terminal_ended(mut self) -> Self {
        self.terminal_ended = true;
        self
    }

    pub fn cancelled(mut self) -> Self {
        self.cancelled = true;
        self
    }

    pub fn waiting_for_activity(mut self) -> Self {
        self.waiting_for_activity = true;
        self
    }
}
