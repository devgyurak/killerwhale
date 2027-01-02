//! What a subagent has written down about its work, for somebody who watches it.
//!
//! What the records mean was taken from Orca, `src/main/native-chat/transcript-decoding` and
//! `src/main/native-chat/transcript-history/opencode`. The rest was seen in what the agents write today.

use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::{AgentKind, PROGRAM, UNNAMED};
use crate::id::AgentId;
use crate::transcript::{blocks, is_injected, shortened, text, typed};

/// Words of somebody. Longer ones are cut in the middle.
const LONGEST_WORDS: usize = 20_000;
/// What came back from a tool. Source: Orca, `native-chat-tool-output.ts`.
const LONGEST_ANSWER: usize = 4000;
/// What a tool was asked.
const LONGEST_CALL: usize = 2000;
/// Source: Orca, `transcript-line-decoders-claude.ts`.
const MOST_HUNKS: usize = 40;
const MOST_LINES: usize = 400;

/// A subagent, and where its agent has written down what it does. The conversation can become known later, and it is still
/// the same subagent then.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Member {
    /// The agent that started it, or for which it was started.
    pub agent: AgentId,
    pub kind: AgentKind,
    /// The one of the agent when the subagent began.
    pub conversation: Option<String>,
    /// The agent's own id for it.
    pub id: String,
}

impl PartialEq for Member {
    fn eq(&self, other: &Self) -> bool {
        (&self.agent, &self.id) == (&other.agent, &other.id)
    }
}

impl Eq for Member {}

impl Hash for Member {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (&self.agent, &self.id).hash(state);
    }
}

/// Why nobody can watch it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unseen {
    /// It is a program of its own, and nobody knows its conversation.
    Program,
    /// This agent keeps nothing about its subagents, or not which of them it was.
    NotKept(AgentKind),
    /// It is not known in which conversation it was started.
    NoConversation,
}

impl Member {
    pub fn unseen(&self) -> Option<Unseen> {
        if self.id.starts_with(PROGRAM) {
            return Some(Unseen::Program);
        }
        let is_kept = matches!(self.kind, AgentKind::Claude | AgentKind::Codex | AgentKind::Grok | AgentKind::Opencode);
        if !is_kept || self.id.starts_with(UNNAMED) {
            return Some(Unseen::NotKept(self.kind));
        }
        (self.kind == AgentKind::Claude && self.conversation.is_none()).then_some(Unseen::NoConversation)
    }

    /// Whether what its tools have answered is written down, too.
    pub fn keeps_answers(&self) -> bool {
        self.kind != AgentKind::Grok
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Completed,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    /// Its task, or something it was told later.
    Asked(String),
    Said(String),
    Thought(String),
    Called {
        /// The answer has the same one.
        call: Option<String>,
        /// None for a command.
        tool: Option<String>,
        what: String,
    },
    Answered {
        call: Option<String>,
        text: String,
        has_failed: bool,
    },
    Changed {
        path: String,
        /// Each begins with `+`, `-`, or a space, and `@@` where others are left out.
        lines: Vec<String>,
    },
    /// The conversation was too long and was summarized.
    Summed,
    /// What came before is not shown.
    LeftOut,
    /// It is done for now. Anything that follows means that it goes on.
    Over(Ending),
}

/// How far somebody has read. Whoever reads on gives back what they got.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// Which file or database it is.
    pub source: u64,
    /// So much of it was read.
    pub at: u64,
    /// What was there just before, or how much of what follows was told already.
    pub mark: u64,
    /// When a file was written to last. For a database, what was told of its last message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<i64>,
    /// How long a file was then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

/// A part of what a subagent has written down.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Story {
    pub entries: Vec<Entry>,
    /// None while nothing was found.
    pub place: Option<Place>,
    /// Something else is there now, so what was read before does not count any more.
    pub is_anew: bool,
    /// There is more to read right now.
    pub has_more: bool,
    /// What its agent has noted about its end. Only when somebody asked for it.
    pub ending: Option<Ending>,
}

/// Without the empty lines around it. What the first line begins with stays, as in code.
fn words(text: &str) -> Option<String> {
    let text = text.trim_end();
    let first = text.find(|letter: char| !letter.is_whitespace())?;
    let begin = text[..first].rfind('\n').map_or(0, |at| at + 1);
    Some(shortened(&text[begin..], LONGEST_WORDS))
}

fn said(text: &str) -> Option<Entry> {
    words(text).map(Entry::Said)
}

fn thought(text: &str) -> Option<Entry> {
    words(text).map(Entry::Thought)
}

fn task(text: &str) -> Option<Entry> {
    words(text.trim()).map(Entry::Asked)
}

fn asked(text: &str) -> Option<Entry> {
    // What the agent program puts before the words of the user does not make them its own.
    let text = typed(text);
    if is_injected(text) { None } else { task(text) }
}

fn answered(call: Option<&str>, text: &str, has_failed: bool) -> Entry {
    Entry::Answered {
        call: call.map(str::to_owned),
        text: shortened(text.trim_matches(['\n', '\r']), LONGEST_ANSWER),
        has_failed,
    }
}

/// A command is a text or a list of words.
fn command(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    let words: Vec<_> = value.as_array()?.iter().filter_map(Value::as_str).collect();
    // What a shell is told to run is what matters.
    let is_shell = words.len() == 3 && matches!(words[1], "-c" | "-lc" | "-ic" | "-ilc");
    (!words.is_empty()).then(|| if is_shell { words[2].to_owned() } else { words.join(" ") })
}

fn called(call: Option<&str>, name: &str, input: &Value) -> Entry {
    // Codex and Grok write it as text.
    let read = input.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok());
    let input = read.as_ref().unwrap_or(input);
    let call = call.map(str::to_owned);
    if let Some(command) = ["command", "cmd"].iter().find_map(|key| command(input.get(key)?)) {
        return Entry::Called { call, tool: None, what: shortened(command.trim(), LONGEST_CALL) };
    }
    const TELLING: [&str; 12] = [
        "file_path",
        "filePath",
        "path",
        "target_file",
        "notebook_path",
        "pattern",
        "query",
        "url",
        "description",
        "message",
        "name",
        "prompt",
    ];
    let telling = TELLING.iter().find_map(|key| text(input, &format!("/{key}")));
    let place = text(input, "/path").filter(|_| text(input, "/pattern").is_some());
    let what = match (text(input, "/pattern"), place, telling) {
        (Some(pattern), Some(place), _) => format!("{pattern} {place}"),
        (_, _, Some(telling)) => telling.to_owned(),
        _ => match input {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            Value::Object(fields) if fields.is_empty() => String::new(),
            other => other.to_string(),
        },
    };
    Entry::Called { call, tool: Some(name.to_owned()), what: shortened(what.trim(), LONGEST_CALL) }
}

/// A list of hunks as Claude Code and others write it.
fn hunks(path: Option<&str>, hunks: &Value) -> Option<Entry> {
    let mut lines = Vec::new();
    for hunk in hunks.as_array()?.iter().take(MOST_HUNKS) {
        let own = hunk.get("lines").and_then(Value::as_array)?;
        lines.push(format!("@@ {} @@", hunk.get("newStart").and_then(Value::as_u64).unwrap_or_default()));
        lines.extend(own.iter().take(MOST_LINES).filter_map(Value::as_str).map(str::to_owned));
    }
    (!lines.is_empty()).then(|| Entry::Changed { path: path.unwrap_or_default().to_owned(), lines })
}

fn cut(mut lines: Vec<String>) -> Vec<String> {
    if lines.len() > MOST_LINES {
        lines.truncate(MOST_LINES);
        lines.push("@@".to_owned());
    }
    lines
}

/// The lines of a file that is new, or that is gone.
fn all_lines(sign: char, content: &str) -> Vec<String> {
    cut(content.lines().take(MOST_LINES + 1).map(|line| format!("{sign}{line}")).collect())
}

/// A patch as git writes it, without what comes before its first hunk.
fn unified(patch: &str) -> Vec<String> {
    let lines = patch.lines().skip_while(|line| !line.starts_with("@@"));
    cut(lines.take(MOST_LINES + 1).map(str::to_owned).collect())
}

/// What `apply_patch` gets.
fn begin_patch(patch: &str) -> Vec<Entry> {
    let mut files: Vec<(String, Vec<String>)> = Vec::new();
    for line in patch.lines() {
        let begins = ["*** Update File: ", "*** Add File: ", "*** Delete File: "];
        if let Some(path) = begins.iter().find_map(|begin| line.strip_prefix(begin)) {
            files.push((path.trim().to_owned(), Vec::new()));
        } else if let (false, Some((_, lines))) = (line.starts_with("*** "), files.last_mut()) {
            lines.push(line.to_owned());
        }
    }
    files.into_iter().take(MOST_HUNKS).map(|(path, lines)| Entry::Changed { path, lines: cut(lines) }).collect()
}

/// Reads the records of one subagent. Each means the same, whatever was read before it, so that anybody can begin anywhere.
#[derive(Debug, Clone, Copy)]
pub struct Teller {
    kind: AgentKind,
    /// Codex has written its records in two ways. The first one of a file tells which.
    is_paginated: bool,
    /// A subagent of Claude Code that goes on with what its agent knows. Its file begins with the last turn of the agent.
    is_fork: bool,
}

impl Teller {
    /// `first` is the record at the beginning of the file.
    pub fn new(kind: AgentKind, first: Option<&Value>) -> Self {
        let mode = first.and_then(|first| text(first, "/payload/history_mode"));
        let is_fork = first.and_then(|first| text(first, "/type")) == Some("fork-context-ref");
        Self { kind, is_paginated: mode == Some("paginated"), is_fork }
    }

    /// Does the file begin with something that others have done?
    pub fn is_fork(&self) -> bool {
        self.is_fork
    }

    /// Records that nobody knows are left out: agents add new ones all the time.
    pub fn read(&self, record: &Value) -> Vec<Entry> {
        match self.kind {
            AgentKind::Claude => match fork_task(record).filter(|_| self.is_fork) {
                Some(task) => vec![task],
                None => claude(record),
            },
            AgentKind::Codex => self.codex(record),
            AgentKind::Grok => grok(record),
            _ => Vec::new(),
        }
    }

    /// The same for the first record of a file. That is the task, and the agent that has written it may begin it as programs
    /// begin what they add by themselves.
    pub fn begin(&self, record: &Value) -> Vec<Entry> {
        let told = self.read(record);
        if !told.is_empty() || self.kind != AgentKind::Claude || text(record, "/type") != Some("user") {
            return told;
        }
        let words_of = |content| task(typed(&blocks(content, &["text"])));
        claude_words(record).and_then(|content| words_of(Some(content))).into_iter().collect()
    }

    fn codex(&self, record: &Value) -> Vec<Entry> {
        let Some(payload) = record.get("payload") else { return Vec::new() };
        let call = text(payload, "/call_id");
        let one = |entry: Option<Entry>| entry.into_iter().collect();
        match (text(record, "/type").unwrap_or_default(), text(payload, "/type").unwrap_or_default()) {
            ("event_msg", "task_complete") => vec![Entry::Over(Ending::Completed)],
            ("event_msg", "turn_aborted") => vec![Entry::Over(Ending::Stopped)],
            ("event_msg" | "compacted", "context_compacted") => vec![Entry::Summed],
            ("event_msg", "item_completed") if self.is_paginated => codex_item(&payload["item"]),
            ("event_msg", "user_message") if !self.is_paginated => one(text(payload, "/message").and_then(asked)),
            ("event_msg", "agent_message") if !self.is_paginated => one(text(payload, "/message").and_then(said)),
            // Its task, and what other agents tell it.
            ("response_item", "agent_message") => {
                one(task(typed(&blocks(payload.get("content"), &["text", "input_text"]))))
            }
            ("response_item", "reasoning") if !self.is_paginated => {
                one(thought(&blocks(payload.get("summary"), &["summary_text", "text"])))
            }
            ("response_item", "custom_tool_call" | "function_call")
                if text(payload, "/name") == Some("apply_patch") && !self.is_paginated =>
            {
                let input = payload.get("input").or_else(|| payload.get("arguments")).unwrap_or(&Value::Null);
                let read = input.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok());
                let patch = read.as_ref().and_then(|read| text(read, "/input")).or_else(|| input.as_str());
                begin_patch(patch.unwrap_or_default())
            }
            // With pages, whatever that runs has an item of its own, which also tells how it went.
            ("response_item", "custom_tool_call" | "custom_tool_call_output") if self.is_paginated => Vec::new(),
            ("response_item", "function_call" | "custom_tool_call" | "local_shell_call") => {
                let input = ["arguments", "input", "action"].iter().find_map(|key| payload.get(key));
                let name = text(payload, "/name").unwrap_or("shell");
                vec![called(call, name, input.unwrap_or(&Value::Null))]
            }
            ("response_item", "function_call_output" | "custom_tool_call_output") => {
                vec![codex_answer(call, payload.get("output").unwrap_or(&Value::Null))]
            }
            _ => Vec::new(),
        }
    }
}

/// The output is a text, a list of texts, or a text that holds both the output and how it ended.
fn codex_answer(call: Option<&str>, output: &Value) -> Entry {
    let read = output.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()).filter(Value::is_object);
    let whole = read.as_ref().unwrap_or(output);
    let inner = whole.get("content").or_else(|| whole.get("output"));
    let words = match inner {
        Some(inner) => blocks(Some(inner), &["text", "input_text", "output_text"]),
        None if whole.is_object() => whole.to_string(),
        None => blocks(Some(whole), &["text", "input_text", "output_text"]),
    };
    let code = whole.pointer("/metadata/exit_code").and_then(Value::as_i64);
    let has_failed = whole.get("success") == Some(&Value::Bool(false)) || code.is_some_and(|code| code != 0);
    answered(call, &words, has_failed)
}

fn codex_item(item: &Value) -> Vec<Entry> {
    let words = || blocks(item.get("content"), &["text", "Text", "input_text", "output_text"]);
    let id = text(item, "/id");
    match text(item, "/type").unwrap_or_default() {
        "UserMessage" => asked(&words()).into_iter().collect(),
        "AgentMessage" => said(&words()).into_iter().collect(),
        "Reasoning" => {
            // A text, or a part with one in it.
            let words = |name: &str| {
                let parts = item.get(name).and_then(Value::as_array).into_iter().flatten();
                let parts: Vec<_> = parts.filter_map(|part| part.as_str().or_else(|| text(part, "/text"))).collect();
                thought(&parts.join("\n"))
            };
            words("summary_text").or_else(|| words("raw_content")).into_iter().collect()
        }
        "ContextCompaction" => vec![Entry::Summed],
        "CommandExecution" => {
            let code = item.get("exit_code").and_then(Value::as_i64);
            let has_failed = code.is_some_and(|code| code != 0) || text(item, "/status") == Some("failed");
            let output = text(item, "/aggregated_output").unwrap_or_default();
            vec![called(id, "shell", item), answered(id, output, has_failed)]
        }
        "FileChange" => {
            let changes = item.get("changes").and_then(Value::as_object).into_iter().flatten();
            let change = |(path, change): (&String, &Value)| {
                let content = text(change, "/content").unwrap_or_default();
                let lines = match text(change, "/type") {
                    Some("add") => all_lines('+', content),
                    Some("delete") => all_lines('-', content),
                    _ => unified(text(change, "/unified_diff").unwrap_or_default()),
                };
                Entry::Changed { path: path.clone(), lines }
            };
            changes.take(MOST_HUNKS).map(change).collect()
        }
        _ => Vec::new(),
    }
}

/// With this tool a subagent gives its last words to its agent, and then it is over. What the tool answers comes after that.
const HAND_BACK: &str = "SubagentHandback";

/// What a fork was asked to do. It stands beside the answers to the calls of its agent, behind words of Claude Code.
fn fork_task(record: &Value) -> Option<Entry> {
    let words_of = blocks(record.pointer("/message/content").filter(|_| record["type"] == "user"), &["text"]);
    let (_, words) = words_of.trim_start().strip_prefix("<fork-boilerplate>")?.split_once("</fork-boilerplate>")?;
    let words = words.trim_start();
    task(words.strip_prefix("Your directive:").unwrap_or(words))
}

fn is_set(record: &Value, name: &str) -> bool {
    record.get(name).and_then(Value::as_bool) == Some(true)
}

/// Source: Orca, `claude-synthetic-message.ts`.
fn is_claude_error(record: &Value) -> bool {
    let is_told = |name: &&str| match record.get(name) {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::String(words)) => !words.trim().is_empty(),
        Some(_) => true,
    };
    [
        "isApiErrorMessage",
        "is_api_error_message",
        "error",
        "apiError",
        "api_error",
        "apiErrorStatus",
        "api_error_status",
    ]
    .iter()
    .any(is_told)
}

/// Claude Code closes a turn that nobody has answered with words of its own, which are no part of the conversation.
fn is_claude_repair(record: &Value) -> bool {
    let message = &record["message"];
    let is_absent = |value: Option<&Value>| value.is_none_or(Value::is_null);
    let is_stop = matches!(text(message, "/stop_reason"), Some("stop_sequence" | "end_turn"))
        || is_absent(message.get("stop_reason"));
    let has_sequence = !is_absent(message.get("stop_sequence")) && message["stop_sequence"] != "";
    let is_command = text(record, "/subtype") == Some("local_command")
        || ["local_command_source", "local_command_run", "commandRun"].iter().any(|name| !is_absent(record.get(name)));
    let has_cost = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens"]
        .iter()
        .any(|name| {
            let tokens = message.pointer("/usage").and_then(|usage| usage.get(name));
            !is_absent(tokens) && tokens.and_then(Value::as_f64) != Some(0.0)
        });
    if text(message, "/model") != Some("<synthetic>") || !is_stop || has_sequence || is_command || has_cost {
        return false;
    }
    let words = blocks(message.get("content"), &["text"]);
    !is_claude_error(record)
        && (words.trim() == "No response requested."
            || record.get("closesQuietTurn") == Some(&Value::Bool(true)) && words.trim().is_empty())
}

/// The content of a message of the user, unless Claude Code says that it has added it by itself.
fn claude_words(record: &Value) -> Option<&Value> {
    let is_own = ["isMeta", "isSynthetic", "isCompactSummary"].iter().any(|name| is_set(record, name));
    record.pointer("/message/content").filter(|_| !is_own)
}

fn claude(record: &Value) -> Vec<Entry> {
    let message = &record["message"];
    let content = message.get("content");
    match text(record, "/type").unwrap_or_default() {
        "system" if text(record, "/subtype") == Some("compact_boundary") => vec![Entry::Summed],
        "user" => {
            let is_interrupted = text(record, "/interruptedMessageId").is_some()
                || blocks(content, &["text"]).trim_start().starts_with("[Request interrupted");
            if is_interrupted {
                return vec![Entry::Over(Ending::Stopped)];
            }
            let parts = content.and_then(Value::as_array);
            let results = parts.into_iter().flatten().filter(|part| part["type"] == "tool_result");
            let results: Vec<_> = results.collect();
            if results.is_empty() {
                return asked(&blocks(claude_words(record), &["text"])).into_iter().collect();
            }
            claude_answers(&results, &record["toolUseResult"])
        }
        "attachment" => {
            let attachment = &record["attachment"];
            let is_prompt = attachment["type"] == "queued_command"
                && match text(attachment, "/origin/kind") {
                    // What its agent tells it while it works.
                    Some("coordinator") => true,
                    Some("human") | None => attachment["commandMode"] == "prompt",
                    Some(_) => false,
                };
            asked(&blocks(attachment.get("prompt").filter(|_| is_prompt), &["text"])).into_iter().collect()
        }
        "assistant" if is_claude_repair(record) => Vec::new(),
        "assistant" => {
            let has_failed = is_claude_error(record);
            let part = |part: &Value| match text(part, "/type").unwrap_or_default() {
                "text" => text(part, "/text").and_then(said),
                "thinking" => text(part, "/thinking").and_then(thought),
                "tool_use" if text(part, "/name") == Some(HAND_BACK) => text(part, "/input/message").and_then(said),
                "tool_use" | "server_tool_use" => {
                    Some(called(text(part, "/id"), text(part, "/name").unwrap_or("tool"), &part["input"]))
                }
                _ => None,
            };
            let mut entries: Vec<_> = match content {
                Some(Value::String(words)) => said(words).into_iter().collect(),
                _ => content.and_then(Value::as_array).into_iter().flatten().filter_map(part).collect(),
            };
            let is_last = match message.get("stop_reason").filter(|reason| !reason.is_null()) {
                Some(reason) => {
                    matches!(reason.as_str(), Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal"))
                }
                // Older ones do not say it.
                None => entries.iter().any(|entry| matches!(entry, Entry::Said(_))),
            };
            let parts = content.and_then(Value::as_array).into_iter().flatten();
            // One that calls something goes on, whatever it says about its end.
            let has_called = parts.clone().any(|part| text(part, "/type") == Some("tool_use"));
            let is_handed_back = parts.clone().filter_map(|part| text(part, "/name")).any(|name| name == HAND_BACK);
            // Most thoughts are written down without their text.
            let has_thought = parts.filter_map(|part| text(part, "/type")).any(|kind| kind == "thinking");
            if has_failed {
                entries.push(Entry::Over(Ending::Failed));
            } else if is_handed_back || is_last && !has_thought && !has_called {
                // Each part of an answer is a record of its own, and all of them say how it ended.
                entries.push(Entry::Over(Ending::Completed));
            }
            entries
        }
        _ => Vec::new(),
    }
}

/// `result` is what the program itself knows about the only one of them.
fn claude_answers(results: &[&Value], result: &Value) -> Vec<Entry> {
    let path = text(result, "/filePath");
    let changed = match result.get("structuredPatch").and_then(|patch| hunks(path, patch)) {
        None if text(result, "/type") == Some("create") => {
            let lines = all_lines('+', text(result, "/content").unwrap_or_default());
            path.map(|path| Entry::Changed { path: path.to_owned(), lines })
        }
        changed => changed,
    };
    let by_command = result.pointer("/bashEditDiff/files").and_then(Value::as_array).into_iter().flatten();
    let by_command = by_command.filter_map(|file| hunks(text(file, "/filePath"), file.get("hunks")?));
    let mut entries = Vec::new();
    for part in results {
        let call = text(part, "/tool_use_id");
        let has_failed = part.get("is_error").and_then(Value::as_bool) == Some(true);
        // That a file was changed is all it says otherwise.
        if changed.is_none() || has_failed || results.len() > 1 {
            entries.push(answered(call, &blocks(part.get("content"), &["text"]), has_failed));
        }
    }
    entries.extend(changed);
    entries.extend(by_command);
    entries
}

/// Grok, also as `cursor-agent`. It writes down what it does, but not what comes back.
fn grok(record: &Value) -> Vec<Entry> {
    let message = record.get("message").unwrap_or(record);
    let content = message.get("content");
    match text(record, "/type").or_else(|| text(record, "/role")).unwrap_or_default() {
        "turn_ended" => {
            let ending = match text(record, "/status") {
                Some("success") => Ending::Completed,
                Some("aborted") => Ending::Stopped,
                Some("error") => Ending::Failed,
                _ => return Vec::new(),
            };
            vec![Entry::Over(ending)]
        }
        "user" if text(record, "/synthetic_reason").is_none() => {
            asked(&blocks(content, &["text"])).into_iter().collect()
        }
        "reasoning" => {
            let words = blocks(record.get("text").or_else(|| record.get("summary")), &["text", "summary_text"]);
            thought(&words).into_iter().collect()
        }
        "assistant" => {
            let part = |part: &Value| match text(part, "/type").unwrap_or_default() {
                "text" => text(part, "/text").and_then(said),
                "tool_use" => Some(called(text(part, "/id"), text(part, "/name").unwrap_or("tool"), &part["input"])),
                _ => None,
            };
            let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
            let calls = calls.map(|call| {
                let input = ["arguments", "input", "args"].iter().find_map(|key| call.get(key));
                called(text(call, "/id"), text(call, "/name").unwrap_or("tool"), input.unwrap_or(&Value::Null))
            });
            let words: Vec<_> = match content {
                Some(Value::String(words)) => said(words).into_iter().collect(),
                _ => content.and_then(Value::as_array).into_iter().flatten().filter_map(part).collect(),
            };
            words.into_iter().chain(calls).collect()
        }
        "tool_call" | "backend_tool_call" => {
            let name = ["/name", "/kind/tool_type", "/tool"].iter().find_map(|place| text(record, place));
            let input = ["kind", "arguments", "input"].iter().find_map(|key| record.get(key));
            vec![called(text(record, "/id"), name.unwrap_or("tool"), input.unwrap_or(&Value::Null))]
        }
        "tool_result" => {
            let has_failed = record.get("is_error").or_else(|| record.get("isError")) == Some(&Value::Bool(true));
            let output = ["content", "output", "result"].iter().find_map(|key| record.get(key));
            vec![answered(text(record, "/tool_call_id"), &blocks(output, &["text"]), has_failed)]
        }
        _ => Vec::new(),
    }
}

/// What OpenCode keeps about one message, and the parts of it, in their order. It is written anew while the message grows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Message {
    /// `user`, `assistant`, or what else there is.
    pub kind: String,
    pub data: Value,
    pub parts: Vec<Value>,
}

impl Message {
    /// What will not change any more, and whether that is all. `is_passed` when a later one shows that it is over, also when
    /// OpenCode was ended before it could note that.
    ///
    /// Something new is only ever added at the end, so that whoever has read some of it knows where to go on.
    pub fn told(&self, is_passed: bool) -> (Vec<Vec<Entry>>, bool) {
        let data = &self.data;
        // The others are for the model, such as its instructions, or sum up what was said.
        let parts = if matches!(self.kind.as_str(), "user" | "assistant") { self.parts.as_slice() } else { &[] };
        let is_over = is_passed || self.kind != "assistant" || data.pointer("/time/completed").is_some();
        let mut told = Vec::new();
        for (at, part) in parts.iter().enumerate() {
            let is_settled = is_over || at + 1 < parts.len();
            let (steps, is_whole) = opencode_part(&self.kind, part, is_settled, is_over);
            told.extend(steps);
            if !is_whole {
                return (told, false);
            }
        }
        if !is_over {
            return (told, false);
        }
        if self.kind == "assistant" && self.parts.is_empty() {
            told.extend(text(data, "/text").and_then(said).map(|entry| vec![entry]));
        }
        told.extend(self.closing());
        (told, true)
    }

    fn closing(&self) -> Option<Vec<Entry>> {
        let data = &self.data;
        let over = |ending| Some(vec![Entry::Over(ending)]);
        match self.kind.as_str() {
            "user" if self.parts.is_empty() => text(data, "/text").and_then(asked).map(|entry| vec![entry]),
            "compaction" => Some(vec![Entry::Summed]),
            "idle" => match text(data, "/outcome") {
                Some("succeeded") => over(Ending::Completed),
                Some("interrupted") => over(Ending::Stopped),
                Some("failed") => over(Ending::Failed),
                _ => None,
            },
            "assistant" if data.get("error").is_some_and(|error| !error.is_null()) => {
                let is_stopped = text(data, "/error/name") == Some("MessageAbortedError")
                    || text(data, "/error/type") == Some("aborted");
                if is_stopped {
                    return over(Ending::Stopped);
                }
                let why = text(data, "/error/message").or_else(|| text(data, "/error/data/message"));
                Some(why.and_then(said).into_iter().chain([Entry::Over(Ending::Failed)]).collect())
            }
            "assistant" if text(data, "/finish") == Some("stop") => over(Ending::Completed),
            _ => None,
        }
    }
}

/// The steps of a part that are known, and whether there will be no others. `is_settled` when another part follows, and
/// `is_over` when the whole message is over. Only the second ends a call, because several can run at once.
fn opencode_part(kind: &str, part: &Value, is_settled: bool, is_over: bool) -> (Vec<Vec<Entry>>, bool) {
    let words = text(part, "/text").unwrap_or_default();
    let one = |entry: Option<Entry>| (entry.into_iter().map(|entry| vec![entry]).collect(), true);
    match text(part, "/type").unwrap_or_default() {
        "text" | "reasoning" if !is_settled && part.pointer("/time/completed").is_none() => (Vec::new(), false),
        // What it adds to a prompt by itself is marked.
        "text" if part.get("synthetic") == Some(&Value::Bool(true)) => (Vec::new(), true),
        "text" if kind == "user" => one(asked(words)),
        "text" => one(said(words)),
        "reasoning" => one(thought(words)),
        "patch" => {
            let files = part.get("files").and_then(Value::as_array).into_iter().flatten();
            let files: Vec<_> = files.filter_map(Value::as_str).collect();
            let what = shortened(&files.join(", "), LONGEST_CALL);
            one((!files.is_empty()).then(|| Entry::Called { call: None, tool: Some("patch".to_owned()), what }))
        }
        "tool" => {
            let state = &part["state"];
            let status = text(state, "/status").unwrap_or_default();
            let is_done = matches!(status, "completed" | "error");
            if !is_done && status != "running" {
                // A message that is over starts nothing any more.
                return (Vec::new(), is_over || is_settled && status != "streaming" && status != "pending");
            }
            let id = text(part, "/callID").or_else(|| text(part, "/id"));
            let name = text(part, "/name").or_else(|| text(part, "/tool")).unwrap_or("tool");
            let call = vec![called(id, name, &state["input"])];
            if !is_done {
                return (vec![call], is_over);
            }
            (vec![call, opencode_answer(id, state, status == "error")], true)
        }
        _ => (Vec::new(), true),
    }
}

fn opencode_answer(call: Option<&str>, state: &Value, has_failed: bool) -> Vec<Entry> {
    if has_failed {
        let why = text(state, "/error/message").or_else(|| text(state, "/error")).unwrap_or_default();
        return vec![answered(call, why, true)];
    }
    let input = &state["input"];
    let path = ["/filePath", "/path"].iter().find_map(|key| text(input, key));
    let diff = text(state, "/metadata/diff").map(unified).filter(|lines| !lines.is_empty());
    // Newer ones keep only what was replaced.
    let replaced = || {
        let (old, new) = (text(input, "/oldString").unwrap_or_default(), text(input, "/newString")?);
        Some([all_lines('-', old), all_lines('+', new)].concat())
    };
    if let (Some(path), Some(lines)) = (path, diff.or_else(replaced)) {
        return vec![Entry::Changed { path: path.to_owned(), lines }];
    }
    let output = state.get("content").or_else(|| state.get("output"));
    let code = ["/metadata/exit", "/metadata/exitCode"].iter().find_map(|key| state.pointer(key)?.as_i64());
    vec![answered(call, &blocks(output, &["text"]), code.is_some_and(|code| code != 0))]
}

/// How a subagent of Claude Code ended, when this record of the conversation that started it says so.
pub fn verdict(record: &Value, id: &str) -> Option<Ending> {
    let ending = |status: &str| match status {
        "completed" => Some(Ending::Completed),
        "failed" => Some(Ending::Failed),
        "killed" | "stopped" => Some(Ending::Stopped),
        _ => None,
    };
    let result = &record["toolUseResult"];
    if text(result, "/agentId") == Some(id) {
        return ending(text(result, "/status")?);
    }
    // An agent can write about a notice, too.
    if text(record, "/type") == Some("assistant") {
        return None;
    }
    // The notice waits in a queue first.
    let places = ["/message/content", "/attachment/prompt", "/content"];
    let content = places.iter().find_map(|place| record.pointer(place));
    let words = blocks(content, &["text"]);
    let of = |note: &str| {
        // A summary can quote anything.
        let head = note.split("<summary>").next().unwrap_or_default();
        let field = |name: &str| {
            let (open, close) = (format!("<{name}>"), format!("</{name}>"));
            Some(head.split_once(&open)?.1.split_once(&close)?.0.trim())
        };
        if field("task-id") == Some(id) { ending(field("status")?) } else { None }
    };
    notices(&words).into_iter().filter_map(of).next_back()
}

const NOTICE: &str = "<task-notification>";
const NOTICE_END: &str = "</task-notification>";

/// What is in each notice of a text that begins with one. Several that came at the same time stand behind each other. One
/// that another one quotes is a part of that.
fn notices(words: &str) -> Vec<&str> {
    let words = words.trim_start();
    let framed = words.strip_prefix("[SYSTEM NOTIFICATION - NOT USER INPUT]");
    let mut rest = framed.and_then(|words| Some(&words[words.find(NOTICE)?..])).unwrap_or(words);
    let mut found = Vec::new();
    while let Some(inside) = rest.trim_start().strip_prefix(NOTICE) {
        let (mut depth, mut at) = (1, 0);
        while depth > 0 {
            let Some(end) = inside[at..].find(NOTICE_END) else {
                found.push(inside);
                return found;
            };
            depth += inside[at..at + end].matches(NOTICE).count();
            depth -= 1;
            at += end + NOTICE_END.len();
        }
        found.push(&inside[..at - NOTICE_END.len()]);
        rest = &inside[at..];
    }
    found
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    fn told(kind: AgentKind, records: &[Value]) -> Vec<Entry> {
        let teller = Teller::new(kind, records.first());
        records.iter().flat_map(|record| teller.read(record)).collect()
    }

    fn command(call: &str, what: &str) -> Entry {
        Entry::Called { call: Some(call.into()), tool: None, what: what.into() }
    }

    fn answer(call: &str, text: &str, has_failed: bool) -> Entry {
        Entry::Answered { call: Some(call.into()), text: text.into(), has_failed }
    }

    fn changed(path: &str, lines: &[&str]) -> Entry {
        Entry::Changed { path: path.into(), lines: lines.iter().map(|line| (*line).to_owned()).collect() }
    }

    fn asked(text: &str) -> Entry {
        Entry::Asked(text.into())
    }

    fn said(text: &str) -> Entry {
        Entry::Said(text.into())
    }

    fn use_of(tool: &str, input: &Value) -> Value {
        json!({"type": "assistant", "isSidechain": true, "message": {"stop_reason": "tool_use", "content": [
            {"type": "tool_use", "id": "t1", "name": tool, "input": input}]}})
    }

    fn result(content: &Value, is_error: bool, known: &Value) -> Value {
        json!({"type": "user", "isSidechain": true, "toolUseResult": known, "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "is_error": is_error, "content": content}]}})
    }

    #[test]
    fn given_subagent_of_claude_when_reading_then_its_task_words_commands_and_end_are_told() {
        // Given
        let records = [
            json!({"type": "user", "isSidechain": true, "agentId": "a1", "message": {"role": "user", "content": "Find the redirect"}}),
            json!({"type": "attachment", "attachment": {"type": "environment"}}),
            json!({"type": "assistant", "message": {"stop_reason": "tool_use", "content": [{"type": "thinking", "thinking": "Hm."}]}}),
            json!({"type": "assistant", "message": {"stop_reason": "tool_use", "content": [{"type": "text", "text": "I look."}]}}),
            use_of("Bash", &json!({"command": "rg redirect", "description": "Look"})),
            result(&json!("src/a.ts"), false, &json!({"stdout": "src/a.ts"})),
            json!({"type": "assistant", "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": "It is in a.ts."}]}}),
        ];

        // When
        let entries = told(AgentKind::Claude, &records);

        // Then
        let expected = [
            asked("Find the redirect"),
            Entry::Thought("Hm.".into()),
            said("I look."),
            command("t1", "rg redirect"),
            answer("t1", "src/a.ts", false),
            said("It is in a.ts."),
            Entry::Over(Ending::Completed),
        ];
        assert_eq!(entries, expected);
    }

    #[rstest]
    #[case::replaced(
        json!({"filePath": "/w/a.rs", "structuredPatch": [{"oldStart": 3, "newStart": 4, "lines": [" a", "-b", "+c"]}]}),
        &["@@ 4 @@", " a", "-b", "+c"])]
    #[case::new(
        json!({"type": "create", "filePath": "/w/a.rs", "content": "a\nb\n", "structuredPatch": []}), &["+a", "+b"])]
    fn given_file_changed_by_claude_when_reading_then_its_lines_are_told_and_not_that_it_worked(
        #[case] known: Value,
        #[case] expected: &[&str],
    ) {
        // Given
        let record = result(&json!("The file has been updated."), false, &known);

        // When
        let entries = told(AgentKind::Claude, &[record]);

        // Then
        assert_eq!(entries, [changed("/w/a.rs", expected)]);
    }

    #[test]
    fn given_command_of_claude_that_changed_files_when_reading_then_both_are_told() {
        // Given
        let files = json!([{"filePath": "/w/a.rs", "hunks": [{"newStart": 1, "lines": ["+c"]}]}]);
        let record = result(&json!("done"), false, &json!({"stdout": "done", "bashEditDiff": {"files": files}}));

        // When
        let entries = told(AgentKind::Claude, &[record]);

        // Then
        assert_eq!(entries, [answer("t1", "done", false), changed("/w/a.rs", &["@@ 1 @@", "+c"])]);
    }

    #[rstest]
    #[case::interrupted(
        json!({"type": "user", "message": {"content": [{"type": "text", "text": "[Request interrupted by user]"}]}}),
        &[Entry::Over(Ending::Stopped)])]
    #[case::error_of_the_service(
        json!({"type": "assistant", "isApiErrorMessage": true, "message": {"model": "<synthetic>", "stop_reason": "stop_sequence",
            "content": [{"type": "text", "text": "Overloaded"}]}}),
        &[Entry::Said("Overloaded".into()), Entry::Over(Ending::Failed)])]
    #[case::thought_before_the_last_words(
        json!({"type": "assistant", "message": {"stop_reason": "end_turn", "content": [{"type": "thinking", "thinking": "So."}]}}),
        &[Entry::Thought("So.".into())])]
    #[case::handed_back(
        json!({"type": "assistant", "message": {"stop_reason": "tool_use", "content": [
            {"type": "tool_use", "id": "t1", "name": "SubagentHandback", "input": {"message": "It is in a.ts."}}]}}),
        &[Entry::Said("It is in a.ts.".into()), Entry::Over(Ending::Completed)])]
    #[case::summarized(json!({"type": "system", "subtype": "compact_boundary"}), &[Entry::Summed])]
    #[case::written_by_the_program(
        json!({"type": "user", "isMeta": true, "message": {"content": "remember"}}), &[])]
    #[case::unknown(json!({"type": "from-tomorrow", "message": {"content": "x"}}), &[])]
    fn given_record_of_claude_when_reading_then_it_is_told_what_it_means(
        #[case] record: Value,
        #[case] expected: &[Entry],
    ) {
        // Given
        let records = [record];

        // When
        let entries = told(AgentKind::Claude, &records);

        // Then
        assert_eq!(entries, expected);
    }

    #[rstest]
    #[case::file("Read", json!({"file_path": "/w/a.rs", "limit": 5}), "/w/a.rs")]
    #[case::search("Grep", json!({"pattern": "redirect", "path": "/w"}), "redirect /w")]
    #[case::other_subagent("Agent", json!({"description": "Look around", "prompt": "secret"}), "Look around")]
    #[case::unknown("Odd", json!({"depth": 3}), r#"{"depth":3}"#)]
    #[case::nothing("List", json!({}), "")]
    fn given_tool_when_reading_then_what_tells_most_about_it_is_told(
        #[case] tool: &str,
        #[case] input: Value,
        #[case] expected: &str,
    ) {
        // Given
        let record = use_of(tool, &input);

        // When
        let entries = told(AgentKind::Claude, &[record]);

        // Then
        assert_eq!(
            entries,
            [Entry::Called { call: Some("t1".into()), tool: Some(tool.into()), what: expected.into() }]
        );
    }

    #[test]
    fn given_long_output_when_reading_then_its_middle_is_left_out() {
        // Given
        let output = format!("begin{}end", "x".repeat(50_000));

        // When
        let entries = told(AgentKind::Claude, &[result(&json!(output), false, &json!({}))]);

        // Then
        let Entry::Answered { text, .. } = &entries[0] else { panic!("no answer") };
        assert!(text.starts_with("beginx") && text.ends_with("xend") && text.contains("[...]"));
        assert!(text.len() < 4100, "{}", text.len());
    }

    /// Codex as it writes today, with the task as a message of another agent.
    #[test]
    fn given_subagent_of_codex_with_pages_when_reading_then_nothing_is_told_twice() {
        // Given
        let item = |item: Value| json!({"type": "event_msg", "payload": {"type": "item_completed", "item": item}});
        let response = |payload: Value| json!({"type": "response_item", "payload": payload});
        let records = [
            json!({"type": "session_meta", "payload": {"id": "c1", "history_mode": "paginated"}}),
            response(
                json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "rules"}]}),
            ),
            response(
                json!({"type": "agent_message", "author": "/root", "content": [{"type": "input_text", "text": "Find it"}]}),
            ),
            response(json!({"type": "custom_tool_call", "name": "exec", "call_id": "x", "input": "run()"})),
            item(
                json!({"type": "CommandExecution", "id": "e1", "command": ["/bin/zsh", "-lc", "rg it"], "exit_code": 1,
                "aggregated_output": "nothing\n", "status": "failed"}),
            ),
            response(
                json!({"type": "custom_tool_call_output", "call_id": "x", "output": [{"type": "input_text", "text": "nothing"}]}),
            ),
            item(json!({"type": "FileChange", "id": "f1", "changes": {
                "a.rs": {"type": "update", "unified_diff": "--- a\n+++ b\n@@ -1 +1 @@\n-x\n+y\n"}}})),
            response(
                json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Done."}]}),
            ),
            item(json!({"type": "AgentMessage", "id": "m1", "content": [{"type": "Text", "text": "Done."}]})),
            json!({"type": "event_msg", "payload": {"type": "task_complete", "last_agent_message": "Done."}}),
        ];

        // When
        let entries = told(AgentKind::Codex, &records);

        // Then
        let expected = [
            asked("Find it"),
            command("e1", "rg it"),
            answer("e1", "nothing", true),
            changed("a.rs", &["@@ -1 +1 @@", "-x", "+y"]),
            said("Done."),
            Entry::Over(Ending::Completed),
        ];
        assert_eq!(entries, expected);
    }

    #[test]
    fn given_subagent_of_an_older_codex_when_reading_then_its_calls_and_patches_are_told() {
        // Given
        let response = |payload: Value| json!({"type": "response_item", "payload": payload});
        let patch = "*** Begin Patch\n*** Update File: a.rs\n@@\n-x\n+y\n*** Add File: b.rs\n+z\n*** End Patch";
        let records = [
            json!({"type": "session_meta", "payload": {"id": "c1"}}),
            json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Find it"}}),
            response(
                json!({"type": "function_call", "name": "shell", "call_id": "e1", "arguments": "{\"command\":[\"bash\",\"-lc\",\"rg it\"]}"}),
            ),
            response(
                json!({"type": "function_call_output", "call_id": "e1", "output": "{\"output\":\"a.rs\",\"metadata\":{\"exit_code\":0}}"}),
            ),
            response(json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": "p1", "input": patch})),
            json!({"type": "event_msg", "payload": {"type": "turn_aborted", "reason": "interrupted"}}),
        ];

        // When
        let entries = told(AgentKind::Codex, &records);

        // Then
        let expected = [
            asked("Find it"),
            command("e1", "rg it"),
            answer("e1", "a.rs", false),
            changed("a.rs", &["@@", "-x", "+y"]),
            changed("b.rs", &["+z"]),
            Entry::Over(Ending::Stopped),
        ];
        assert_eq!(entries, expected);
    }

    #[test]
    fn given_subagent_of_grok_when_reading_then_what_it_did_and_how_it_ended_is_told() {
        // Given
        let records = [
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_info>OS</user_info>\n<user_query>\nFind it\n</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [
                {"type": "text", "text": "I look."}, {"type": "tool_use", "name": "Shell", "input": {"command": "rg it"}}]}}),
            json!({"type": "turn_ended", "status": "error"}),
        ];

        // When
        let entries = told(AgentKind::Grok, &records);

        // Then
        let call = Entry::Called { call: None, tool: None, what: "rg it".into() };
        assert_eq!(entries, [asked("Find it"), said("I look."), call, Entry::Over(Ending::Failed)]);
    }

    fn of_assistant(data: Value, parts: &[Value]) -> Message {
        Message { kind: "assistant".into(), data, parts: parts.to_vec() }
    }

    fn shell(status: &str) -> Value {
        json!({"type": "tool", "id": "s1", "name": "shell", "state": {"status": status, "input": {"command": "rg it"},
            "content": [{"type": "text", "text": "a.rs"}]}})
    }

    #[rstest]
    #[case::tag_of_a_program("<system-reminder>\nFind it", json!({}), &[asked("<system-reminder>\nFind it")])]
    #[case::added_by_the_program("Find it", json!({"isMeta": true}), &[])]
    fn given_first_record_of_a_subagent_when_reading_then_its_task_is_told_however_it_begins(
        #[case] words: &str,
        #[case] more: Value,
        #[case] expected: &[Entry],
    ) {
        // Given
        let mut record = json!({"type": "user", "message": {"content": words}});
        record.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let teller = Teller::new(AgentKind::Claude, Some(&record));

        // When
        let told = teller.begin(&record);

        // Then
        assert_eq!(told, expected);
    }

    /// Claude Code puts the last turn of the agent before the task of a fork.
    #[test]
    fn given_fork_of_claude_when_reading_then_its_task_is_told() {
        // Given
        let first = json!({"type": "fork-context-ref"});
        let text = "<fork-boilerplate>\nYou are a fork.\n</fork-boilerplate>\n\nYour directive: Find it";
        let task = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "started"}, {"type": "text", "text": text}]}});

        // When
        let told = told(AgentKind::Claude, &[first, task]);

        // Then
        assert_eq!(told, [asked("Find it")]);
    }

    /// Each part is a record of its own, and the words are still to come.
    #[test]
    fn given_thought_without_its_text_when_reading_then_the_subagent_is_not_over() {
        // Given
        let record = json!({"type": "assistant", "message": {"stop_reason": "end_turn",
            "content": [{"type": "thinking", "thinking": ""}]}});

        // When
        let told = told(AgentKind::Claude, &[record]);

        // Then
        assert_eq!(told, []);
    }

    #[test]
    fn given_message_of_opencode_that_was_stopped_when_reading_then_it_has_not_failed() {
        // Given
        let message = of_assistant(json!({"time": {}, "error": {"type": "aborted", "message": "Aborted"}}), &[]);

        // When
        let told = message.told(true);

        // Then
        assert_eq!(told, (vec![vec![Entry::Over(Ending::Stopped)]], true));
    }

    /// Whoever has read some steps goes on after them, so none may change or come before another one later.
    #[test]
    fn given_message_of_opencode_that_grows_when_reading_it_again_then_steps_are_only_added() {
        // Given
        let text = json!({"type": "text", "text": "I look."});
        let (pending, running, done) = (shell("pending"), shell("running"), shell("completed"));
        let grows = [
            (json!({"time": {}}), vec![text.clone()]),
            (json!({"time": {}}), vec![text.clone(), pending]),
            (json!({"time": {}}), vec![text.clone(), running]),
            (json!({"time": {}}), vec![text.clone(), done.clone()]),
            (json!({"time": {"completed": 5}, "finish": "tool-calls"}), vec![text, done]),
        ];

        // When
        let told = grows.map(|(data, parts)| of_assistant(data, &parts).told(false));

        // Then
        let (words, call) = (vec![said("I look.")], vec![command("s1", "rg it")]);
        let all = vec![words.clone(), call.clone(), vec![answer("s1", "a.rs", false)]];
        let expected = [
            (vec![], false),
            (vec![words.clone()], false),
            (vec![words, call], false),
            (all.clone(), false),
            (all, true),
        ];
        assert_eq!(told, expected);
    }

    #[rstest]
    #[case::running("running", vec![vec![command("s1", "rg it")], vec![said("On.")]])]
    #[case::pending("pending", vec![vec![said("On.")]])]
    fn given_call_that_was_cut_off_when_its_message_is_over_then_what_comes_after_it_is_told(
        #[case] status: &str,
        #[case] expected: Vec<Vec<Entry>>,
    ) {
        // Given
        let parts = [shell(status), json!({"type": "text", "text": "On."})];
        let message = of_assistant(json!({"time": {}}), &parts);

        // When
        let (waiting, passed) = (message.told(false), message.told(true));

        // Then
        assert!(!waiting.1);
        assert_eq!(passed, (expected, true));
    }

    #[rstest]
    #[case::instructions("system", vec![])]
    #[case::summary("compaction", vec![vec![Entry::Summed]])]
    fn given_message_of_opencode_for_the_model_when_reading_then_nobody_is_told_to_have_said_it(
        #[case] kind: &str,
        #[case] expected: Vec<Vec<Entry>>,
    ) {
        // Given
        let parts = vec![json!({"type": "text", "text": "You are a helpful agent."})];
        let message = Message { kind: kind.to_owned(), data: json!({}), parts };

        // When
        let told = message.told(false);

        // Then
        assert_eq!(told, (expected, true));
    }

    #[rstest]
    #[case::refused(
        json!({"stop_reason": "refusal", "content": [{"type": "text", "text": "I cannot."}]}),
        &[Entry::Said("I cannot.".into()), Entry::Over(Ending::Completed)])]
    #[case::without_a_reason(
        json!({"stop_reason": null, "content": [{"type": "text", "text": "Done."}]}),
        &[Entry::Said("Done.".into()), Entry::Over(Ending::Completed)])]
    #[case::repaired(
        json!({"model": "<synthetic>", "stop_reason": "stop_sequence", "stop_sequence": "", "usage": {"output_tokens": 0},
            "content": [{"type": "text", "text": "No response requested."}]}),
        &[])]
    #[case::same_words_of_a_model(
        json!({"model": "claude-opus-5-6", "stop_reason": "end_turn", "usage": {"output_tokens": 4},
            "content": [{"type": "text", "text": "No response requested."}]}),
        &[Entry::Said("No response requested.".into()), Entry::Over(Ending::Completed)])]
    fn given_last_message_of_claude_when_reading_then_its_end_is_told_as_orca_knows_it(
        #[case] message: Value,
        #[case] expected: &[Entry],
    ) {
        // Given
        let record = json!({"type": "assistant", "message": message});

        // When
        let entries = told(AgentKind::Claude, &[record]);

        // Then
        assert_eq!(entries, expected);
    }

    #[rstest]
    #[case::succeeded("succeeded", Ending::Completed)]
    #[case::interrupted("interrupted", Ending::Stopped)]
    #[case::failed("failed", Ending::Failed)]
    fn given_opencode_that_rests_when_reading_then_it_is_told_how_it_ended(
        #[case] outcome: &str,
        #[case] expected: Ending,
    ) {
        // Given
        let message = Message { kind: "idle".into(), data: json!({"outcome": outcome}), parts: vec![] };

        // When
        let told = message.told(true);

        // Then
        assert_eq!(told, (vec![vec![Entry::Over(expected)]], true));
    }

    #[test]
    fn given_answer_of_opencode_without_parts_when_reading_then_its_words_are_told() {
        // Given
        let message = of_assistant(json!({"text": "Done.", "finish": "stop", "time": {"completed": 1}}), &[]);

        // When
        let (told, _) = message.told(false);

        // Then
        assert_eq!(told.concat(), [Entry::Said("Done.".into()), Entry::Over(Ending::Completed)]);
    }

    #[rstest]
    #[case::call(json!({"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}), json!({}), None)]
    #[case::words(json!({"type": "text", "text": "Done."}), json!({}), Some(Ending::Completed))]
    #[case::error(json!({"type": "text", "text": "No."}), json!({"error": "rate_limit"}), Some(Ending::Failed))]
    #[case::no_error(json!({"type": "text", "text": "Done."}), json!({"error": null}), Some(Ending::Completed))]
    fn given_last_record_of_claude_when_reading_then_it_is_over_unless_it_calls_something(
        #[case] part: Value,
        #[case] more: Value,
        #[case] expected: Option<Ending>,
    ) {
        // Given
        let mut record = json!({"type": "assistant", "message": {"stop_reason": "stop_sequence", "content": [part]}});
        record.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());

        // When
        let told = told(AgentKind::Claude, &[record]);

        // Then
        assert_eq!(told.get(1), expected.map(Entry::Over).as_ref());
    }

    #[test]
    fn given_files_that_opencode_has_changed_when_reading_then_they_are_named() {
        // Given
        let patch = json!({"type": "patch", "hash": "h1", "files": ["/w/a.rs", "/w/b.rs"]});

        // When
        let (told, _) = of_assistant(json!({"time": {"completed": 1}}), &[patch]).told(true);

        // Then
        let what = "/w/a.rs, /w/b.rs".to_owned();
        assert_eq!(told.concat(), [Entry::Called { call: None, tool: Some("patch".into()), what }]);
    }

    #[test]
    fn given_change_with_another_answer_in_one_record_when_reading_then_both_are_told() {
        // Given
        let known = json!({"filePath": "a.rs", "structuredPatch": [{"lines": ["-x", "+y"]}]});
        let record = json!({"type": "user", "toolUseResult": known, "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "changed"},
            {"type": "tool_result", "tool_use_id": "t2", "content": "what was read"}]}});

        // When
        let told = told(AgentKind::Claude, &[record]);

        // Then
        assert!(told.contains(&answered(Some("t2"), "what was read", false)), "{told:?}");
        assert!(told.contains(&changed("a.rs", &["@@ 0 @@", "-x", "+y"])), "{told:?}");
    }

    #[test]
    fn given_words_that_begin_with_code_when_reading_then_its_first_line_stays_indented() {
        // Given
        let text = "\n \n    fn main() {\n    }\n\n";

        // When
        let words = words(text);

        // Then
        assert_eq!(words.as_deref(), Some("    fn main() {\n    }"));
    }

    #[test]
    fn given_edit_of_opencode_when_reading_then_the_lines_are_told() {
        // Given
        let input = json!({"path": "a.rs", "oldString": "x", "newString": "y\nz"});
        let edit =
            json!({"type": "tool", "id": "s1", "name": "edit", "state": {"status": "completed", "input": input}});

        // When
        let (told, _) = of_assistant(json!({"time": {"completed": 1}}), &[edit]).told(true);

        // Then
        assert_eq!(told[1], [changed("a.rs", &["-x", "+y", "+z"])]);
    }

    #[rstest]
    #[case::of_the_user(json!({"kind": "human"}), &[asked("stop")])]
    #[case::from_before_that_was_noted(Value::Null, &[asked("stop")])]
    #[case::of_something_else(json!({"kind": "channel"}), &[])]
    fn given_prompt_that_waited_when_reading_then_only_that_of_the_user_is_told(
        #[case] origin: Value,
        #[case] expected: &[Entry],
    ) {
        // Given
        let waited = json!({"type": "queued_command", "commandMode": "prompt", "prompt": "stop", "origin": origin});

        // When
        let entries = told(AgentKind::Claude, &[json!({"type": "attachment", "attachment": waited})]);

        // Then
        assert_eq!(entries, expected);
    }

    #[rstest]
    #[case::texts(json!({"summary_text": ["a", "b"]}), &[Entry::Thought("a\nb".into())])]
    #[case::parts(json!({"summary_text": [{"type": "summary_text", "text": "a"}]}), &[Entry::Thought("a".into())])]
    #[case::without_a_summary(json!({"summary_text": [], "raw_content": ["c"]}), &[Entry::Thought("c".into())])]
    fn given_thought_of_codex_when_reading_then_it_is_told_in_every_form(
        #[case] mut item: Value,
        #[case] expected: &[Entry],
    ) {
        // Given
        item["type"] = json!("Reasoning");

        // When
        let entries = codex_item(&item);

        // Then
        assert_eq!(entries, expected);
    }

    #[rstest]
    #[case::own(json!({"type": "tool_call", "name": "Shell", "arguments": {"command": "rg it"}}))]
    #[case::of_the_service(json!({"type": "backend_tool_call", "kind": {"tool_type": "Shell", "command": "rg it"}}))]
    fn given_call_of_grok_in_a_record_of_its_own_when_reading_then_it_is_told(#[case] record: Value) {
        // Given
        let records = [record];

        // When
        let entries = told(AgentKind::Grok, &records);

        // Then
        assert_eq!(entries, [Entry::Called { call: None, tool: None, what: "rg it".into() }]);
    }

    /// Claude Code writes it down in another form than what the user says.
    #[test]
    fn given_word_of_the_agent_to_its_subagent_at_work_when_reading_then_it_is_told() {
        // Given
        let word =
            json!({"type": "queued_command", "prompt": "stop", "origin": {"kind": "coordinator"}, "isMeta": true});

        // When
        let entries = told(AgentKind::Claude, &[json!({"type": "attachment", "attachment": word})]);

        // Then
        assert_eq!(entries, [asked("stop")]);
    }

    fn note(text: &str) -> Value {
        json!({"type": "user", "message": {"content": [{"type": "text", "text": text}]}})
    }

    #[rstest]
    #[case::stopped(
        note("<task-notification>\n<task-id>a1</task-id>\n<status>killed</status>\n<summary>x</summary>"),
        Some(Ending::Stopped)
    )]
    #[case::waited_for(json!({"toolUseResult": {"agentId": "a1", "status": "completed"}}), Some(Ending::Completed))]
    #[case::waiting_in_the_queue(
        json!({"type": "queue-operation", "operation": "enqueue",
            "content": "<task-notification><task-id>a1</task-id><status>failed</status>"}), Some(Ending::Failed))]
    #[case::only_begun(json!({"toolUseResult": {"agentId": "a1", "status": "async_launched"}}), None)]
    #[case::another_one(note("<task-notification><task-id>a12</task-id><status>failed</status>"), None)]
    #[case::second_of_two(
        note(
            "<task-notification><task-id>b</task-id><status>completed</status><summary>x</summary></task-notification>\n\
            <task-notification><task-id>a1</task-id><status>failed</status></task-notification>"
        ),
        Some(Ending::Failed)
    )]
    #[case::whole_one_quoted_by_another(
        note(
            "<task-notification><task-id>b</task-id><status>completed</status><summary>\
            <task-notification><task-id>a1</task-id><status>failed</status></task-notification></summary>\
            </task-notification>"
        ),
        None
    )]
    #[case::said_to_be_from_the_system(
        note(
            "[SYSTEM NOTIFICATION - NOT USER INPUT]\nNobody has answered.\n\n\
            <task-notification><task-id>a1</task-id><status>completed</status></task-notification>"
        ),
        Some(Ending::Completed)
    )]
    #[case::quoted_in_a_summary(
        note("<task-notification><task-id>a1</task-id><summary><status>failed</status></summary>"),
        None
    )]
    #[case::quoted_by_the_user(note("see <task-notification><task-id>a1</task-id><status>failed</status>"), None)]
    #[case::written_by_the_agent(
        json!({"type": "assistant", "message": {"content": [{"type": "text",
            "text": "<task-notification><task-id>a1</task-id><status>failed</status></task-notification>"}]}}),
        None
    )]
    fn given_note_of_an_agent_when_looking_for_an_end_then_only_that_of_the_subagent_counts(
        #[case] record: Value,
        #[case] expected: Option<Ending>,
    ) {
        // Given
        let id = "a1";

        // When
        let ending = verdict(&record, id);

        // Then
        assert_eq!(ending, expected);
    }

    #[rstest]
    #[case::claude(AgentKind::Claude, "a1", Some("c1"), None)]
    #[case::claude_without_a_conversation(AgentKind::Claude, "a1", None, Some(Unseen::NoConversation))]
    #[case::codex(AgentKind::Codex, "t1", None, None)]
    #[case::grok(AgentKind::Grok, "a1", Some("c1"), None)]
    #[case::opencode(AgentKind::Opencode, "ses_2", None, None)]
    #[case::copilot(AgentKind::Copilot, "nr:1", Some("c1"), Some(Unseen::NotKept(AgentKind::Copilot)))]
    #[case::gemini(AgentKind::Gemini, "nr:1", Some("c1"), Some(Unseen::NotKept(AgentKind::Gemini)))]
    #[case::pi(AgentKind::Pi, "a1", Some("/s/1"), Some(Unseen::NotKept(AgentKind::Pi)))]
    #[case::program(AgentKind::Claude, "pid:7@1", Some("c1"), Some(Unseen::Program))]
    fn given_subagent_when_asking_whether_it_can_be_watched_then_the_reason_is_told_if_not(
        #[case] kind: AgentKind,
        #[case] id: &str,
        #[case] conversation: Option<&str>,
        #[case] expected: Option<Unseen>,
    ) {
        // Given
        let conversation = conversation.map(str::to_owned);
        let member = Member { agent: AgentId::new("ag_1"), kind, conversation, id: id.into() };

        // When
        let unseen = member.unseen();

        // Then
        assert_eq!(unseen, expected);
    }
}
