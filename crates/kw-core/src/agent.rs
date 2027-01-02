//! Coding agents: which ones exist, what they say about themselves, and what they are doing.

mod catalog;
mod crew;
mod hook;
mod status;
mod title;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use catalog::{AgentKind, LaunchOptions, is_script, recognize, runs_once};
pub use crew::{Crew, CrewEvent, Listed, Parent, Program, Subagent};
pub(crate) use crew::{PROGRAM, UNNAMED};
pub use hook::{AgentHooks, HookReport, HookState, HookWord, Origin, read_hook, shorten};
pub use status::{Activity, Call, LONG_SILENCE, Need, Outcome, Signal, Source, Status, ToolChange};
pub use title::{
    folder_matches, looks_like_shell_title, plain_title, read_title, read_title_in_folders, summary, summary_with,
    title_has_brand, title_has_distinct_mark, title_has_own_mark, title_marks_agent, title_shows_questions,
    title_shows_rest,
};

use crate::id::{AgentId, SessionId, WorkspaceId};
use crate::path::any_path;
use crate::project::Millis;

/// One run of a coding agent, in one of our terminals or started elsewhere.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub id: AgentId,
    pub kind: AgentKind,
    /// None when it runs outside our terminals.
    pub session: Option<SessionId>,
    /// Owner of `cwd`. None when that folder belongs to no registered workspace.
    pub workspace: Option<WorkspaceId>,
    /// Folder it was started in, which may be any folder below the workspace. It decides the workspace for as long as the
    /// agent runs: an agent looks around in other folders without moving there.
    #[serde(with = "any_path")]
    pub cwd: PathBuf,
    /// The agent's own id of the conversation, for resuming it.
    pub conversation: Option<String>,
    pub pid: Option<u32>,
    /// When that process began, in a unit of the system. The number alone may belong to another agent by now.
    #[serde(default)]
    pub pid_since: Option<u64>,
    /// Beginning of the latest prompt. Never stored.
    #[serde(default)]
    pub task: Option<String>,
    pub status: Status,
    pub started_at: Millis,
    /// When its process began, in milliseconds since the Unix epoch; the discovery time when the system does not tell.
    /// After `exec` the system tells when the shell began. Then it is the discovery time, or that of the last look at the
    /// shell when the title of the agent was there already.
    #[serde(default)]
    pub began_at: Millis,
    /// Whether the terminal title was last written while this agent was in front. Never stored.
    #[serde(default)]
    pub title_owner: bool,
    /// Whether this agent is in the foreground of its terminal now. Never stored.
    #[serde(default)]
    pub in_front: bool,
    /// The title timestamp last applied to this agent. Never stored.
    #[serde(default)]
    pub title_applied_at: Millis,
    /// Folder names from its folder up to the workspace root, for reading state-like title segments. Never stored.
    #[serde(skip)]
    pub folders: Vec<String>,
    /// The last title was unmarked but matched a previously marked title's text. Never stored.
    #[serde(default)]
    pub title_seen: bool,
    /// Set when the program is gone. The record stays while its terminal does, so it can be resumed.
    pub ended_at: Option<Millis>,
    /// It was running when the daemon went away. Its terminal continues the conversation when it is started again.
    #[serde(default)]
    pub cut_off: bool,
    /// Since when its turn is over because a usage limit was reached. Later turns do not clear it.
    #[serde(default)]
    pub limited: Option<Millis>,
    /// Who works for it. Never stored.
    #[serde(default)]
    pub crew: Crew,
}

impl Agent {
    pub fn is_alive(&self) -> bool {
        self.ended_at.is_none()
    }

    pub fn is_asking(&self) -> bool {
        matches!(self.status.activity, Activity::NeedsYou(_))
    }

    /// Waiting for the user, or finished with something they have not looked at.
    pub fn wants_attention(&self) -> bool {
        self.is_alive() && (matches!(self.status.activity, Activity::NeedsYou(_)) || self.status.is_unseen())
    }
}

/// The agent to go on with in a terminal that the end of the daemon has cut off. When there were several, for example one
/// that waited in the background, it is the one the user has started last. What an agent has started is part of it.
pub fn cut_off_in<'a>(agents: impl IntoIterator<Item = &'a Agent>, session: &SessionId) -> Option<&'a Agent> {
    let own = agents.into_iter().filter(|agent| agent.cut_off && agent.session.as_ref() == Some(session));
    own.max_by_key(|agent| (agent.ended_at, agent.started_at))
}
