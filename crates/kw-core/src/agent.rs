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

/// Could the agent be asking something without us knowing?
///
/// A prompt would then be taken for its answer, so the daemon refuses one of these unless somebody says it is sure.
pub fn may_be_asking(agent: &Agent) -> bool {
    match agent.status.source {
        Source::Hook => agent.status.activity == Activity::Unknown,
        // Anything that is printed in the terminal can contain such a report.
        Source::Program | Source::Process => true,
        // Hooks are silent during a long tool call. A question would have ended the spinner, and they would have told.
        Source::Title
            if agent.status.hooked
                && matches!(agent.status.activity, Activity::Working | Activity::Background)
                && title_shows_rest(agent.kind) =>
        {
            false
        }
        Source::Title => !title_shows_questions(agent.kind),
    }
}

/// Has a new agent shown that it is past what it asks at its first start, such as whether it may trust the folder?
///
/// A title alone does not say that, because most write one beside such a question, too. Codex does not: it writes its title
/// only when those are over, and its hooks say nothing before the first turn. Source: `tui/src/lib.rs` and
/// `core/src/session/turn.rs` of Codex.
pub fn has_settled(agent: &Agent) -> bool {
    let rests = matches!(agent.status.activity, Activity::Idle | Activity::Done(_));
    agent.status.hooked || agent.kind == AgentKind::Codex && agent.status.source == Source::Title && rests
}

/// The agent to go on with in a terminal that the end of the daemon has cut off. When there were several, for example one
/// that waited in the background, it is the one the user has started last. What an agent has started is part of it.
pub fn cut_off_in<'a>(agents: impl IntoIterator<Item = &'a Agent>, session: &SessionId) -> Option<&'a Agent> {
    let own = agents.into_iter().filter(|agent| agent.cut_off && agent.session.as_ref() == Some(session));
    own.max_by_key(|agent| (agent.ended_at, agent.started_at))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::id::AgentId;

    #[rstest]
    #[case::told_by_a_hook(Source::Hook, Activity::Idle, true, AgentKind::Claude, true)]
    #[case::title_after_a_hook(Source::Title, Activity::Idle, true, AgentKind::Gemini, true)]
    #[case::codex_that_rests(Source::Title, Activity::Idle, false, AgentKind::Codex, true)]
    #[case::codex_that_starts(Source::Title, Activity::Working, false, AgentKind::Codex, false)]
    #[case::codex_that_is_only_there(Source::Process, Activity::Unknown, false, AgentKind::Codex, false)]
    #[case::title_of_gemini(Source::Title, Activity::Idle, false, AgentKind::Gemini, false)]
    #[case::title_of_claude(Source::Title, Activity::Idle, false, AgentKind::Claude, false)]
    #[case::what_any_output_can_say(Source::Program, Activity::Idle, false, AgentKind::Codex, false)]
    fn given_new_agent_when_asking_whether_its_start_is_over_then_only_what_cannot_stand_beside_a_question_counts(
        #[case] source: Source,
        #[case] activity: Activity,
        #[case] hooked: bool,
        #[case] kind: AgentKind,
        #[case] expected: bool,
    ) {
        // Given
        let agent = agent(source, activity, hooked, kind);

        // When
        let is_over = has_settled(&agent);

        // Then
        assert_eq!(is_over, expected);
    }

    fn agent(source: Source, activity: Activity, hooked: bool, kind: AgentKind) -> Agent {
        let mut status = Status::found(0);
        (status.activity, status.source, status.hooked) = (activity, source, hooked);
        Agent {
            id: AgentId::new("ag_1"),
            kind,
            session: None,
            workspace: None,
            cwd: "/w/app".into(),
            conversation: None,
            pid: None,
            pid_since: None,
            task: None,
            status,
            started_at: 0,
            began_at: 0,
            title_owner: false,
            in_front: false,
            title_applied_at: 0,
            folders: Vec::new(),
            title_seen: false,
            ended_at: None,
            cut_off: false,
            limited: None,
            crew: Crew::default(),
        }
    }

    #[rstest]
    #[case::hook_unknown(Source::Hook, Activity::Unknown, false, AgentKind::Claude, true)]
    #[case::hook_silent_work(Source::Hook, Activity::Working, false, AgentKind::Claude, false)]
    #[case::program(Source::Program, Activity::Working, false, AgentKind::Claude, true)]
    #[case::process(Source::Process, Activity::Working, false, AgentKind::Claude, true)]
    #[case::title_hooked_work(Source::Title, Activity::Working, true, AgentKind::Claude, false)]
    #[case::title_hooked_work_without_rest(Source::Title, Activity::Working, true, AgentKind::Grok, true)]
    #[case::title_unknown(Source::Title, Activity::Unknown, true, AgentKind::Claude, true)]
    #[case::title_codex_unknown(Source::Title, Activity::Unknown, true, AgentKind::Codex, false)]
    fn given_agent_when_asking_whether_it_may_be_asking_then_the_source_and_work_decide(
        #[case] source: Source,
        #[case] activity: Activity,
        #[case] hooked: bool,
        #[case] kind: AgentKind,
        #[case] expected: bool,
    ) {
        // Given
        let agent = agent(source, activity, hooked, kind);

        // When
        let asking = may_be_asking(&agent);

        // Then
        assert_eq!(asking, expected);
    }
}
