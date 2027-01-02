//! Reads what an agent reports through its hooks.
//! Event meaning from Orca `src/shared/agent-hook-listener/providers/`.

use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{AgentKind, Call, Crew, CrewEvent, Listed, Need, Outcome, Parent, Signal, ToolChange};

const TASK_CHARS: usize = 200;

/// Whether our entries are in the settings of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookState {
    Installed,
    /// From another version, or for a `kw` that is somewhere else now.
    Outdated,
    Missing,
}

/// Whether the user has heard that installed agents get our hooks by themselves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookWord {
    /// They are new here. No agent gets any before they have heard it.
    Waits,
    /// An earlier version has added them without a word.
    Owed,
    /// Also what a daemon means that does not know the question.
    #[default]
    Told,
}

/// What an agent has in its settings, for the user to decide about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentHooks {
    pub kind: AgentKind,
    /// The file our entries are in, or would be.
    pub file: String,
    /// The error says for the user why it cannot be told or changed.
    pub state: Result<HookState, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookReport {
    pub conversation: Option<String>,
    /// The conversation of the agent when this is about one of its subagents, as far as that is told.
    pub began_in: Option<String>,
    pub cwd: Option<PathBuf>,
    /// Beginning of a new prompt.
    pub task: Option<String>,
    /// None when the event says nothing about what the agent is doing.
    pub signal: Option<Signal>,
    /// What it says about subagents.
    pub crew: Option<CrewEvent>,
    /// What the event is about.
    pub call: Call,
    /// The tool that began or ended, when the event is about one.
    pub tool: Option<ToolChange>,
    /// The turn has ended because the provider allows no more for now.
    pub is_limited: bool,
    /// Grok's background wait holds only subagents.
    pub background_subagents_only: bool,
    /// Grok reports that its subagents have ended.
    pub subagents_ended: bool,
    /// Ids of Grok shell tasks that were running when the turn ended.
    pub grok_shell_ids: Vec<String>,
    /// Grok's wait includes subagent tasks.
    pub grok_subagents: bool,
    /// Grok's task_complete message, naming the finished task.
    pub grok_task_message: Option<String>,
    /// Grok listed a running task that cannot be matched to a completion report.
    pub grok_unknown_tasks: bool,
    /// Grok's post tool event says a background shell just started.
    pub grok_started_task: Option<String>,
    /// Ids of Claude background tasks the turn end listed as still running.
    pub background_ids: Vec<String>,
    /// A Claude tool event says a background task started.
    pub starts_background: bool,
    /// Id of the Claude background task that started, when known.
    pub background_started_id: Option<String>,
    /// A Claude own task notification says background work ended.
    pub background_ended: bool,
    /// Ids named by Claude task notifications with a status, in order.
    pub background_ended_ids: Vec<String>,
    /// Id named by a successful Claude TaskStop response, when known.
    pub background_stopped_id: Option<String>,
}

/// How the event reports a tool that begins or ends.
fn tool_change(kind: AgentKind, event: &str) -> Option<ToolChange> {
    match event {
        "pretooluse" | "beforetool" | "toolcall" | "toolexecutionstart" => Some(ToolChange::Started),
        "permissionrequest" if kind == AgentKind::Copilot => Some(ToolChange::StartedIfMissing),
        "posttooluse" | "posttoolusefailure" | "posttoolbatch" | "aftertool" | "toolexecutionend" => {
            Some(ToolChange::Finished)
        }
        _ => None,
    }
}

/// `PreToolUse`, `pre_tool_use` and `preToolUse` are the same event of different agents.
fn plain(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

fn event_name(payload: &Value) -> Option<String> {
    let name = plain(text(payload, &["hook_event_name", "hookEventName", "event", "type"])?);
    // Copilot has names of its own for these.
    Some(match name.as_str() {
        "userpromptsubmitted" => "userpromptsubmit".into(),
        "agentstop" => "stop".into(),
        _ => name,
    })
}

/// What is known about the agent that an event is from.
#[derive(Debug, Clone, Copy, Default)]
pub struct Origin<'a> {
    pub conversation: Option<&'a str>,
    pub crew: Option<&'a Crew>,
}

/// The subagent an event is from, and its kind, for agents that do not call it that. It has a session of its own.
fn subagent<'a>(kind: AgentKind, payload: &'a Value, origin: Origin<'a>) -> Option<(&'a str, Option<&'a str>)> {
    let session = text(payload, &["sessionId", "session_id"]);
    if kind == AgentKind::Grok {
        if let Some(child) = text(payload, &["subagentType"]) {
            return Some((text(payload, &["subagentId"]).or(session)?, Some(child)));
        }
        // Not all of its events have the type. A subagent never has the conversation of the agent.
        let session = session.filter(|_| origin.conversation != session);
        let member = origin.crew?.members().iter().find(|member| Some(member.id.as_str()) == session)?;
        return Some((&member.id, member.kind.as_deref()));
    }
    if kind == AgentKind::Copilot && text(payload, &["agent_id", "agentId"]).is_none() {
        // Without subagents, another session is a new one of the agent itself. The end of a turn is never the first that
        // is heard of one, and not all subagents tell their start.
        let has_crew = origin.crew.is_some_and(|crew| !crew.members().is_empty());
        let event = event_name(payload)?;
        let begins = matches!(event.as_str(), "sessionstart" | "userpromptsubmit");
        let is_other = origin.conversation.is_some() && origin.conversation != session;
        let ends = matches!(event.as_str(), "stop" | "erroroccurred");
        return session.filter(|_| (has_crew || ends) && is_other && !begins).map(|id| (id, None));
    }
    None
}

/// The event as one of an agent that names the subagent.
fn with_subagent<'a>(kind: AgentKind, payload: &'a Value, origin: Origin<'a>) -> Cow<'a, Value> {
    let (Some((id, child)), Value::Object(fields)) = (subagent(kind, payload, origin), payload) else {
        return Cow::Borrowed(payload);
    };
    let mut fields = fields.clone();
    fields.insert("agent_id".into(), id.into());
    if let Some(child) = child {
        fields.insert("agent_type".into(), child.into());
    }
    Cow::Owned(fields.into())
}

fn text<'a>(payload: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| payload.get(name)?.as_str()).filter(|value| !value.is_empty())
}

fn asks_the_user(tool: &str) -> bool {
    matches!(plain(tool).as_str(), "askuserquestion" | "requestuserinput" | "askuser" | "question")
}

/// Everything else means that a task goes on.
/// Source: Orca src/shared/agent-hook-listener/providers/claude/background-tasks/claude-background-task-inventory.ts
const ENDED: &[&str] = &[
    "aborted",
    "canceled",
    "cancelled",
    "complete",
    "completed",
    "crashed",
    "done",
    "error",
    "exited",
    "expired",
    "failed",
    "finished",
    "idle",
    "killed",
    "skipped",
    "succeeded",
    "success",
    "terminated",
    "timedout",
];
/// Connections that Claude Code keeps for the whole session. It does not count them as work either.
const AMBIENT: &[&str] = &["live updates for artifact ", "presence on artifact "];

fn has_ended(task: &Value) -> bool {
    text(task, &["status"]).is_some_and(|status| ENDED.contains(&plain(status).as_str()))
}

fn background_tasks(payload: &Value) -> Option<&Vec<Value>> {
    payload.get("background_tasks").or_else(|| payload.get("backgroundTasks"))?.as_array()
}

fn grok_task(task: &Value) -> Option<&'static str> {
    let kind = text(task, &["type"]).map(plain)?;
    match kind.as_str() {
        "subagent" | "agent" | "localagent" => Some("subagent"),
        "shell" => Some("shell"),
        _ => None,
    }
}

/// Work that goes on after the agent has answered. None when the agent does not say.
fn background_work(kind: AgentKind, payload: &Value) -> Option<bool> {
    let tasks = background_tasks(payload)?;
    if kind == AgentKind::Grok {
        return Some(
            tasks
                .iter()
                .any(|task| !has_ended(task) && !text(task, &["type"]).is_some_and(|kind| plain(kind) == "monitor")),
        );
    }
    let is_ambient = |task: &Value| {
        let is_monitor = text(task, &["type"]).is_some_and(|kind| plain(kind) == "monitor");
        is_monitor && text(task, &["description"]).is_some_and(|text| AMBIENT.iter().any(|own| text.starts_with(own)))
    };
    // They are listed as running for as long as the team exists, also when they are done.
    let is_teammate = |task: &Value| text(task, &["type"]).is_some_and(|kind| plain(kind) == "teammate");
    Some(tasks.iter().any(|task| !has_ended(task) && !is_ambient(task) && !is_teammate(task)))
}

fn claude_background_ids(payload: &Value) -> Vec<String> {
    let Some(tasks) = background_tasks(payload) else { return Vec::new() };
    let is_ambient = |task: &Value| {
        let is_monitor = text(task, &["type"]).is_some_and(|kind| plain(kind) == "monitor");
        is_monitor && text(task, &["description"]).is_some_and(|text| AMBIENT.iter().any(|own| text.starts_with(own)))
    };
    let is_teammate = |task: &Value| text(task, &["type"]).is_some_and(|kind| plain(kind) == "teammate");
    tasks
        .iter()
        .filter(|task| !has_ended(task) && !is_ambient(task) && !is_teammate(task))
        .map(|task| text(task, &["id"]).unwrap_or_default().to_owned())
        .collect()
}

fn grok_shell_ids(payload: &Value) -> Vec<String> {
    let Some(tasks) = background_tasks(payload) else { return Vec::new() };
    tasks
        .iter()
        .filter(|task| !has_ended(task) && grok_task(task) == Some("shell"))
        .filter_map(|task| text(task, &["id"]).map(str::to_owned))
        .collect()
}

fn grok_started_task(payload: &Value) -> Option<String> {
    if let Some(id) = text(payload, &["background_task_started"]) {
        return Some(id.to_owned());
    }
    let result = payload.get("toolResult").or_else(|| payload.get("tool_response"))?;
    if text(result, &["type"]) != Some("BackgroundTaskStarted") {
        return None;
    }
    text(result, &["task_id", "taskId"]).map(str::to_owned)
}

fn grok_unknown_tasks(payload: &Value) -> bool {
    let Some(tasks) = background_tasks(payload) else { return false };
    tasks.iter().filter(|task| !has_ended(task)).any(|task| {
        let monitor = text(task, &["type"]).is_some_and(|kind| plain(kind) == "monitor");
        !monitor && (grok_task(task).is_none() || text(task, &["id"]).is_none())
    })
}

fn grok_has_subagent(payload: &Value) -> bool {
    let Some(tasks) = background_tasks(payload) else { return false };
    tasks.iter().any(|task| !has_ended(task) && grok_task(task) == Some("subagent"))
}

fn background_subagents_only(kind: AgentKind, payload: &Value) -> bool {
    if kind != AgentKind::Grok {
        return false;
    }
    let Some(tasks) = background_tasks(payload) else { return false };
    let mut any = false;
    for task in tasks.iter().filter(|task| !has_ended(task)) {
        match grok_task(task) {
            Some("subagent") => any = true,
            Some(_) => return false,
            None if text(task, &["type"]).is_some_and(|kind| plain(kind) == "monitor") => {}
            None => return false,
        }
    }
    any
}

/// Elements that agents put around messages of their own. Others are what the user wrote.
/// Source of these lists: Orca src/shared/agent-session/journal/harness-injected-user-turns.ts
const OWN_ELEMENTS: &[&str] = &[
    "agent-message",
    "bash-input",
    "bash-stderr",
    "bash-stdout",
    "command-args",
    "command-message",
    "command-name",
    "cross-session-message",
    "fork-boilerplate",
    "local-command-caveat",
    "local-command-stderr",
    "local-command-stdout",
    "mcp-polling-update",
    "mcp-resource-update",
    "system-reminder",
    "task-notification",
    "teammate-message",
    "user-memory-input",
    "user-prompt-submit-hook",
];
/// How the prompt begins with which an agent goes on after it has compacted its conversation.
const CONTINUATION: &str = "this session is being continued from a previous conversation";
const OWN_BEGINNINGS: &[&str] = &[
    "<channel source=",
    "[request interrupted",
    "[system notification - not user input]",
    "a message arrived from ",
    "another claude session sent a message",
    "no response requested.",
    "caveat: the messages below were generated by the user while running local commands",
    CONTINUATION,
];

fn head(prompt: &str) -> String {
    prompt.trim_start().chars().take(256).collect::<String>().to_lowercase()
}

/// Did the agent write this prompt itself?
fn is_own(prompt: &str) -> bool {
    let head = head(prompt);
    let element = head.strip_prefix('<').and_then(|rest| rest.split(|c: char| c == '>' || c.is_whitespace()).next());
    element.is_some_and(|name| OWN_ELEMENTS.contains(&name)) || OWN_BEGINNINGS.iter().any(|own| head.starts_with(own))
}

/// First line of a prompt the user wrote.
fn task(prompt: &str) -> Option<String> {
    // Grok puts it into an element.
    let text = prompt.trim_start().strip_prefix("<user_query>").unwrap_or(prompt);
    let line = text.lines().map(str::trim).find(|line| !line.is_empty()).filter(|_| !is_own(prompt))?;
    let line = line.strip_suffix("</user_query>").unwrap_or(line);
    Some(line.chars().filter(|c| !c.is_control()).take(TASK_CHARS).collect())
}

/// `Agent`, which was called `Task` before.
fn starts_a_subagent(tool: &str) -> bool {
    matches!(plain(tool).as_str(), "agent" | "task" | "spawnagent" | GEMINI_AGENT)
}

/// `invoke_agent` of Gemini.
const GEMINI_AGENT: &str = "invokeagent";

/// What a subagent is asked to do, in a few words. Gemini gives it nothing but the prompt.
fn asked(tool: &str, input: &Value) -> Option<String> {
    let first = |prompt: &str| prompt.lines().map(line).find(|line| !line.is_empty());
    let prompt = text(input, &["prompt"]).filter(|_| plain(tool) == GEMINI_AGENT);
    text(input, &["description"]).map(line).or_else(|| first(prompt?))
}

fn line(value: &str) -> String {
    value.trim().chars().map(|c| if c.is_control() { ' ' } else { c }).take(TASK_CHARS).collect()
}

/// Subagents that go on, and whether teammates do. None when the event does not list everything.
fn running_subagents(payload: &Value) -> Option<(Vec<Listed>, bool)> {
    let tasks = background_tasks(payload)?;
    let (mut running, mut teammates) = (Vec::new(), false);
    for task in tasks {
        match plain(text(task, &["type"])?).as_str() {
            _ if has_ended(task) => {}
            "teammate" => teammates = true,
            "subagent" | "agent" | "localagent" => running.push(Listed {
                id: text(task, &["id"])?.to_owned(),
                kind: text(task, &["agent_type", "agentType"]).map(line),
                task: text(task, &["description"]).map(line),
            }),
            _ => {}
        }
    }
    Some((running, teammates))
}

/// Kind and task in the call of a tool that starts a subagent.
fn called(payload: &Value) -> Option<(Option<String>, Option<String>)> {
    let tool = text(payload, &["tool_name", "toolName"]).filter(|tool| starts_a_subagent(tool))?;
    let input = payload.get("tool_input").or_else(|| payload.get("toolInput")).unwrap_or(&Value::Null);
    Some((text(input, &["subagent_type", "agent_type", "agent_name"]).map(line), asked(tool, input)))
}

/// Gemini waits for its subagents, which cannot start others, and gives them no id.
fn crew_of_gemini(event: &str, payload: &Value) -> Option<CrewEvent> {
    match event {
        "beforetool" => {
            let (kind, task) = called(payload)?;
            Some(CrewEvent::StartedUnnamed { kind, by: Some(Parent::Agent), task })
        }
        "aftertool" => called(payload).map(|(kind, task)| CrewEvent::EndedUnnamed { id: None, kind, task }),
        "afteragent" => Some(CrewEvent::TurnEnded { running: Some(Vec::new()), teammates: false }),
        "beforeagent" => Some(CrewEvent::NewTurnAlone),
        _ => None,
    }
}

/// Copilot names a subagent when it ends, but not when it starts, and not in what it does.
fn crew_of_copilot(event: &str, payload: &Value) -> Option<CrewEvent> {
    let kind = || text(payload, &["agentName", "agent_name", "agentType", "agent_type"]).map(line);
    match event {
        "subagentstart" => Some(CrewEvent::StartedUnnamed { kind: kind(), by: None, task: None }),
        "subagentstop" => {
            let id = text(payload, &["agent_id", "agentId"]).map(line);
            Some(CrewEvent::EndedUnnamed { id, kind: kind(), task: None })
        }
        "pretooluse" => {
            let (kind, task) = called(payload)?;
            Some(CrewEvent::Called { by: text(payload, &["session_id", "sessionId"]).map(str::to_owned), kind, task })
        }
        "stop" if text(payload, &["agent_id", "agentId"]).is_none() => {
            Some(CrewEvent::TurnEnded { running: None, teammates: false })
        }
        "userpromptsubmit" => Some(CrewEvent::NewTurnUnsure),
        _ => None,
    }
}

fn crew(agent: AgentKind, event: &str, payload: &Value) -> Option<CrewEvent> {
    match agent {
        AgentKind::Gemini => return crew_of_gemini(event, payload),
        AgentKind::Copilot => return crew_of_copilot(event, payload),
        _ => {}
    }
    let own = || text(payload, &["agent_id", "agentId"]).map(str::to_owned);
    let kind = || text(payload, &["agent_type", "agentType"]).map(line);
    match event {
        "subagentstart" => {
            let by = match agent {
                // What our extension hears is about its own session, never about one below it.
                AgentKind::Pi => Some(Parent::Agent),
                // It is an event of the session that starts it.
                _ if agent == AgentKind::Grok || agent == AgentKind::Opencode => {
                    text(payload, &["sessionId", "session_id"]).map(|id| Parent::Subagent(id.to_owned()))
                }
                _ => None,
            };
            Some(CrewEvent::Started { id: own()?, kind: kind(), by, task: text(payload, &["description"]).map(line) })
        }
        "subagentstop" => Some(CrewEvent::Ended { id: own()? }),
        // The only events of a subagent that was stopped, or that an error of the service has ended.
        "stopfailure" | "stopcancelled" | "sessionend" if own().is_some() => Some(CrewEvent::Ended { id: own()? }),
        // Its starts say themselves what a call would.
        "pretooluse" if agent != AgentKind::Grok && called(payload).is_some() => {
            let (kind, task) = called(payload)?;
            Some(CrewEvent::Called { by: own(), kind, task })
        }
        "stop" | "stopfailure" | "stopcancelled" | "interrupt" | "agentend" if own().is_none() => {
            let (running, teammates) = running_subagents(payload).unzip();
            Some(CrewEvent::TurnEnded { running, teammates: teammates.unwrap_or_default() })
        }
        "userpromptsubmit" if own().is_none() => Some(CrewEvent::NewTurn),
        "beforeagentstart" if agent == AgentKind::Pi => Some(CrewEvent::NewTurnUnsure),
        _ => Some(CrewEvent::Seen { id: own()?, kind: kind() }),
    }
}

fn topic(payload: &Value) -> String {
    plain(text(payload, &["notification_type", "notificationType"]).unwrap_or_default())
}

fn notification(kind: AgentKind, payload: &Value) -> Option<Signal> {
    let message = text(payload, &["message"]).unwrap_or_default().to_lowercase();
    match topic(payload).as_str() {
        "elicitationdialog" => Some(Signal::NeedsYou(Need::Question)),
        "permissionprompt" if kind == AgentKind::Copilot => Some(Signal::Notified),
        _ if kind != AgentKind::Grok => None,
        // The text is that of the error.
        "agenterror" => None,
        "idleprompt" if text(payload, &["agent_id"]).is_some() => None,
        "idleprompt" => Some(Signal::Idle),
        "taskcomplete" => None,
        // Sent before every tool, also when nobody has to answer.
        "permissionprompt" if message.trim() == "tool permission requested" => None,
        _ if ["permission", "approv", "allow", "confirm"].iter().any(|word| message.contains(word)) => {
            Some(Signal::NeedsYou(Need::Permission))
        }
        _ if ["needs your", "requires your", "feedback", "clarify", "question"].iter().any(|w| message.contains(w)) => {
            Some(Signal::NeedsYou(Need::Question))
        }
        _ => None,
    }
}

fn signal(kind: AgentKind, event: &str, payload: &Value) -> Option<Signal> {
    let child = text(payload, &["agent_id", "agentId"]).is_some();
    let listed = background_tasks(payload).is_some();
    let goes_on = background_work(kind, payload).unwrap_or(false);
    let finished = |outcome| {
        Some(if listed { Signal::Finished { outcome, background: goes_on } } else { Signal::Unlisted { outcome } })
    };
    let working = || Some(if child { Signal::ChildWorking } else { Signal::Working });
    let asks = || text(payload, &["tool_name", "toolName", "name"]).is_some_and(asks_the_user);
    match event {
        // Some of these are the only event at the end of a subagent. When it does not list what still runs, something may.
        // Orca: `claude-events.ts` and `codex-events.ts`, where children never decide about the turn.
        "stop" | "stopfailure" | "stopcancelled" | "interrupt" | "subagentstop" if child || event == "subagentstop" => {
            Some(Signal::ChildFinished { background: background_work(kind, payload).unwrap_or(true) })
        }
        "erroroccurred" if child && payload.get("recoverable") != Some(&Value::Bool(true)) => {
            Some(Signal::ChildFinished { background: true })
        }
        "sessionstart" | "sessionend" if child => None,
        // It names no tool. For Copilot that would answer everything the subagent has asked.
        "userpromptsubmit" if child => (kind != AgentKind::Copilot).then_some(Signal::ChildWorking),
        // Nothing would tell the end of that turn.
        "userpromptsubmit"
            if text(payload, &["prompt"]).is_some_and(|prompt| head(prompt).starts_with(CONTINUATION)) =>
        {
            None
        }
        // Compacting restarts the session in the middle of a turn.
        "sessionstart" => (text(payload, &["source"]) != Some("compact")).then_some(Signal::Started),
        "userpromptsubmit" if text(payload, &["prompt"]).is_some_and(is_own) => Some(Signal::OwnTurn),
        "userpromptsubmit" | "beforeagent" | "beforeagentstart" | "agentstart" => Some(Signal::NewTurn),
        // Copilot also sends it for what is allowed without asking, and not for everything it asks about. So every tool
        // that has begun may be the one, except those that only wait for a subagent.
        "permissionrequest" if kind == AgentKind::Copilot && called(payload).is_some() => None,
        "permissionrequest" if kind == AgentKind::Copilot && !asks() => Some(Signal::Pending),
        "pretooluse" if kind == AgentKind::Copilot && !asks() && called(payload).is_none() => Some(Signal::Requested),
        "permissionrequest" if kind != AgentKind::Copilot => Some(Signal::NeedsYou(Need::Permission)),
        "pretooluse" | "beforetool" | "toolcall" | "toolexecutionstart" | "permissionrequest" => {
            if asks() {
                Some(Signal::NeedsYou(Need::Question))
            } else {
                working()
            }
        }
        "posttooluse" | "posttoolusefailure" | "posttoolbatch" | "aftertool" | "toolexecutionend" | "messageend"
        | "elicitationresult" | "uipromptend" => working(),
        "elicitation" | "uipromptstart" => Some(Signal::NeedsYou(Need::Question)),
        "notification" => notification(kind, payload),
        "stop" | "afteragent" | "agentend" if payload.get("interrupted") == Some(&Value::Bool(true)) => {
            finished(Outcome::Interrupted)
        }
        "stop" | "afteragent" | "agentend" => finished(Outcome::Completed),
        // It goes on. Nobody has answered anything by that.
        "erroroccurred" if payload.get("recoverable") == Some(&Value::Bool(true)) => None,
        "stopfailure" | "erroroccurred" => finished(Outcome::Failed),
        "stopcancelled" | "interrupt" => finished(Outcome::Interrupted),
        "postcompact" if text(payload, &["trigger"]) == Some("manual") => finished(Outcome::Completed),
        "sessionend" => Some(Signal::Ended),
        "heartbeat" => Some(Signal::Alive),
        _ => None,
    }
}

/// The tool call or dialog an event is about. Not every event of a call has its id, but all have its input.
fn call(kind: AgentKind, event: &str, payload: &Value) -> Call {
    // These have no id, and are over only when they say so.
    let dialog = match event {
        "elicitation" | "elicitationresult" => Some("elicitation"),
        "notification" if topic(payload) == "elicitationdialog" => Some("elicitation"),
        "notification" if kind == AgentKind::Copilot && topic(payload) == "permissionprompt" => Some("permission"),
        "uipromptstart" | "uipromptend" => Some("prompt"),
        _ => None,
    };
    Call {
        agent: text(payload, &["agent_id", "agentId"]).map(str::to_owned),
        id: dialog.or_else(|| text(payload, &["tool_use_id", "toolUseId"])).map(str::to_owned),
        tool: text(payload, &["tool_name", "toolName", "name"]).filter(|_| dialog.is_none()).map(str::to_owned),
        input: input_mark(payload).filter(|_| dialog.is_none()),
    }
}

/// Tells two inputs of tools apart without keeping them.
fn input_mark(payload: &Value) -> Option<String> {
    if let Some(mark) = text(payload, &[INPUT_MARK]) {
        return Some(mark.to_owned());
    }
    let input = payload.get("tool_input").or_else(|| payload.get("toolInput")).filter(|input| !input.is_null())?;
    let mut hasher = DefaultHasher::new();
    input.to_string().hash(&mut hasher);
    Some(format!("{:016x}", hasher.finish()))
}

const INPUT_MARK: &str = "killerwhale_input_mark";

/// What `read_hook` may look at.
const FIELDS: &[&str] = &[
    "hook_event_name",
    "hookEventName",
    "event",
    "type",
    "session_id",
    "sessionId",
    "cwd",
    "workspaceRoot",
    "prompt",
    "source",
    "trigger",
    "tool_name",
    "toolName",
    "name",
    "agent_id",
    "agentId",
    "agent_type",
    "agentType",
    "agent_name",
    "agentName",
    "subagentId",
    "subagentType",
    "description",
    "recoverable",
    "tool_use_id",
    "toolUseId",
    "notification_type",
    "notificationType",
    "message",
    "interrupted",
    "error",
];
const FIELD_CHARS: usize = 4096;
/// Most entries of a list of background work passed on.
const MOST_TASKS: usize = 200;

/// Members of an object that say who works on what, cut to a line.
fn words(value: &Value, names: &[&str]) -> Value {
    let word = |name: &&str| Some(((*name).to_owned(), text(value, &[name]).map(line)?.into()));
    Value::Object(names.iter().filter_map(word).collect())
}

/// The payload without what tools read and wrote, which can be large and is nobody else's business.
pub fn shorten(payload: &Value) -> Value {
    let brief = |value: &Value| match value {
        Value::String(text) => Some(text.chars().take(FIELD_CHARS).collect::<String>().into()),
        Value::Bool(_) => Some(value.clone()),
        _ => None,
    };
    let fields = FIELDS.iter().filter_map(|name| Some(((*name).to_owned(), brief(payload.get(name)?)?)));
    let mut short: serde_json::Map<_, _> = fields.collect();
    if let Some(tasks) = background_tasks(payload) {
        let running = tasks.iter().filter(|task| !has_ended(task));
        let known =
            running.map(|task| words(task, &["id", "type", "status", "agent_type", "agentType", "description"]));
        short.insert("background_tasks".into(), known.take(MOST_TASKS).collect());
    }
    if let Some(calls) = payload.get("tool_calls").and_then(Value::as_array) {
        let ids = calls
            .iter()
            .filter_map(|call| Some(json!({"tool_use_id": text(call, &["tool_use_id", "toolUseId"])?})))
            .take(MOST_TASKS);
        short.insert("tool_calls".into(), ids.collect());
    }
    let ended_ids = text(payload, &["prompt"]).map(notification_tasks).unwrap_or_default();
    short.insert("background_ended_ids".into(), ended_ids.into());
    if let Some((kind, task)) = called(payload) {
        short.insert("tool_input".into(), json!({"agent_type": kind, "description": task}));
    }
    if let Some(task) = grok_started_task(payload) {
        short.insert("background_task_started".into(), task.into());
    }
    if starts_claude_background(payload) {
        short.insert("starts_background".into(), true.into());
        if let Some(id) = claude_background_task_id(payload) {
            short.insert("background_started_id".into(), id.into());
        }
    }
    if let Some(id) = claude_stopped_task(payload) {
        short.insert("background_stopped_id".into(), id.into());
    }
    if let Some(mark) = input_mark(payload) {
        short.insert(INPUT_MARK.into(), mark.into());
    }
    Value::Object(short)
}

fn plugin_only_batch(payload: &Value) -> bool {
    let calls = payload.get("tool_calls").and_then(Value::as_array).filter(|calls| !calls.is_empty());
    calls.is_some_and(|calls| {
        calls
            .iter()
            .all(|call| text(call, &["tool_use_id", "toolUseId"]).is_some_and(|id| id.starts_with("toolu_plugin_")))
    })
}

fn starts_claude_background(payload: &Value) -> bool {
    if payload.get("starts_background").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    let Some(response) = payload.get("tool_response").or_else(|| payload.get("toolResult")) else { return false };
    let is_async = response.get("isAsync").and_then(Value::as_bool) == Some(true)
        || response.get("is_async").and_then(Value::as_bool) == Some(true);
    let agent = text(response, &["agentId", "agent_id"]).is_some();
    let shell = text(response, &["backgroundTaskId", "background_task_id"]).is_some();
    let monitor = text(payload, &["tool_name", "toolName", "name"]).is_some_and(|tool| plain(tool) == "monitor")
        && text(response, &["taskId", "task_id"]).is_some();
    is_async && agent || shell || monitor
}

fn claude_background_task_id(payload: &Value) -> Option<String> {
    if let Some(id) = text(payload, &["background_started_id"]) {
        return Some(id.to_owned());
    }
    let response = payload.get("tool_response").or_else(|| payload.get("toolResult"))?;
    let monitor = text(payload, &["tool_name", "toolName", "name"]).is_some_and(|tool| plain(tool) == "monitor");
    text(response, &["backgroundTaskId", "background_task_id"])
        .or_else(|| text(response, &["agentId", "agent_id"]))
        .or_else(|| monitor.then(|| text(response, &["taskId", "task_id"])).flatten())
        .map(str::to_owned)
}

fn tag_value<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some(text[start..end].trim())
}

fn notification_task(block: &str) -> Option<(String, bool)> {
    let text = block.trim().strip_prefix("<task-notification>").unwrap_or(block.trim());
    let id = tag_value(text, "task-id").or_else(|| tag_value(text, "task_id"))?;
    if id.is_empty() {
        return None;
    }
    let summary_at = text.find("<summary>").unwrap_or(text.len());
    let status = tag_value(&text[..summary_at], "status")
        .is_some_and(|status| !status.is_empty() && status.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
    Some((id.to_owned(), status))
}

fn notification_tasks(prompt: &str) -> Vec<String> {
    let trimmed = prompt.trim_start();
    let rest = if trimmed.starts_with("[SYSTEM NOTIFICATION - NOT USER INPUT]") {
        let Some(at) = trimmed.find("<task-notification>") else { return Vec::new() };
        &trimmed[at..]
    } else {
        trimmed
    };
    if !rest.starts_with("<task-notification>") {
        return Vec::new();
    }
    let tag = "</task-notification>";
    let mut ends = Vec::new();
    let mut from = 0;
    while let Some(at) = rest[from..].find(tag) {
        let end = from + at + tag.len();
        ends.push(end);
        from = end;
        if ends.len() >= 256 {
            break;
        }
    }
    let mut memo: std::collections::HashMap<usize, Option<Vec<String>>> = std::collections::HashMap::new();
    fn solve(
        rest: &str,
        start: usize,
        ends: &[usize],
        memo: &mut std::collections::HashMap<usize, Option<Vec<String>>>,
        depth: usize,
    ) -> Option<Vec<String>> {
        if let Some(known) = memo.get(&start) {
            return known.clone();
        }
        if depth > 255 {
            return None;
        }
        let found = (|| {
            for &end in ends.iter().filter(|end| **end > start) {
                let block = rest.get(start..end)?;
                if !block.starts_with("<task-notification>") {
                    continue;
                }
                let opens = block.matches("<result>").count();
                let closes = block.matches("</result>").count();
                if closes > opens || closes == 0 && opens > 0 {
                    continue;
                }
                let Some((id, ended)) = notification_task(block) else { continue };
                let tail = &rest[end..];
                if tail.matches("</result>").count() > tail.matches("<result>").count() {
                    continue;
                }
                let trimmed = tail.trim_start();
                let suffix = if trimmed.is_empty() {
                    Some(Vec::new())
                } else if trimmed.starts_with("</") {
                    None
                } else if trimmed.starts_with("<task-notification>") {
                    let next = end + tail.len() - trimmed.len();
                    solve(rest, next, ends, memo, depth + 1)
                } else if let Some(at) = tail.find("<task-notification>") {
                    solve(rest, end + at, ends, memo, depth + 1).or(Some(Vec::new()))
                } else {
                    Some(Vec::new())
                };
                let Some(mut suffix) = suffix else { continue };
                let mut ids = if ended { vec![id] } else { Vec::new() };
                ids.append(&mut suffix);
                return Some(ids);
            }
            None
        })();
        memo.insert(start, found.clone());
        found
    }
    if let Some(ids) = solve(rest, 0, &ends, &mut memo, 0) {
        return ids;
    }
    rest.find("</task-notification>")
        .and_then(|end| notification_task(&rest[..end]))
        .filter(|(_, ended)| *ended)
        .map(|(id, _)| vec![id])
        .unwrap_or_default()
}

fn claude_stopped_task(payload: &Value) -> Option<String> {
    if let Some(id) = text(payload, &["background_stopped_id"]) {
        return Some(id.to_owned());
    }
    let tool = plain(text(payload, &["tool_name", "toolName", "name"])?);
    let response = payload.get("tool_response").or_else(|| payload.get("toolResult"));
    if tool == "taskstop" {
        return response.and_then(|response| text(response, &["task_id", "taskId"])).map(str::to_owned);
    }
    if tool != "taskoutput" {
        return None;
    }
    let response = response?;
    let ended = |status: &str| ENDED.contains(&plain(status).as_str());
    let is_ended = match response {
        Value::String(text) => tag_value(text, "status").is_some_and(ended),
        Value::Object(_) => {
            let check = |value: &Value| text(value, &["status", "task_status", "taskStatus"]).is_some_and(ended);
            check(response) || response.get("task").is_some_and(check)
        }
        _ => false,
    };
    if !is_ended {
        return None;
    }
    let from_response = match response {
        Value::String(text) => tag_value(text, "task_id").or_else(|| tag_value(text, "task-id")).map(str::to_owned),
        _ => text(response, &["task_id", "taskId"]).map(str::to_owned),
    };
    from_response.or_else(|| {
        let input = payload.get("tool_input").or_else(|| payload.get("toolInput"))?;
        text(input, &["task_id", "taskId"]).map(str::to_owned)
    })
}

/// None when the payload is not a hook event.
pub fn read_hook(kind: AgentKind, payload: &Value, origin: Origin<'_>) -> Option<HookReport> {
    // Grok sends some that do not say they are from a subagent long after it has ended. It does not work again by that.
    let has_ended = |id: &str| {
        let member = origin.crew?.members().iter().find(|member| member.id == id)?;
        Some(!member.is_alive())
    };
    let is_late = kind == AgentKind::Grok
        && text(payload, &["subagentType"]).is_none()
        && text(payload, &["sessionId", "session_id"])
            .filter(|session| origin.conversation != Some(*session))
            .and_then(has_ended)
            == Some(true);
    let payload = &*with_subagent(kind, payload, origin);
    let event = event_name(payload)?;
    let plugin_batch = kind == AgentKind::Claude && event == "posttoolbatch" && plugin_only_batch(payload);
    let signal = signal(kind, &event, payload).filter(|_| !plugin_batch);
    let call = call(kind, &event, payload);
    let background_subagents_only = kind == AgentKind::Grok
        && matches!(signal, Some(Signal::Finished { background: true, .. }))
        && background_subagents_only(kind, payload);
    let listed_background =
        kind == AgentKind::Grok && matches!(signal, Some(Signal::Finished { background: true, .. }));
    let background_ids = if kind == AgentKind::Claude
        && matches!(
            signal,
            Some(Signal::Finished { background: true, .. } | Signal::ChildFinished { background: true })
        ) {
        claude_background_ids(payload)
    } else {
        Vec::new()
    };
    let grok_shell_ids = if listed_background { grok_shell_ids(payload) } else { Vec::new() };
    let grok_subagents = listed_background && grok_has_subagent(payload);
    let grok_unknown_tasks = listed_background && grok_unknown_tasks(payload);
    let grok_task_message = (kind == AgentKind::Grok
        && event == "notification"
        && topic(payload) == "taskcomplete"
        && call.agent.is_none())
    .then(|| text(payload, &["message"]).unwrap_or_default().to_owned());
    let subagents_ended = kind == AgentKind::Grok
        && event == "notification"
        && topic(payload) == "idleprompt"
        && call.agent.is_none()
        && origin.crew.is_some_and(|crew| crew.has_subagents() && crew.alive_subagents() == 0);
    let grok_started_task = (kind == AgentKind::Grok && event == "posttooluse" && call.agent.is_none() && !is_late)
        .then(|| grok_started_task(payload))
        .flatten();
    let starts_background = kind == AgentKind::Claude
        && event == "posttooluse"
        && call.agent.is_none()
        && !plugin_batch
        && starts_claude_background(payload);
    let background_started_id = starts_background.then(|| claude_background_task_id(payload)).flatten();
    let background_ended_ids = if kind == AgentKind::Claude && event == "userpromptsubmit" && call.agent.is_none() {
        match payload.get("background_ended_ids").and_then(Value::as_array) {
            Some(ids) => ids.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            None => text(payload, &["prompt"]).map(notification_tasks).unwrap_or_default(),
        }
    } else {
        Vec::new()
    };
    let background_ended = !background_ended_ids.is_empty();
    let background_stopped_id = (kind == AgentKind::Claude && event == "posttooluse" && call.agent.is_none())
        .then(|| claude_stopped_task(payload))
        .flatten();
    let tool = if plugin_batch { None } else { tool_change(kind, &event) };
    let prompt = text(payload, &["prompt"]).filter(|_| signal == Some(Signal::NewTurn));
    // A subagent can have a conversation of its own. Copilot does not say whose event it is, but these are never of one.
    let is_own = match kind {
        AgentKind::Copilot => matches!(event.as_str(), "sessionstart" | "userpromptsubmit"),
        _ => call.agent.is_none(),
    };
    let session = text(payload, &["session_id", "sessionId"]);
    Some(HookReport {
        conversation: session.filter(|_| is_own).map(str::to_owned),
        // A subagent of the others can have one of its own.
        began_in: session.filter(|_| !is_own && kind == AgentKind::Claude).map(str::to_owned),
        cwd: text(payload, &["cwd", "workspaceRoot"]).filter(|dir| dir.starts_with('/')).map(PathBuf::from),
        task: prompt.and_then(task),
        signal,
        crew: crew(kind, &event, payload).filter(|_| !is_late),
        is_limited: is_own && event == "stopfailure" && text(payload, &["error"]) == Some("rate_limit"),
        background_subagents_only,
        subagents_ended,
        background_ids,
        grok_shell_ids,
        grok_subagents,
        grok_task_message,
        grok_unknown_tasks,
        grok_started_task,
        starts_background,
        background_started_id,
        background_ended,
        background_ended_ids,
        background_stopped_id,
        tool,
        call,
    })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::agent::{Activity, Source, Status};

    fn read_hook(kind: AgentKind, payload: &Value) -> Option<HookReport> {
        super::read_hook(kind, payload, Origin::default())
    }

    const DONE: Signal = Signal::Finished { outcome: Outcome::Completed, background: false };

    #[rstest]
    #[case(AgentKind::Claude, json!({"hook_event_name": "UserPromptSubmit"}), Some(Signal::NewTurn))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "PreToolUse", "tool_name": "Bash"}), Some(Signal::Working))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion"}), Some(Signal::NeedsYou(Need::Question)))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "agent_id": "a"}), Some(Signal::ChildWorking))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "PermissionRequest", "agent_id": "a"}), Some(Signal::NeedsYou(Need::Permission)))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "Notification", "notification_type": "permission_prompt", "message": "needs your permission"}), None)]
    #[case(AgentKind::Claude, json!({"hook_event_name": "Stop", "background_tasks": []}), Some(DONE))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "Stop", "background_tasks": [{"status": "running"}]}), Some(Signal::Finished { outcome: Outcome::Completed, background: true }))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "Stop", "background_tasks": [{"status": "completed"}]}), Some(DONE))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "Stop", "background_tasks": [{"status": "timed_out"}]}), Some(DONE))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "Stop", "background_tasks": [{"status": "pending"}]}), Some(Signal::Finished { outcome: Outcome::Completed, background: true }))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "Stop", "background_tasks": [{"type": "monitor", "status": "running", "description": "live updates for artifact https://example.com/a (watch requested)"}]}), Some(DONE))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "Stop", "background_tasks": [{"type": "shell", "status": "running", "description": "presence on artifact a"}]}), Some(Signal::Finished { outcome: Outcome::Completed, background: true }))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "Stop", "background_tasks": [{"type": "teammate", "status": "running"}]}), Some(DONE))]
    #[case(AgentKind::Claude, json!({"hook_event_name": "StopFailure", "agent_id": "a"}), Some(Signal::ChildFinished { background: true }))]
    #[case(AgentKind::Codex, json!({"hook_event_name": "Stop", "agent_id": "a"}), Some(Signal::ChildFinished { background: true }))]
    #[case(AgentKind::Codex, json!({"hook_event_name": "UserPromptSubmit", "agent_id": "a", "prompt": "x"}), Some(Signal::ChildWorking))]
    #[case(AgentKind::Codex, json!({"hook_event_name": "SessionStart", "agent_id": "a"}), None)]
    #[case(AgentKind::Claude, json!({"hook_event_name": "SessionStart", "source": "compact"}), None)]
    #[case(AgentKind::Claude, json!({"hook_event_name": "PreCompact"}), None)]
    #[case(AgentKind::Codex, json!({"hook_event_name": "PreToolUse", "tool_name": "request_user_input"}), Some(Signal::NeedsYou(Need::Question)))]
    #[case(AgentKind::Codex, json!({"hook_event_name": "Interrupt"}), Some(Signal::Unlisted { outcome: Outcome::Interrupted }))]
    #[case(AgentKind::Grok, json!({"hookEventName": "post_tool_use"}), Some(Signal::Working))]
    #[case(AgentKind::Grok, json!({"hookEventName": "notification", "notificationType": "permission_prompt", "message": "Tool permission requested"}), None)]
    #[case(AgentKind::Grok, json!({"hookEventName": "notification", "message": "Grok needs your approval"}), Some(Signal::NeedsYou(Need::Permission)))]
    #[case(AgentKind::Gemini, json!({"hook_event_name": "AfterAgent"}), Some(Signal::Unlisted { outcome: Outcome::Completed }))]
    #[case(AgentKind::Pi, json!({"event": "agent_end", "interrupted": true}), Some(Signal::Unlisted { outcome: Outcome::Interrupted }))]
    fn given_event_when_reading_then_its_meaning_is_known(
        #[case] kind: AgentKind,
        #[case] payload: Value,
        #[case] expected: Option<Signal>,
    ) {
        // Given
        let event = payload;

        // When
        let report = read_hook(kind, &event).unwrap();

        // Then
        assert_eq!(report.signal, expected);
    }

    #[test]
    fn given_prompts_when_reading_then_only_what_the_user_wrote_becomes_the_task() {
        // Given
        let event = |prompt: &str| json!({"hook_event_name": "UserPromptSubmit", "prompt": prompt, "cwd": "/w/a", "session_id": "c1"});

        // When
        let written = read_hook(AgentKind::Claude, &event("\n  fix the\x1b login \nmore")).unwrap();
        let own = read_hook(AgentKind::Claude, &event("<task-notification>\nx")).unwrap();

        // Then
        assert_eq!(written.task.as_deref(), Some("fix the login"));
        assert_eq!((written.cwd, written.conversation), (Some("/w/a".into()), Some("c1".to_owned())));
        assert_eq!(own.task, None);
    }

    #[rstest]
    #[case::notice("<task-notification>\nx", None)]
    #[case::other_session("Another Claude session sent a message: rebase", None)]
    #[case::channel("<channel source=\"x\">hi</channel>", None)]
    #[case::element_of_the_user("<Button> is too small", Some("<Button> is too small"))]
    #[case::grok("<user_query>\nfix the build\n</user_query>", Some("fix the build"))]
    #[case::grok_in_one_line("<user_query>fix the build</user_query>", Some("fix the build"))]
    fn given_prompt_when_reading_then_what_the_agent_wrote_itself_is_no_task(
        #[case] prompt: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let event = json!({"hook_event_name": "UserPromptSubmit", "prompt": prompt});

        // When
        let report = read_hook(AgentKind::Claude, &event).unwrap();

        // Then
        let signal = expected.map_or(Signal::OwnTurn, |_| Signal::NewTurn);
        assert_eq!((report.task.as_deref(), report.signal), (expected, Some(signal)));
    }

    #[test]
    fn given_compacted_conversation_when_it_goes_on_then_that_is_no_new_turn() {
        // Given
        let prompt = "This session is being continued from a previous conversation that ran out of context.";

        // When
        let report =
            read_hook(AgentKind::Claude, &json!({"hook_event_name": "UserPromptSubmit", "prompt": prompt})).unwrap();

        // Then
        assert_eq!((report.task, report.signal), (None, None));
    }

    #[test]
    fn given_payload_with_file_contents_when_shortening_then_only_the_event_remains() {
        // Given
        let tasks = json!([{"status": "completed"}, {"status": "running", "command": "x"}]);
        let payload = json!({
            "hook_event_name": "Stop", "session_id": "c1", "cwd": "/w", "tool_input": {"content": "secret"},
            "transcript_path": "/t", "message": "m".repeat(5000), "background_tasks": tasks,
        });

        // When
        let short = shorten(&payload);

        // Then
        assert_eq!(read_hook(AgentKind::Claude, &short), read_hook(AgentKind::Claude, &payload));
        assert!(!short.to_string().contains("secret"));
        assert_eq!(short["message"].as_str().map(str::len), Some(4096));
    }

    /// Without a list, something may still run.
    #[rstest]
    #[case::nothing_runs(json!({"hook_event_name": "StopFailure", "agent_id": "a", "background_tasks": []}), false)]
    #[case::all_ended(json!({"hook_event_name": "Stop", "agent_id": "a", "background_tasks": [{"status": "completed"}]}), false)]
    #[case::one_runs(json!({"hook_event_name": "Stop", "agent_id": "a", "background_tasks": [{"status": "running"}]}), true)]
    #[case::no_list_in_its_own_event(json!({"hook_event_name": "SubagentStop"}), true)]
    #[case::no_list(json!({"hook_event_name": "StopFailure", "agent_id": "a"}), true)]
    fn given_end_of_a_subagent_when_shortening_then_what_still_runs_is_kept(
        #[case] payload: Value,
        #[case] background: bool,
    ) {
        // Given
        let short = shorten(&payload);

        // When
        let signals = [&payload, &short].map(|event| read_hook(AgentKind::Claude, event).unwrap().signal);

        // Then
        assert_eq!(signals, [Some(Signal::ChildFinished { background }), Some(Signal::ChildFinished { background })]);
    }

    #[test]
    fn given_payload_that_is_no_event_when_reading_then_it_is_ignored() {
        // Given
        let payloads = [json!({}), json!([1]), json!("x"), json!({"hook_event_name": 3})];

        // When
        let reports = payloads.map(|payload| read_hook(AgentKind::Claude, &payload));

        // Then
        assert_eq!(reports, [None, None, None, None]);
    }

    #[rstest]
    #[case::call(
        json!({"hook_event_name": "PreToolUse", "tool_name": "Agent", "agent_id": "a1", "tool_input": {"subagent_type": "Explore", "description": "find\nit", "prompt": "secret"}}),
        CrewEvent::Called { by: Some("a1".into()), kind: Some("Explore".into()), task: Some("find it".into()) }
    )]
    #[case::start(
        json!({"hook_event_name": "SubagentStart", "agent_id": "a1", "agent_type": "Explore"}),
        CrewEvent::Started { id: "a1".into(), kind: Some("Explore".into()), by: None, task: None }
    )]
    #[case::end(json!({"hook_event_name": "SubagentStop", "agent_id": "a1"}), CrewEvent::Ended { id: "a1".into() })]
    #[case::failure(json!({"hook_event_name": "StopFailure", "agent_id": "a1"}), CrewEvent::Ended { id: "a1".into() })]
    #[case::cancelled(json!({"hook_event_name": "StopCancelled", "agent_id": "a1"}), CrewEvent::Ended { id: "a1".into() })]
    #[case::tool(json!({"hook_event_name": "PostToolUse", "agent_id": "a1"}), CrewEvent::Seen { id: "a1".into(), kind: None })]
    #[case::turn_that_lists_nothing(
        json!({"hook_event_name": "Stop"}),
        CrewEvent::TurnEnded { running: None, teammates: false }
    )]
    #[case::turn_with_a_task_without_type(
        json!({"hook_event_name": "Stop", "background_tasks": [{"id": "x", "status": "running"}]}),
        CrewEvent::TurnEnded { running: None, teammates: false }
    )]
    #[case::turn(
        json!({"hook_event_name": "Stop", "background_tasks": [
            {"id": "a1", "type": "subagent", "status": "running", "agent_type": "Plan", "description": "think", "command": "secret"},
            {"id": "a2", "type": "subagent", "status": "completed"},
            {"id": "b1", "type": "shell", "status": "running"},
            {"id": "t1", "type": "teammate", "status": "running"}
        ]}),
        CrewEvent::TurnEnded {
            running: Some(vec![Listed { id: "a1".into(), kind: Some("Plan".into()), task: Some("think".into()) }]),
            teammates: true,
        }
    )]
    fn given_event_about_subagents_when_it_was_shortened_then_it_still_tells_who_works_for_whom(
        #[case] payload: Value,
        #[case] expected: CrewEvent,
    ) {
        // Given
        let sent = shorten(&payload);

        // When
        let report = read_hook(AgentKind::Claude, &sent).unwrap();

        // Then
        assert_eq!(report.crew, Some(expected));
        assert!(!sent.to_string().contains("secret"), "{sent}");
    }

    #[rstest]
    // From the source of Grok, crates/codegen/xai-grok-hooks/src/event.rs. The session of a subagent has its id.
    #[case::grok_start(
        AgentKind::Grok,
        json!({"hookEventName": "subagent_start", "hook_event_name": "SubagentStart", "sessionId": "c1", "subagentId": "a1", "subagentType": "explore", "description": "find it"}),
        CrewEvent::Started { id: "a1".into(), kind: Some("explore".into()), by: Some(Parent::Subagent("c1".into())), task: Some("find it".into()) }
    )]
    #[case::grok_tool(
        AgentKind::Grok,
        json!({"hookEventName": "pre_tool_use", "sessionId": "a1", "subagentType": "explore", "toolName": "task", "toolInput": {"prompt": "secret"}}),
        CrewEvent::Seen { id: "a1".into(), kind: Some("explore".into()) }
    )]
    #[case::grok_stop(
        AgentKind::Grok,
        json!({"hookEventName": "subagent_stop", "sessionId": "a1", "subagentId": "a1", "subagentType": "explore"}),
        CrewEvent::Ended { id: "a1".into() }
    )]
    #[case::grok_end_of_a_child(
        AgentKind::Grok,
        json!({"hookEventName": "session_end", "sessionId": "a1", "subagentType": "explore"}),
        CrewEvent::Ended { id: "a1".into() }
    )]
    #[case::grok_turn(
        AgentKind::Grok,
        json!({"hookEventName": "stop", "sessionId": "c1", "backgroundTasks": [
            {"id": "a1", "type": "subagent", "status": "running", "agentType": "plan", "description": "think"},
            {"id": "b1", "type": "shell", "status": "running", "command": "secret"}
        ]}),
        CrewEvent::TurnEnded {
            running: Some(vec![Listed { id: "a1".into(), kind: Some("plan".into()), task: Some("think".into()) }]),
            teammates: false,
        }
    )]
    // From the source of Gemini, packages/core/src/hooks/types.ts and agents/agent-tool.ts.
    #[case::gemini_start(
        AgentKind::Gemini,
        json!({"hook_event_name": "BeforeTool", "session_id": "c1", "tool_name": "invoke_agent", "tool_input": {"agent_name": "investigator", "prompt": "\n find it \nsecret"}}),
        CrewEvent::StartedUnnamed { kind: Some("investigator".into()), by: Some(Parent::Agent), task: Some("find it".into()) }
    )]
    #[case::gemini_end(
        AgentKind::Gemini,
        json!({"hook_event_name": "AfterTool", "session_id": "c1", "tool_name": "invoke_agent", "tool_input": {"agent_name": "investigator", "prompt": "find it\nsecret"}, "tool_response": {"llmContent": "secret"}}),
        CrewEvent::EndedUnnamed { id: None, kind: Some("investigator".into()), task: Some("find it".into()) }
    )]
    #[case::gemini_turn(
        AgentKind::Gemini,
        json!({"hook_event_name": "AfterAgent", "session_id": "c1"}),
        CrewEvent::TurnEnded { running: Some(vec![]), teammates: false }
    )]
    #[case::gemini_next_turn(
        AgentKind::Gemini,
        json!({"hook_event_name": "BeforeAgent", "session_id": "c1"}),
        CrewEvent::NewTurnAlone
    )]
    // From the source of Copilot's SDK, rust/src/hooks.rs.
    #[case::copilot_call(
        AgentKind::Copilot,
        json!({"hook_event_name": "PreToolUse", "session_id": "c1", "tool_name": "task", "tool_input": {"agent_type": "explore", "description": "find it", "prompt": "secret"}}),
        CrewEvent::Called { by: Some("c1".into()), kind: Some("explore".into()), task: Some("find it".into()) }
    )]
    #[case::copilot_start(
        AgentKind::Copilot,
        json!({"event": "subagentStart", "sessionId": "c1", "agentName": "explore", "agentDescription": "secret"}),
        CrewEvent::StartedUnnamed { kind: Some("explore".into()), by: None, task: None }
    )]
    #[case::copilot_stop(
        AgentKind::Copilot,
        json!({"event": "SubagentStop", "sessionId": "c1", "agentName": "explore", "agentType": "custom", "agentId": "a1", "response": "secret"}),
        CrewEvent::EndedUnnamed { id: Some("a1".into()), kind: Some("explore".into()), task: None }
    )]
    #[case::pi_start(
        AgentKind::Pi,
        json!({"event": "subagent_start", "session_id": "/s/1", "agent_id": "a1", "agent_type": "Explore", "description": "find it"}),
        CrewEvent::Started { id: "a1".into(), kind: Some("Explore".into()), by: Some(Parent::Agent), task: Some("find it".into()) }
    )]
    #[case::pi_next_turn(AgentKind::Pi, json!({"event": "before_agent_start", "prompt": "x"}), CrewEvent::NewTurnUnsure)]
    #[case::pi_turn(
        AgentKind::Pi, json!({"event": "agent_end"}), CrewEvent::TurnEnded { running: None, teammates: false }
    )]
    #[case::opencode_failure(
        AgentKind::Opencode,
        json!({"event": "stop_failure", "background_tasks": []}),
        CrewEvent::TurnEnded { running: Some(vec![]), teammates: false }
    )]
    #[case::opencode_start(
        AgentKind::Opencode,
        json!({"event": "subagent_start", "session_id": "ses_1", "agent_id": "ses_2", "agent_type": "explore", "description": "find it"}),
        CrewEvent::Started { id: "ses_2".into(), kind: Some("explore".into()), by: Some(Parent::Subagent("ses_1".into())), task: Some("find it".into()) }
    )]
    fn given_event_about_subagents_of_other_agents_when_reading_then_it_tells_the_same_things(
        #[case] kind: AgentKind,
        #[case] payload: Value,
        #[case] expected: CrewEvent,
    ) {
        // Given
        let sent = shorten(&payload);

        // When
        let reports = [&payload, &sent].map(|event| read_hook(kind, event).unwrap().crew);

        // Then
        assert_eq!(reports, [Some(expected.clone()), Some(expected)]);
        assert!(!sent.to_string().contains("secret"), "{sent}");
    }

    #[rstest]
    #[case::grok_tool(AgentKind::Grok, json!({"hookEventName": "post_tool_use", "sessionId": "a1", "subagentType": "x"}), Some(Signal::ChildWorking))]
    #[case::grok_end(AgentKind::Grok, json!({"hookEventName": "session_end", "sessionId": "a1", "subagentType": "x"}), None)]
    #[case::grok_cancelled(AgentKind::Grok, json!({"hookEventName": "stop_cancelled", "sessionId": "a1", "subagentType": "x"}), Some(Signal::ChildFinished { background: true }))]
    fn given_event_from_the_session_of_a_subagent_when_reading_then_it_is_not_taken_for_the_agent(
        #[case] kind: AgentKind,
        #[case] payload: Value,
        #[case] signal: Option<Signal>,
    ) {
        // Given
        let sent = shorten(&payload);

        // When
        let report = read_hook(kind, &sent).unwrap();

        // Then
        assert_eq!((report.signal, report.conversation), (signal, None));
    }

    /// An agent in the conversation `c1` with the subagent `a1`.
    fn with_a_subagent(kind: AgentKind, payload: &Value) -> HookReport {
        let mut crew = Crew::default();
        crew.apply(CrewEvent::Started { id: "a1".into(), kind: Some("x".into()), by: None, task: None }, 0);
        super::read_hook(kind, &shorten(payload), Origin { conversation: Some("c1"), crew: Some(&crew) }).unwrap()
    }

    #[rstest]
    #[case::grok_error(
        AgentKind::Grok,
        json!({"hookEventName": "notification", "notificationType": "agent_error", "sessionId": "a1", "message": "not allowed"}),
        None
    )]
    #[case::grok_rests(
        AgentKind::Grok, json!({"hookEventName": "notification", "notificationType": "idle_prompt", "sessionId": "a1"}), None
    )]
    #[case::grok_tool(
        AgentKind::Grok, json!({"hookEventName": "post_tool_use", "sessionId": "a1"}), Some(Signal::ChildWorking)
    )]
    #[case::copilot_tool(
        AgentKind::Copilot, json!({"hook_event_name": "PostToolUse", "session_id": "s2", "tool_name": "view"}), Some(Signal::ChildWorking)
    )]
    #[case::copilot_error(
        AgentKind::Copilot, json!({"hook_event_name": "ErrorOccurred", "session_id": "s2", "recoverable": false}), Some(Signal::ChildFinished { background: true })
    )]
    #[case::copilot_end(
        AgentKind::Copilot, json!({"hook_event_name": "Stop", "session_id": "s2"}), Some(Signal::ChildFinished { background: true })
    )]
    fn given_event_with_the_session_of_a_subagent_when_reading_then_it_is_not_taken_for_the_agent(
        #[case] kind: AgentKind,
        #[case] payload: Value,
        #[case] signal: Option<Signal>,
    ) {
        // Given
        let event = payload;

        // When
        let report = with_a_subagent(kind, &event);

        // Then
        assert_eq!((report.signal, report.conversation), (signal, None));
        assert!(report.call.agent.is_some());
    }

    #[rstest]
    #[case::grok_error_of_its_own(
        AgentKind::Grok,
        json!({"hookEventName": "notification", "notificationType": "agent_error", "sessionId": "c1", "message": "not allowed"}),
        None
    )]
    #[case::copilot_tool(
        AgentKind::Copilot, json!({"hook_event_name": "PostToolUse", "session_id": "c1", "tool_name": "view"}), Some(Signal::Working)
    )]
    #[case::copilot_in_a_new_conversation(
        AgentKind::Copilot, json!({"hook_event_name": "UserPromptSubmit", "session_id": "c2", "prompt": "x"}), Some(Signal::NewTurn)
    )]
    fn given_event_of_an_agent_with_subagents_when_reading_then_it_is_the_agents_own(
        #[case] kind: AgentKind,
        #[case] payload: Value,
        #[case] signal: Option<Signal>,
    ) {
        // Given
        let event = payload;

        // When
        let report = with_a_subagent(kind, &event);

        // Then
        assert_eq!((report.signal, report.call.agent), (signal, None));
    }

    #[test]
    fn given_other_conversation_of_copilot_when_it_has_no_subagents_then_that_is_its_own() {
        // Given
        let event = json!({"hook_event_name": "PostToolUse", "session_id": "c2", "tool_name": "view"});
        let origin = Origin { conversation: Some("c1"), crew: Some(&Crew::default()) };

        // When
        let report = super::read_hook(AgentKind::Copilot, &event, origin).unwrap();

        // Then
        assert_eq!(report.signal, Some(Signal::Working));
    }

    #[rstest]
    #[case::subagent_that_gets_its_task(
        "PostToolUse", json!({"event": "UserPromptSubmit", "sessionId": "s2", "agent_id": "a1", "prompt": "x"}), Activity::NeedsYou(Need::Permission))]
    #[case::tool_that_waits_for_a_subagent_does_not_keep_it_open(
        "PermissionRequest", json!({"event": "PostToolUse", "tool_name": "bash", "agent_id": "a1"}), Activity::Working)]
    fn given_permission_a_subagent_of_copilot_asks_for_when_something_follows_then_only_its_tool_ends_it(
        #[case] task: &str,
        #[case] event: Value,
        #[case] expected: Activity,
    ) {
        // Given
        let task = json!({"event": task, "tool_name": "task"});
        let asks = json!({"event": "Notification", "notification_type": "permission_prompt"});
        let begins = json!({"event": "PreToolUse", "tool_name": "bash", "agent_id": "a1"});
        let reports = [task, begins, asks, event].map(|event| read_hook(AgentKind::Copilot, &shorten(&event)).unwrap());
        let mut status = Status::found(0);

        // When
        reports.iter().for_each(|report| {
            report.signal.map(|signal| status.apply_call(signal, &report.call, Source::Hook, 1));
        });

        // Then
        assert_eq!(status.activity, expected);
    }

    #[rstest]
    #[case::end("Stop", Signal::Unlisted { outcome: Outcome::Completed })]
    #[case::error("ErrorOccurred", Signal::Unlisted { outcome: Outcome::Failed })]
    fn given_end_of_a_turn_in_another_conversation_of_copilot_when_reading_then_it_is_never_the_agents_own(
        #[case] name: &str,
        #[case] of_the_agent: Signal,
    ) {
        // Given
        let event = json!({"hook_event_name": name, "session_id": "c2"});
        let read = |conversation| {
            super::read_hook(AgentKind::Copilot, &event, Origin { conversation, crew: Some(&Crew::default()) }).unwrap()
        };

        // When
        let (known, unknown) = (read(Some("c1")), read(None));

        // Then
        assert_eq!(known.signal, Some(Signal::ChildFinished { background: true }));
        assert_eq!((known.crew, unknown.signal), (None, Some(of_the_agent)));
    }

    #[test]
    fn given_grok_stop_with_only_a_monitor_when_read_then_it_is_done() {
        // Given
        let payload = json!({"hookEventName": "stop", "sessionId": "c1", "backgroundTasks": [{"id": "m", "type": "monitor", "status": "running"}]});

        // When
        let report = read_hook(AgentKind::Grok, &payload).unwrap();

        // Then
        assert_eq!(report.signal, Some(DONE));
    }

    #[test]
    fn given_plugin_only_tool_batch_when_read_then_it_does_not_report_work() {
        // Given
        let plugin = json!({"hook_event_name": "PostToolBatch", "tool_calls": [{"tool_use_id": "toolu_plugin_1"}]});
        let normal = json!({"hook_event_name": "PostToolBatch", "tool_calls": [{"tool_use_id": "toolu_01"}]});

        // When
        let plugin = read_hook(AgentKind::Claude, &shorten(&plugin)).unwrap();
        let normal = read_hook(AgentKind::Claude, &shorten(&normal)).unwrap();

        // Then
        assert_eq!((plugin.signal, plugin.tool), (None, None));
        assert_eq!((normal.signal, normal.tool), (Some(Signal::Working), Some(ToolChange::Finished)));
    }

    #[test]
    fn given_grok_task_complete_when_read_then_only_the_main_message_is_kept() {
        // Given
        let main = json!({"hookEventName": "notification", "notificationType": "task_complete", "sessionId": "c1", "message": "b1 done"});
        let child = json!({"hookEventName": "notification", "notificationType": "task_complete", "sessionId": "a1", "agent_id": "a1"});

        // When
        let main = read_hook(AgentKind::Grok, &main).unwrap();
        let child = read_hook(AgentKind::Grok, &child).unwrap();

        // Then
        assert_eq!((main.signal, main.grok_task_message.as_deref()), (None, Some("b1 done")));
        assert_eq!((child.signal, child.grok_task_message), (None, None));
    }

    #[test]
    fn given_grok_background_shell_started_when_read_then_its_task_id_is_kept() {
        // Given
        let payload = json!({
            "hookEventName": "post_tool_use",
            "sessionId": "c1",
            "toolResult": {"type": "BackgroundTaskStarted", "task_id": "b2"}
        });

        // When
        let short = shorten(&payload);
        let report = read_hook(AgentKind::Grok, &short).unwrap();

        // Then
        assert_eq!(report.grok_started_task.as_deref(), Some("b2"));
    }

    #[test]
    fn given_claude_stop_with_running_tasks_when_read_then_it_lists_their_ids() {
        // Given
        let payload = json!({
            "hook_event_name": "Stop",
            "background_tasks": [
                {"id": "b1", "type": "shell", "status": "running"},
                {"id": "b2", "type": "shell", "status": "completed"}
            ]
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ids, ["b1"]);
    }

    #[test]
    fn given_claude_background_launch_when_read_then_it_says_work_started() {
        // Given
        let payload = json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "tool_response": {"backgroundTaskId": "b1"}
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert!(report.starts_background);
        assert_eq!(report.background_started_id.as_deref(), Some("b1"));
    }

    #[test]
    fn given_claude_task_notification_when_read_then_it_names_the_task() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>b1</task-id><status>completed</status><summary>done</summary></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert!(report.background_ended);
        assert_eq!(report.background_ended_ids, ["b1"]);
    }

    #[test]
    fn given_long_first_notification_when_read_then_the_later_id_survives_truncation() {
        // Given
        let long = "x".repeat(5_000);
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": format!("<task-notification><task-id>a</task-id><status>completed</status><summary>a</summary><result>{long}</result></task-notification><task-notification><task-id>b</task-id><status>completed</status><summary>b</summary></task-notification>")
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["a", "b"]);
    }

    #[test]
    fn given_quoted_closing_notification_and_text_when_read_then_only_the_outer_id_counts() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>b1</task-id><status>completed</status><summary>b1</summary><result>quote </result></task-notification><task-notification><task-id>b2</task-id><status>completed</status></task-notification> x</result></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["b1"]);
    }

    #[test]
    fn given_status_notification_followed_by_other_block_when_read_then_the_id_is_kept() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>b1</task-id><status>completed</status><summary>done</summary></task-notification>\n<system-reminder>other</system-reminder>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["b1"]);
    }

    #[test]
    fn given_status_notifications_with_text_between_when_read_then_both_ids_are_kept() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>a</task-id><status>completed</status><summary>done</summary></task-notification>\nplain text between\n<task-notification><task-id>b</task-id><status>completed</status><summary>done</summary></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["a", "b"]);
    }

    #[test]
    fn given_two_complete_notifications_quoted_in_result_when_read_then_only_outer_id_counts() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>a</task-id><status>completed</status><summary>a</summary><result><task-notification><task-id>b</task-id><status>completed</status><summary>b</summary><result>b</result></task-notification><task-notification><task-id>c</task-id><status>completed</status><summary>c</summary><result>c</result></task-notification></result></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["a"]);
    }

    #[test]
    fn given_status_notification_with_trailing_text_when_read_then_the_id_is_kept() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>b1</task-id><status>completed</status><summary>done</summary></task-notification>\nNote: followed by text"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["b1"]);
    }

    #[test]
    fn given_system_notification_frame_before_blocks_when_read_then_the_id_is_kept() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "[SYSTEM NOTIFICATION - NOT USER INPUT]\n<task-notification><task-id>b1</task-id><status>completed</status><summary>done</summary></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.signal, Some(Signal::OwnTurn));
        assert!(report.task.is_none());
        assert_eq!(report.background_ended_ids, ["b1"]);
    }

    #[test]
    fn given_two_quoted_notifications_before_prose_when_read_then_only_the_outer_id_counts() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>a</task-id><status>completed</status><summary>a</summary><result>quotes <task-notification><task-id>b1</task-id><status>completed</status></task-notification><task-notification><task-id>b2</task-id><status>completed</status></task-notification> then prose</result></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["a"]);
    }

    #[test]
    fn given_quoted_notification_before_prose_and_real_block_when_read_then_both_real_ids_count() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>a</task-id><status>completed</status><summary>a</summary><result>quotes <task-notification><task-id>b1</task-id><status>completed</status></task-notification> then prose</result></task-notification><task-notification><task-id>c</task-id><status>completed</status><summary>c</summary></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["a", "c"]);
    }

    #[test]
    fn given_closing_notification_tags_in_result_when_read_then_only_the_outer_id_counts() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>a</task-id><status>completed</status><summary>a</summary><result>quotes </result></task-notification><task-notification><task-id>b</task-id><status>completed</status></task-notification></result></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["a"]);
    }

    #[test]
    fn given_literal_result_tag_in_result_when_read_then_later_notifications_still_count() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>a</task-id><status>completed</status><summary>a</summary><result>literal <result> tag</result></task-notification><task-notification><task-id>b</task-id><status>completed</status><summary>b</summary></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["a", "b"]);
    }

    #[test]
    fn given_notification_quoted_inside_result_when_read_then_the_outer_id_only_counts() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>a</task-id><status>completed</status><summary>a</summary><result></task-notification><task-notification><task-id>b</task-id><status>completed</status></task-notification></result></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["a"]);
    }

    #[test]
    fn given_child_stop_listing_running_work_when_read_then_its_ids_are_kept() {
        // Given
        let payload = json!({
            "hook_event_name": "SubagentStop",
            "agent_id": "a1",
            "background_tasks": [{"id": "s1", "type": "shell", "status": "running"}]
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ids, ["s1"]);
    }

    #[test]
    fn given_many_statusless_notifications_and_trailing_text_when_read_then_none_become_ended() {
        // Given
        let prompt = format!("{} trailing", "<task-notification><task-id>x</task-id></task-notification>".repeat(40));

        // When
        let ids = notification_tasks(&prompt);

        // Then
        assert!(ids.is_empty());
    }

    #[test]
    fn given_prompt_without_notifications_when_shortened_then_the_ids_field_is_empty_and_present() {
        // Given
        let payload = json!({"hook_event_name": "UserPromptSubmit", "prompt": "hello"});

        // When
        let short = shorten(&payload);

        // Then
        assert_eq!(short.get("background_ended_ids"), Some(&json!([])));
    }

    #[test]
    fn given_two_claude_notifications_when_read_then_both_ids_are_kept() {
        // Given
        let payload = json!({
            "hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>a</task-id><status>completed</status><summary>a done</summary></task-notification><task-notification><task-id>b</task-id><status>failed</status><summary>b done</summary></task-notification>"
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_ended_ids, ["a", "b"]);
    }

    #[rstest]
    #[case::monitor_event(
        "<task-notification><task-id>m1</task-id><summary>Monitor event: x</summary></task-notification>"
    )]
    #[case::status_after_summary(
        "<task-notification><task-id>m1</task-id><summary>done</summary><status>completed</status></task-notification>"
    )]
    fn given_claude_notification_without_status_before_summary_when_read_then_it_has_not_ended(#[case] prompt: &str) {
        // Given
        let payload = json!({"hook_event_name": "UserPromptSubmit", "prompt": prompt});

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert!(!report.background_ended);
        assert!(report.background_ended_ids.is_empty());
    }

    #[rstest]
    #[case::final_status(json!({"status": "completed", "task_id": "b1"}), Some("b1"))]
    #[case::nested_final_status(json!({"task": {"status": "failed", "task_id": "b1"}}), Some("b1"))]
    #[case::still_running(json!({"status": "running", "task_id": "b1"}), None)]
    fn given_claude_task_output_response_when_read_then_only_a_final_status_names_the_task(
        #[case] response: Value,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let payload = json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "TaskOutput",
            "tool_input": {"task_id": "b1"},
            "tool_response": response
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_stopped_id.as_deref(), expected);
    }

    #[test]
    fn given_claude_task_stop_response_when_read_then_it_names_the_stopped_task() {
        // Given
        let payload = json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "TaskStop",
            "tool_response": {"task_id": "b1"}
        });

        // When
        let report = read_hook(AgentKind::Claude, &shorten(&payload)).unwrap();

        // Then
        assert_eq!(report.background_stopped_id.as_deref(), Some("b1"));
    }

    #[test]
    fn given_grok_stop_with_only_a_subagent_when_read_then_it_says_the_wait_is_on_subagents() {
        // Given
        let payload = json!({"hookEventName": "stop", "sessionId": "c1", "backgroundTasks": [
            {"id": "a1", "type": "subagent", "status": "running"}
        ]});
        let shell = json!({"hookEventName": "stop", "sessionId": "c1", "backgroundTasks": [
            {"id": "b1", "type": "shell", "status": "running"}
        ]});

        // When
        let subagent = read_hook(AgentKind::Grok, &payload).unwrap();
        let shell = read_hook(AgentKind::Grok, &shell).unwrap();

        // Then
        assert_eq!((subagent.background_subagents_only, shell.background_subagents_only), (true, false));
    }

    #[test]
    fn given_grok_when_a_subagent_has_ended_or_shares_the_conversation_then_events_neither_revive_nor_replace_it() {
        // Given
        let mut crew = Crew::default();
        let start = |id: &str| CrewEvent::Started { id: id.into(), kind: None, by: None, task: None };
        [start("a1"), CrewEvent::Ended { id: "a1".into() }, start("c1")].into_iter().for_each(|event| {
            crew.apply(event, 0);
        });
        let origin = Origin { conversation: Some("c1"), crew: Some(&crew) };
        let event = |name: &str, session: &str| json!({"hookEventName": name, "sessionId": session});

        // When
        let late = super::read_hook(AgentKind::Grok, &event("post_tool_use", "a1"), origin).unwrap();
        let own = super::read_hook(AgentKind::Grok, &event("stop", "c1"), origin).unwrap();
        let mut again = event("subagent_start", "a1");
        again["subagentType"] = json!("explore");
        let named = super::read_hook(AgentKind::Grok, &again, origin).unwrap();
        crew.apply(CrewEvent::Ended { id: "c1".into() }, 0);
        let origin = Origin { conversation: Some("c1"), crew: Some(&crew) };
        let after = super::read_hook(AgentKind::Grok, &event("stop", "c1"), origin).unwrap();

        // Then
        assert_eq!((late.crew, late.signal), (None, Some(Signal::ChildWorking)));
        assert_eq!(own.signal, Some(Signal::Unlisted { outcome: Outcome::Completed }));
        assert!(named.crew.is_some(), "it has begun again");
        assert!(after.crew.is_some(), "the turn of the agent has ended");
    }

    #[test]
    fn given_permission_grok_asks_for_when_its_tool_goes_on_then_it_is_answered() {
        // Given
        let ask = json!({"hookEventName": "notification", "notificationType": "permission_prompt", "sessionId": "c1", "message": "allow it?"});
        let done = json!({"hookEventName": "post_tool_use", "sessionId": "c1", "toolName": "bash"});
        let mut status = Status::found(0);

        // When
        let activities = [ask, done].map(|event| {
            let report = read_hook(AgentKind::Grok, &shorten(&event)).unwrap();
            status.apply_call(report.signal.unwrap(), &report.call, Source::Hook, 1);
            status.activity
        });

        // Then
        assert_eq!(activities, [Activity::NeedsYou(Need::Permission), Activity::Working]);
    }

    /// Copilot says that somebody has to allow something, but not what. Enter would answer it.
    #[rstest]
    #[case::other_tool(&[("make", "PermissionRequest"), ("", "Notification"), ("ls", "PostToolUse")], true)]
    #[case::other_tool_that_may_have_asked(
        &[("ls", "PermissionRequest"), ("make", "PermissionRequest"), ("", "Notification"), ("ls", "PostToolUse")], true)]
    #[case::other_request(
        &[("make", "PermissionRequest"), ("", "Notification"), ("make", "PermissionRequest")], true)]
    #[case::the_tool(&[("make", "PermissionRequest"), ("", "Notification"), ("make", "PostToolUse")], false)]
    #[case::the_tool_after_one_that_was_done(
        &[("ls", "PermissionRequest"), ("ls", "PostToolUse"), ("make", "PermissionRequest"), ("", "Notification"), ("make", "PostToolUse")], false)]
    #[case::refused(&[("make", "PermissionRequest"), ("", "Notification"), ("make", "PostToolUseFailure")], false)]
    #[case::unknown_tool(&[("", "Notification"), ("ls", "PostToolUse")], true)]
    #[case::tool_without_a_request(
        &[("ls", "PreToolUse"), ("ls", "PermissionRequest"), ("read", "PreToolUse"), ("", "Notification"), ("ls", "PostToolUse")], true)]
    #[case::tool_without_a_request_that_is_done(
        &[("read", "PreToolUse"), ("", "Notification"), ("read", "PostToolUse")], false)]
    #[case::one_of_two_that_are_alike(
        &[("make", "PreToolUse"), ("make", "PreToolUse"), ("", "Notification"), ("make", "PostToolUse")], true)]
    #[case::both_that_are_alike(
        &[("make", "PreToolUse"), ("make", "PreToolUse"), ("", "Notification"), ("make", "PostToolUse"), ("make", "PostToolUse")], false)]
    #[case::one_call_told_twice(
        &[("make", "PreToolUse"), ("make", "PermissionRequest"), ("", "Notification"), ("make", "PostToolUse")], false)]
    #[case::error_it_gets_over(&[("make", "PermissionRequest"), ("", "Notification"), ("", "ErrorOccurred")], true)]
    #[case::left_over_from_another_turn(
        &[("ls", "PreToolUse"), ("", "UserPromptSubmit"), ("make", "PreToolUse"), ("", "Notification"), ("make", "PostToolUse")], false)]
    #[case::left_over_from_another_session(
        &[("ls", "PreToolUse"), ("", "SessionStart"), ("make", "PreToolUse"), ("", "Notification"), ("make", "PostToolUse")], false)]
    #[case::end_of_the_turn(&[("make", "PermissionRequest"), ("", "Notification"), ("", "Stop")], false)]
    #[case::allowed_in_an_earlier_turn(
        &[("ls", "PermissionRequest"), ("", "Stop"), ("make", "PermissionRequest"), ("", "Notification"), ("make", "PostToolUse")], false)]
    fn given_permission_that_copilot_asks_for_when_events_follow_then_only_its_own_tool_or_the_turn_ends_it(
        #[case] events: &[(&str, &str)],
        #[case] is_open: bool,
    ) {
        // Given
        let event = |(command, name): &(&str, &str)| {
            let tool = (!command.is_empty()).then_some("bash");
            let input = tool.map(|_| json!({"command": command}));
            json!({"hook_event_name": name, "tool_name": tool, "tool_input": input, "notification_type": "permission_prompt", "recoverable": true})
        };
        let reports = events.iter().map(|it| read_hook(AgentKind::Copilot, &shorten(&event(it))).unwrap());
        let mut status = Status::found(0);

        // When
        reports.for_each(|report| {
            report.signal.map(|signal| status.apply_call(signal, &report.call, Source::Hook, 1));
        });

        // Then
        assert_eq!(status.activity == Activity::NeedsYou(Need::Permission), is_open);
    }

    #[rstest]
    #[case::prompt(json!({"event": "userPromptSubmitted", "sessionId": "c1", "prompt": "fix it"}), Signal::NewTurn)]
    #[case::tool(json!({"event": "PreToolUse", "tool_name": "bash"}), Signal::Requested)]
    #[case::tool_that_waits_for_a_subagent(json!({"event": "PreToolUse", "tool_name": "task"}), Signal::Working)]
    #[case::allowed_tool(json!({"event": "PermissionRequest", "tool_name": "bash"}), Signal::Pending)]
    #[case::question(json!({"event": "PermissionRequest", "tool_name": "ask_user"}), Signal::NeedsYou(Need::Question))]
    #[case::question_that_begins(json!({"event": "PreToolUse", "tool_name": "ask_user"}), Signal::NeedsYou(Need::Question))]
    #[case::permission(json!({"event": "Notification", "notification_type": "permission_prompt"}), Signal::Notified)]
    #[case::error(json!({"event": "ErrorOccurred", "recoverable": false}), Signal::Unlisted { outcome: Outcome::Failed })]
    #[case::end(json!({"event": "agentStop"}), Signal::Unlisted { outcome: Outcome::Completed })]
    fn given_event_of_copilot_when_reading_then_it_tells_what_copilot_does(
        #[case] payload: Value,
        #[case] expected: Signal,
    ) {
        // Given
        let sent = shorten(&payload);

        // When
        let report = read_hook(AgentKind::Copilot, &sent).unwrap();

        // Then
        assert_eq!(report.signal, Some(expected));
    }

    #[test]
    fn given_events_of_one_call_when_reading_then_they_can_be_told_from_others_without_keeping_the_input() {
        // Given
        let event = |name: &str, id: Option<&str>, command: &str| json!({"hook_event_name": name, "tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": command}});
        let read = |payload: &Value| read_hook(AgentKind::Claude, &shorten(payload)).unwrap().call;

        // When
        let asked = read(&event("PermissionRequest", None, "make"));
        let own = read(&event("PostToolUse", Some("t1"), "make"));
        let other = read(&event("PostToolUse", Some("t2"), "ls"));

        // Then
        assert_eq!((asked.id, own.id.as_deref()), (None, Some("t1")));
        assert!(asked.input.is_some() && asked.input == own.input && asked.input != other.input);
    }

    #[test]
    fn given_event_of_a_subagent_when_reading_then_its_conversation_is_not_the_one_of_the_agent() {
        // Given
        let event = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "session_id": "c2", "agent_id": "a"});

        // When
        let report = read_hook(AgentKind::Codex, &event).unwrap();

        // Then
        assert_eq!(report.conversation, None);
    }

    #[rstest]
    #[case::dialog_and_a_tool_without_an_id(
        json!({"event": "ui_prompt_start"}), json!({"event": "tool_execution_end", "tool_name": "bash"}), true)]
    #[case::dialog_and_its_end(json!({"event": "ui_prompt_start"}), json!({"event": "ui_prompt_end"}), false)]
    #[case::server_and_a_tool(
        json!({"event": "Elicitation"}), json!({"event": "PostToolUse", "tool_name": "Bash", "tool_use_id": "t1"}), true)]
    #[case::server_and_the_end_of_all_tools(json!({"event": "Elicitation"}), json!({"event": "PostToolBatch"}), true)]
    #[case::tool_and_the_end_of_all_tools(
        json!({"event": "PermissionRequest", "tool_name": "x", "tool_input": {"id": 1}}),
        json!({"event": "PostToolBatch"}), false)]
    #[case::server_and_its_answer(json!({"event": "Elicitation"}), json!({"event": "ElicitationResult"}), false)]
    #[case::other_tool_with_the_same_input(
        json!({"event": "PermissionRequest", "tool_name": "delete", "tool_input": {"id": 1}}),
        json!({"event": "PostToolUse", "tool_name": "get", "tool_input": {"id": 1}, "tool_use_id": "t1"}), true)]
    #[case::the_tool_that_asked(
        json!({"event": "PermissionRequest", "tool_name": "delete", "tool_input": {"id": 1}}),
        json!({"event": "PostToolUse", "tool_name": "delete", "tool_input": {"id": 1}, "tool_use_id": "t1"}), false)]
    #[case::question_that_names_nothing(
        json!({"event": "PermissionRequest"}), json!({"event": "PostToolUse", "tool_name": "Bash"}), false)]
    fn given_open_question_when_an_event_follows_then_only_its_own_call_ends_it(
        #[case] asks: Value,
        #[case] follows: Value,
        #[case] is_open: bool,
    ) {
        // Given
        let read = |payload: &Value| read_hook(AgentKind::Pi, &shorten(payload)).unwrap();
        let (asks, follows) = (read(&asks), read(&follows));
        let mut status = Status::found(0);
        status.apply_call(asks.signal.unwrap(), &asks.call, Source::Hook, 1);

        // When
        status.apply_call(follows.signal.unwrap(), &follows.call, Source::Hook, 2);

        // Then
        assert_eq!(matches!(status.activity, Activity::NeedsYou(_)), is_open);
    }

    #[rstest]
    #[case::limit(json!({"hook_event_name": "StopFailure", "error": "rate_limit"}), true)]
    #[case::other_failure(json!({"hook_event_name": "StopFailure", "error": "server_error"}), false)]
    #[case::of_a_subagent(json!({"hook_event_name": "StopFailure", "error": "rate_limit", "agent_id": "a"}), false)]
    #[case::end_of_a_turn(json!({"hook_event_name": "Stop", "error": "rate_limit"}), false)]
    fn given_end_of_a_turn_when_a_limit_was_the_reason_then_it_is_noticed(
        #[case] payload: Value,
        #[case] expected: bool,
    ) {
        // Given
        let told = shorten(&payload);

        // When
        let report = read_hook(AgentKind::Claude, &told).unwrap();

        // Then
        assert_eq!(report.is_limited, expected);
    }

    #[rstest]
    #[case::started(
        AgentKind::Claude,
        json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "t1"}),
        Some(Signal::Working),
        Some(ToolChange::Started)
    )]
    #[case::finished(
        AgentKind::Claude,
        json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "t1"}),
        Some(Signal::Working),
        Some(ToolChange::Finished)
    )]
    #[case::failed(
        AgentKind::Claude,
        json!({"hook_event_name": "PostToolUseFailure", "tool_name": "Bash", "tool_use_id": "t1"}),
        Some(Signal::Working),
        Some(ToolChange::Finished)
    )]
    #[case::copilot_request(
        AgentKind::Copilot,
        json!({"event": "PermissionRequest", "tool_name": "bash"}),
        Some(Signal::Pending),
        Some(ToolChange::StartedIfMissing)
    )]
    #[case::prompt(AgentKind::Claude, json!({"hook_event_name": "UserPromptSubmit", "prompt": "go"}), Some(Signal::NewTurn), None)]
    fn given_hook_of_a_tool_when_reading_then_it_tells_which_tool_changed(
        #[case] kind: AgentKind,
        #[case] payload: Value,
        #[case] signal: Option<Signal>,
        #[case] change: Option<ToolChange>,
    ) {
        // Given
        let payload = payload;

        // When
        let report = read_hook(kind, &payload);

        // Then
        assert_eq!(report.map(|report| (report.signal, report.tool)), Some((signal, change)));
    }

    #[test]
    fn given_heartbeat_when_reading_then_it_is_only_a_sign_of_life() {
        // Given
        let payload = json!({"event": "heartbeat", "session_id": "c1"});

        // When
        let report = read_hook(AgentKind::Opencode, &payload);

        // Then
        let report = report.unwrap();
        assert_eq!(
            (report.signal, report.task, report.conversation.as_deref()),
            (Some(Signal::Alive), None, Some("c1"))
        );
    }
}
