//! Agents that work together: a coordinator splits an objective into tasks, workers do them and report back.
//! Behavior: Orca src/main/runtime/orchestration.

mod board;
mod brief;
mod mail;
mod overview;

use serde::{Deserialize, Serialize};

pub use board::{Board, BoardError, Charge, Hired, Key, NewTask, Now, Reported};
pub use brief::{MAX_SPEC, brief, pointer};
pub use mail::Letter;
pub use overview::{Overview, Unread};

use crate::agent::AgentKind;
use crate::id::{DecisionId, MailId, RunId, SessionId, TaskId, WorkerId, WorkspaceId};
use crate::project::Millis;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub objective: String,
    /// Terminal of the agent that coordinates it. A terminal coordinates one open run at a time.
    pub coordinator: Option<SessionId>,
    pub workspace: Option<WorkspaceId>,
    pub created_at: Millis,
    pub closed_at: Option<Millis>,
}

impl Run {
    pub fn is_open(&self) -> bool {
        self.closed_at.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Waits for other tasks.
    Pending,
    Ready,
    /// A worker has it.
    Running,
    /// Waits for a decision of the user.
    Blocked,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub run: RunId,
    pub parent: Option<TaskId>,
    pub title: String,
    pub spec: String,
    /// Tasks that must be completed first.
    #[serde(default)]
    pub after: Vec<TaskId>,
    pub state: TaskState,
    pub result: Option<String>,
    /// Workers in a row that vanished without a report.
    #[serde(default)]
    pub losses: u32,
    pub created_at: Millis,
    pub updated_at: Millis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerState {
    Starting,
    /// It was started, and nothing has shown yet that it took the task.
    Unconfirmed,
    Working,
    Stopping,
    /// The daemon ended while it worked. Its conversation can go on when its terminal is started again.
    CutOff,
    Succeeded,
    Failed,
    Stopped,
    /// Gone without a report, or given up by the coordinator.
    Abandoned,
}

impl WorkerState {
    /// The task still belongs to this worker.
    pub fn is_active(self) -> bool {
        use WorkerState::*;
        matches!(self, Starting | Unconfirmed | Working | Stopping | CutOff)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worker {
    pub id: WorkerId,
    pub run: RunId,
    pub task: TaskId,
    pub kind: AgentKind,
    /// Its terminal. While the worker is starting there may be none by this name yet.
    pub session: SessionId,
    pub workspace: Option<WorkspaceId>,
    /// False for an agent that ran before it got the task. It is never ended together with the task.
    pub own_terminal: bool,
    /// The worker that started it. None when the coordinator of the run did.
    #[serde(default)]
    pub parent: Option<WorkerId>,
    /// 1 for a worker of a coordinator that is no worker itself.
    pub depth: u32,
    pub state: WorkerState,
    /// What it says it is doing.
    pub note: Option<String>,
    /// Its report, or why there is none.
    pub outcome: Option<String>,
    /// The agent was gone all of a sudden. A late report still counts.
    #[serde(default)]
    pub unheard: bool,
    /// Whether it reported success, once it has reported anything.
    #[serde(default)]
    pub reported: Option<bool>,
    /// The coordinator knows that it stopped working without a report.
    #[serde(default)]
    pub stalled: bool,
    /// Counts the workers its task has had.
    #[serde(default)]
    pub attempt: u32,
    pub started_at: Millis,
    /// When its terminal was there. Making a worktree for it can take minutes.
    #[serde(default)]
    pub opened_at: Option<Millis>,
    pub ended_at: Option<Millis>,
}

/// Whose mail it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Address {
    /// The coordinator of a run, whoever that is at the moment.
    Run(RunId),
    Worker(WorkerId),
    /// An agent in this terminal that has nothing to do with the run.
    Agent(SessionId),
    /// The person at the computer.
    User,
    /// killerwhale itself.
    System,
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Run(id) => id.fmt(f),
            Self::Worker(id) => id.fmt(f),
            Self::Agent(id) => write!(f, "agent in {id}"),
            Self::User => f.write_str("user"),
            Self::System => f.write_str("killerwhale"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailKind {
    Note,
    Question,
    Answer,
    /// A worker is finished.
    Report,
    /// Something went wrong with a worker.
    Alert,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mail {
    pub id: MailId,
    /// Order in which mail was sent.
    pub number: u64,
    pub run: RunId,
    pub from: Address,
    pub to: Address,
    pub kind: MailKind,
    pub body: String,
    pub reply_to: Option<MailId>,
    /// Of a question. The first answer stays.
    #[serde(default)]
    pub answer: Option<String>,
    pub sent_at: Millis,
    pub read_at: Option<Millis>,
}

/// A question only the user can answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub id: DecisionId,
    pub run: RunId,
    pub task: TaskId,
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    pub answer: Option<String>,
    pub asked_at: Millis,
    pub answered_at: Option<Millis>,
}
