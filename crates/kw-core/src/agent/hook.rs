//! Reads what an agent reports through its hooks.
//! Event meaning from Orca `src/shared/agent-hook-listener/providers/`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use serde_json::Value;

use super::{AgentKind, Call, Need, Outcome, Signal};

const TASK_CHARS: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookReport {
    pub conversation: Option<String>,
    pub cwd: Option<PathBuf>,
    /// Beginning of a new prompt.
    pub task: Option<String>,
    /// None when the event says nothing about what the agent is doing.
    pub signal: Option<Signal>,
    /// What the event is about.
    pub call: Call,
}

/// `PreToolUse`, `pre_tool_use` and `preToolUse` are the same event of different agents.
fn plain(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

fn text<'a>(payload: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| payload.get(name)?.as_str()).filter(|value| !value.is_empty())
}

fn asks_the_user(tool: &str) -> bool {
    matches!(plain(tool).as_str(), "askuserquestion" | "requestuserinput" | "askuser" | "question")
}

/// Work that goes on after the agent has answered.
fn has_background_work(payload: &Value) -> bool {
    let tasks = payload.get("background_tasks").or_else(|| payload.get("backgroundTasks"));
    let running = |task: &Value| text(task, &["status"]).is_none_or(|status| plain(status) == "running");
    tasks.and_then(Value::as_array).is_some_and(|tasks| tasks.iter().any(running))
}

/// First line of a prompt the user wrote. Agents also put their own messages there.
fn task(prompt: &str) -> Option<String> {
    let line = prompt.lines().map(str::trim).find(|line| !line.is_empty())?;
    let own = line.starts_with('<');
    (!own).then(|| line.chars().filter(|c| !c.is_control()).take(TASK_CHARS).collect())
}

fn topic(payload: &Value) -> String {
    plain(text(payload, &["notification_type", "notificationType"]).unwrap_or_default())
}

fn notification(kind: AgentKind, payload: &Value) -> Option<Signal> {
    let message = text(payload, &["message"]).unwrap_or_default().to_lowercase();
    match topic(payload).as_str() {
        "elicitationdialog" => Some(Signal::NeedsYou(Need::Question)),
        _ if kind != AgentKind::Grok => None,
        "idleprompt" => Some(Signal::Finished { outcome: Outcome::Completed, background: false }),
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
    let finished = |outcome| Some(Signal::Finished { outcome, background: has_background_work(payload) });
    let working = || Some(if child { Signal::ChildWorking } else { Signal::Working });
    match event {
        // Some of these are the only event at the end of a subagent. When it does not list what still runs, something may.
        // Orca: `claude-events.ts` and `codex-events.ts`, where children never decide about the turn.
        "stop" | "stopfailure" | "stopcancelled" | "interrupt" if child => {
            let lists_all = payload.get("background_tasks").or_else(|| payload.get("backgroundTasks")).is_some();
            Some(Signal::ChildFinished { background: !lists_all || has_background_work(payload) })
        }
        "sessionstart" | "sessionend" if child => None,
        "userpromptsubmit" if child => Some(Signal::ChildWorking),
        // Compacting restarts the session in the middle of a turn.
        "sessionstart" => (text(payload, &["source"]) != Some("compact")).then_some(Signal::Started),
        "userpromptsubmit" | "beforeagent" | "beforeagentstart" | "agentstart" => Some(Signal::NewTurn),
        "pretooluse" | "beforetool" | "toolcall" | "toolexecutionstart" => {
            let asks = text(payload, &["tool_name", "toolName", "name"]).is_some_and(asks_the_user);
            if asks { Some(Signal::NeedsYou(Need::Question)) } else { working() }
        }
        "posttooluse" | "posttoolusefailure" | "posttoolbatch" | "aftertool" | "toolexecutionend" | "messageend"
        | "elicitationresult" | "uipromptend" => working(),
        "permissionrequest" => Some(Signal::NeedsYou(Need::Permission)),
        "elicitation" | "uipromptstart" => Some(Signal::NeedsYou(Need::Question)),
        "notification" => notification(kind, payload),
        "subagentstop" => Some(Signal::ChildFinished { background: has_background_work(payload) }),
        "stop" | "afteragent" | "agentend" if payload.get("interrupted") == Some(&Value::Bool(true)) => {
            finished(Outcome::Interrupted)
        }
        "stop" | "afteragent" | "agentend" => finished(Outcome::Completed),
        "stopfailure" => finished(Outcome::Failed),
        "stopcancelled" | "interrupt" => finished(Outcome::Interrupted),
        "postcompact" if text(payload, &["trigger"]) == Some("manual") => finished(Outcome::Completed),
        "sessionend" => Some(Signal::Ended),
        _ => None,
    }
}

/// The tool call or dialog an event is about. Not every event of a call has its id, but all have its input.
fn call(event: &str, payload: &Value) -> Call {
    // These have no id, and are over only when they say so.
    let dialog = match event {
        "elicitation" | "elicitationresult" => Some("elicitation"),
        "notification" if topic(payload) == "elicitationdialog" => Some("elicitation"),
        "uipromptstart" | "uipromptend" => Some("prompt"),
        _ => None,
    };
    Call {
        agent: text(payload, &["agent_id", "agentId"]).map(str::to_owned),
        id: dialog.or_else(|| text(payload, &["tool_use_id", "toolUseId"])).map(str::to_owned),
        tool: text(payload, &["tool_name", "toolName", "name"]).filter(|_| dialog.is_none()).map(str::to_owned),
        input: input_mark(payload),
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
    "tool_use_id",
    "toolUseId",
    "notification_type",
    "notificationType",
    "message",
    "interrupted",
];
const FIELD_CHARS: usize = 4096;

/// The payload without what tools read and wrote, which can be large and is nobody else's business.
pub fn shorten(payload: &Value) -> Value {
    let brief = |value: &Value| match value {
        Value::String(text) => Some(text.chars().take(FIELD_CHARS).collect::<String>().into()),
        Value::Bool(_) => Some(value.clone()),
        _ => None,
    };
    let fields = FIELDS.iter().filter_map(|name| Some(((*name).to_owned(), brief(payload.get(name)?)?)));
    let mut short: serde_json::Map<_, _> = fields.collect();
    if has_background_work(payload) {
        short.insert("background_tasks".into(), serde_json::json!([{ "status": "running" }]));
    }
    if let Some(mark) = input_mark(payload) {
        short.insert(INPUT_MARK.into(), mark.into());
    }
    Value::Object(short)
}

/// None when the payload is not a hook event.
pub fn read_hook(kind: AgentKind, payload: &Value) -> Option<HookReport> {
    let event = plain(text(payload, &["hook_event_name", "hookEventName", "event", "type"])?);
    let signal = signal(kind, &event, payload);
    let call = call(&event, payload);
    let prompt = text(payload, &["prompt"]).filter(|_| signal == Some(Signal::NewTurn));
    Some(HookReport {
        // A subagent can have a conversation of its own.
        conversation: text(payload, &["session_id", "sessionId"]).filter(|_| call.agent.is_none()).map(str::to_owned),
        cwd: text(payload, &["cwd", "workspaceRoot"]).filter(|dir| dir.starts_with('/')).map(PathBuf::from),
        task: prompt.and_then(task),
        signal,
        call,
    })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;
    use crate::agent::{Activity, Source, Status};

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
    #[case(AgentKind::Claude, json!({"hook_event_name": "StopFailure", "agent_id": "a"}), Some(Signal::ChildFinished { background: true }))]
    #[case(AgentKind::Codex, json!({"hook_event_name": "Stop", "agent_id": "a"}), Some(Signal::ChildFinished { background: true }))]
    #[case(AgentKind::Codex, json!({"hook_event_name": "UserPromptSubmit", "agent_id": "a", "prompt": "x"}), Some(Signal::ChildWorking))]
    #[case(AgentKind::Codex, json!({"hook_event_name": "SessionStart", "agent_id": "a"}), None)]
    #[case(AgentKind::Claude, json!({"hook_event_name": "SessionStart", "source": "compact"}), None)]
    #[case(AgentKind::Claude, json!({"hook_event_name": "PreCompact"}), None)]
    #[case(AgentKind::Codex, json!({"hook_event_name": "PreToolUse", "tool_name": "request_user_input"}), Some(Signal::NeedsYou(Need::Question)))]
    #[case(AgentKind::Codex, json!({"hook_event_name": "Interrupt"}), Some(Signal::Finished { outcome: Outcome::Interrupted, background: false }))]
    #[case(AgentKind::Grok, json!({"hookEventName": "post_tool_use"}), Some(Signal::Working))]
    #[case(AgentKind::Grok, json!({"hookEventName": "notification", "notificationType": "permission_prompt", "message": "Tool permission requested"}), None)]
    #[case(AgentKind::Grok, json!({"hookEventName": "notification", "message": "Grok needs your approval"}), Some(Signal::NeedsYou(Need::Permission)))]
    #[case(AgentKind::Gemini, json!({"hook_event_name": "AfterAgent"}), Some(DONE))]
    #[case(AgentKind::Pi, json!({"event": "agent_end", "interrupted": true}), Some(Signal::Finished { outcome: Outcome::Interrupted, background: false }))]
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

    #[test]
    fn given_payload_that_is_no_event_when_reading_then_it_is_ignored() {
        // Given
        let payloads = [json!({}), json!([1]), json!("x"), json!({"hook_event_name": 3})];

        // When
        let reports = payloads.map(|payload| read_hook(AgentKind::Claude, &payload));

        // Then
        assert_eq!(reports, [None, None, None, None]);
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
}
