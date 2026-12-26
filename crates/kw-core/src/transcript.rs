//! What agents write down about their conversations, for those who take over and for what a task has cost.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::AgentKind;
use crate::project::Millis;

/// Longer ones are cut in the middle.
const LONGEST: usize = 6000;

/// What was used, without counting anything twice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    /// Read anew.
    pub input: u64,
    /// Read from a cache.
    pub cached: u64,
    /// Written to a cache for some minutes.
    pub written: u64,
    /// Written to a cache for an hour.
    pub written_long: u64,
    /// Thoughts included.
    pub output: u64,
}

impl Tokens {
    fn parts(self) -> [u64; 5] {
        [self.input, self.cached, self.written, self.written_long, self.output]
    }

    fn of(parts: [u64; 5]) -> Self {
        let [input, cached, written, written_long, output] = parts;
        Self { input, cached, written, written_long, output }
    }

    fn with(self, other: Self, each: impl Fn(u64, u64) -> u64) -> Self {
        let (own, other) = (self.parts(), other.parts());
        Self::of(std::array::from_fn(|at| each(own[at], other[at])))
    }

    #[must_use]
    pub fn plus(self, other: Self) -> Self {
        self.with(other, u64::saturating_add)
    }

    /// An answer is written down several times while it grows.
    #[must_use]
    pub fn most(self, other: Self) -> Self {
        self.with(other, u64::max)
    }

    #[must_use]
    pub fn minus(self, other: Self) -> Self {
        self.with(other, u64::saturating_sub)
    }

    pub fn sum(self) -> u64 {
        self.parts().into_iter().fold(0, u64::saturating_add)
    }

    /// What was sent, however it was paid for.
    pub fn prompt(self) -> u64 {
        self.sum().saturating_sub(self.output)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spend {
    /// The same answer has the same one, also in a copy of the conversation.
    pub key: Option<String>,
    /// The request of the user it belongs to, where a copy of the conversation keeps that but not the times.
    pub turn: Option<String>,
    pub at: Option<Millis>,
    pub model: Option<String>,
    pub tokens: Tokens,
    /// Millionths of a dollar, when the agent itself says what it was.
    pub micros: Option<u64>,
    pub mode: Mode,
}

/// What else decides the price.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Usual,
    /// Answered sooner, for more money.
    Fast,
    /// Many requests in one number, so nobody knows how long they were.
    Sum,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// By a person, or by a program that gives the agent its work.
    Asked(String),
    /// One with the id of the last one takes its place.
    Said {
        id: Option<String>,
        text: String,
    },
    Spent(Spend),
    /// What follows is from another file, such as that of a subagent, which has requests of its own.
    Opened,
}

/// Reads the records of one conversation in their order.
pub struct Reader {
    kind: AgentKind,
    model: Option<String>,
    /// Codex adds up, and writes the sum down again and again.
    total: Option<[u64; 4]>,
    turn: Option<String>,
    is_paginated: bool,
}

fn text<'a>(value: &'a Value, path: &str) -> Option<&'a str> {
    value.pointer(path)?.as_str().filter(|text| !text.is_empty())
}

fn number(value: &Value, path: &str) -> u64 {
    value.pointer(path).and_then(Value::as_u64).unwrap_or_default()
}

fn dollars(value: Option<&Value>) -> Option<u64> {
    let dollars = value?.as_f64().filter(|dollars| *dollars > 0.0 && *dollars < 1e9)?;
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "the range was just checked")]
    Some((dollars * 1e6).round() as u64)
}

/// `2026-12-25T10:00:00.123Z`. Agents write nothing else.
fn instant(text: &str) -> Option<Millis> {
    let part = |from: usize, to: usize| text.get(from..to)?.parse::<u64>().ok();
    let is_formed = text.is_ascii() && text.ends_with('Z') && text.get(10..11) == Some("T");
    let (year, month, day) = (part(0, 4).filter(|year| is_formed && *year >= 1970)?, part(5, 7)?, part(8, 10)?);
    let (hour, minute, second) = (part(11, 13)?, part(14, 16)?, part(17, 19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Years begin in March, so that the day that is there every four years is the last one.
    let year = if month <= 2 { year - 1 } else { year };
    let days = year * 365 + year / 4 - year / 100 + year / 400 + ((month + 9) % 12 * 153 + 2) / 5 + day - 1 - 719_468;
    let millis = text.get(20..23).and_then(|millis| millis.parse::<u64>().ok()).unwrap_or_default();
    Some((((days * 24 + hour) * 60 + minute) * 60 + second) * 1000 + millis)
}

fn time(record: &Value) -> Option<Millis> {
    let time = record.get("timestamp")?;
    time.as_u64().or_else(|| instant(time.as_str()?))
}

/// The blocks with text in `content`, which can be a text itself.
fn blocks(content: Option<&Value>, kinds: &[&str]) -> String {
    let Some(content) = content else { return String::new() };
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    let blocks = content.as_array().into_iter().flatten();
    let is_text = |block: &&Value| block.get("type").is_none_or(|kind| kinds.iter().any(|known| kind == known));
    let texts = blocks.filter(is_text).filter_map(|block| text(block, "/text"));
    texts.collect::<Vec<_>>().join("\n")
}

/// Written down as if the user had said it, by the agent program itself.
fn is_injected(text: &str) -> bool {
    const TAGS: &[&str] = &[
        "agent-message",
        "bash-input",
        "bash-stderr",
        "bash-stdout",
        "codex_internal_context",
        "command-args",
        "command-message",
        "command-name",
        "cross-session-message",
        "current_datetime",
        "environment_context",
        "fork-boilerplate",
        "git_status",
        "goal_context",
        "instructions",
        "local-command-caveat",
        "local-command-stderr",
        "local-command-stdout",
        "mcp-polling-update",
        "mcp-resource-update",
        "rules",
        "session_context",
        "skill",
        "system-reminder",
        "task-notification",
        "teammate-message",
        "user-memory-input",
        "user-prompt-submit-hook",
        "user_info",
    ];
    const STARTS: &[&str] = &[
        "<channel source=",
        "[request interrupted",
        "# agents.md instructions",
        "a message arrived from ",
        "another claude session sent a message",
        "caveat: the messages below were generated by the user while running local commands",
        "no response requested.",
        "this session is being continued from a previous conversation",
        "[killerwhale] the usage limit has been reset",
    ];
    let start: String = text.trim_start().chars().take(256).collect::<String>().to_lowercase();
    let tag = start.strip_prefix('<').and_then(|rest| rest.split(['>', ' ', '\n']).next());
    tag.is_some_and(|tag| TAGS.contains(&tag)) || STARTS.iter().any(|known| start.starts_with(known))
}

/// Without what the agent program puts around the words of the user.
fn typed(text: &str) -> &str {
    const HEADINGS: &[&str] = &["\n## My request:\n", "\n## My request for Codex:\n"];
    let text = text.trim();
    let body = |text: &'_ str| -> Option<std::ops::Range<usize>> {
        let start = text.find("<user_query>")? + "<user_query>".len();
        let end = text[start..].find("</user_query>").map_or(text.len(), |end| start + end);
        Some(start..end)
    };
    if let Some(range) = body(text) {
        return text[range].trim();
    }
    let is_wrapped = text.starts_with(['#', '<']);
    let heading = HEADINGS.iter().filter_map(|heading| Some(text.rfind(heading)? + heading.len())).max();
    heading.filter(|_| is_wrapped).map_or(text, |at| text[at..].trim())
}

/// Keeps the beginning and the end.
pub fn shortened(text: &str, longest: usize) -> String {
    let count = text.chars().count();
    if count <= longest {
        return text.to_owned();
    }
    let start: String = text.chars().take(longest * 2 / 3).collect();
    let end: String = text.chars().skip(count - longest / 3).collect();
    format!("{start}\n[...]\n{end}")
}

fn asked(text: &str) -> Option<Record> {
    let text = typed(text);
    (!text.is_empty() && !is_injected(text)).then(|| Record::Asked(shortened(text, LONGEST)))
}

fn said(id: Option<&str>, text: &str) -> Option<Record> {
    let text = text.trim();
    (!text.is_empty()).then(|| Record::Said { id: id.map(str::to_owned), text: shortened(text, LONGEST) })
}

impl Reader {
    pub fn new(kind: AgentKind) -> Self {
        Self { kind, model: None, total: None, turn: None, is_paginated: false }
    }

    /// Records that nobody knows are left out: agents add new ones all the time.
    pub fn read(&mut self, record: &Value) -> Vec<Record> {
        let entries = match self.kind {
            AgentKind::Claude => claude(record),
            AgentKind::Codex => self.codex(record),
            AgentKind::Pi => self.pi(record),
            AgentKind::Gemini => gemini(record),
            AgentKind::Copilot => self.copilot(record),
            AgentKind::Grok | AgentKind::Cursor => grok(record),
            AgentKind::Opencode => opencode(record),
        };
        let is_counted = |entry: &Record| !matches!(entry, Record::Spent(spend) if spend.tokens.sum() == 0 && spend.micros.is_none());
        entries.into_iter().filter(is_counted).collect()
    }

    fn codex(&mut self, record: &Value) -> Vec<Record> {
        let Some(payload) = record.get("payload") else { return Vec::new() };
        let kind = text(payload, "/type").unwrap_or_default();
        let model =
            ["/model", "/model_name", "/info/model", "/info/model_name", "/info/metadata/model", "/metadata/model"];
        let model = model.iter().find_map(|path| text(payload, path)).map(str::to_owned);
        match (text(record, "/type").unwrap_or_default(), kind) {
            ("session_meta", _) => {
                self.is_paginated |= text(payload, "/history_mode") == Some("paginated");
                Vec::new()
            }
            ("turn_context", _) => {
                self.model = model.or(self.model.take());
                self.turn = text(payload, "/turn_id").map(str::to_owned);
                Vec::new()
            }
            ("event_msg", "user_message") if !self.is_paginated => {
                text(payload, "/message").and_then(asked).into_iter().collect()
            }
            ("event_msg", "agent_message") if !self.is_paginated => {
                text(payload, "/message").and_then(|text| said(None, text)).into_iter().collect()
            }
            ("event_msg", "item_completed") if self.is_paginated => {
                let item = &payload["item"];
                let words = blocks(item.get("content"), &["text", "input_text", "output_text", "Text"]);
                match text(item, "/type") {
                    Some("UserMessage") => asked(&words).into_iter().collect(),
                    Some("AgentMessage") => said(None, &words).into_iter().collect(),
                    _ => Vec::new(),
                }
            }
            ("event_msg", "token_count") => {
                let model = model.or_else(|| self.model.clone());
                self.codex_spend(payload, model, time(record)).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// The rules are those of Orca, `src/main/codex-usage/codex-usage-token-delta.ts`: sums are repeated, begin anew after
    /// the conversation was summarized, and older ones arrive late.
    fn codex_spend(&mut self, payload: &Value, model: Option<String>, at: Option<Millis>) -> Option<Record> {
        let counters = |name: &str| {
            let usage = payload.pointer(name).filter(|usage| usage.is_object())?;
            let cached = number(usage, "/cached_input_tokens").max(number(usage, "/cache_read_input_tokens"));
            let (output, thoughts) = (number(usage, "/output_tokens"), number(usage, "/reasoning_output_tokens"));
            Some([number(usage, "/input_tokens"), cached, output, thoughts])
        };
        let (total, last) = (counters("/info/total_token_usage"), counters("/info/last_token_usage"));
        let sum = |counters: [u64; 4]| counters.into_iter().fold(0, u64::saturating_add);
        let has_dropped = |total: [u64; 4], before: [u64; 4]| total.iter().zip(before).any(|(now, then)| *now < then);
        let used = match (total, last, self.total) {
            (Some(total), _, Some(before)) if total == before => return None,
            (Some(total), Some(last), Some(before)) if has_dropped(total, before) => {
                let (now, then) = (sum(total), sum(before));
                let is_late = now.saturating_mul(100) >= then.saturating_mul(98)
                    || now.saturating_add(sum(last).saturating_mul(2)) >= then;
                if is_late {
                    return None;
                }
                last
            }
            (Some(_), Some(last), _) => last,
            (Some(total), None, Some(before)) if has_dropped(total, before) => {
                self.total = Some(total);
                return None;
            }
            (Some(total), None, before) => {
                let before = before.unwrap_or_default();
                std::array::from_fn(|at| total[at].saturating_sub(before[at]))
            }
            (None, Some(last), before) => {
                self.total = before.map(|before| std::array::from_fn(|at| before[at].saturating_add(last[at])));
                last
            }
            (None, None, _) => return None,
        };
        self.total = total.or(self.total);
        let [input, cached, output, _] = used;
        let cached = cached.min(input);
        let tokens = Tokens { input: input - cached, cached, output, ..Tokens::default() };
        let turn = self.turn.clone().filter(|_| total.is_some()).or_else(|| at.map(|at| at.to_string()));
        let key = turn.map(|turn| format!("{turn} {total:?} {last:?}"));
        Some(Record::Spent(Spend { key, turn: self.turn.clone(), at, model, tokens, micros: None, mode: Mode::Usual }))
    }

    fn pi(&mut self, record: &Value) -> Vec<Record> {
        let message = &record["message"];
        match (text(record, "/type"), text(message, "/role")) {
            (Some("model_change"), _) => {
                let model = text(record, "/modelId").or_else(|| text(record, "/model"));
                self.model = model.map(str::to_owned).or(self.model.take());
                Vec::new()
            }
            (Some("message"), Some("user")) => asked(&blocks(message.get("content"), &["text"])).into_iter().collect(),
            (Some("message"), Some("assistant")) => {
                let usage = &message["usage"];
                let tokens = Tokens {
                    input: number(usage, "/input"),
                    cached: number(usage, "/cacheRead"),
                    written: number(usage, "/cacheWrite"),
                    written_long: 0,
                    output: number(usage, "/output"),
                };
                let spend = Spend {
                    key: text(record, "/id").map(str::to_owned),
                    turn: None,
                    at: time(record).or_else(|| time(message)),
                    model: text(message, "/model").map(str::to_owned).or_else(|| self.model.clone()),
                    tokens,
                    micros: dollars(usage.pointer("/cost/total")),
                    mode: Mode::Usual,
                };
                let said = said(None, &blocks(message.get("content"), &["text"]));
                said.into_iter().chain([Record::Spent(spend)]).collect()
            }
            _ => Vec::new(),
        }
    }

    fn copilot(&mut self, record: &Value) -> Vec<Record> {
        let data = &record["data"];
        if text(record, "/agentId").is_some() || text(data, "/parentToolCallId").is_some() {
            return Vec::new();
        }
        let content = text(data, "/content");
        match text(record, "/type").unwrap_or_default() {
            "user.message" if !text(data, "/source").is_some_and(|source| source.starts_with("agent-")) => {
                content.and_then(asked).into_iter().collect()
            }
            "assistant.message" => content.and_then(|text| said(None, text)).into_iter().collect(),
            "session.shutdown" => {
                // One with a snapshot counts everything since the beginning, and takes the place of the one before.
                let is_whole = data.get("accountingSnapshot").is_some_and(|snapshot| !snapshot.is_null());
                let models = data.get("modelMetrics").and_then(Value::as_object).into_iter().flatten();
                let spend = |(model, metrics): (&String, &Value)| {
                    let usage = &metrics["usage"];
                    let cached = number(usage, "/cacheReadTokens").min(number(usage, "/inputTokens"));
                    let input = number(usage, "/inputTokens") - cached;
                    let tokens = Tokens { input, cached, output: number(usage, "/outputTokens"), ..Tokens::default() };
                    let one = text(record, "/id").filter(|_| !is_whole).unwrap_or("all");
                    let key = Some(format!("{one} {model}"));
                    Record::Spent(Spend {
                        key,
                        turn: None,
                        at: time(record),
                        model: Some(model.clone()),
                        tokens,
                        micros: None,
                        mode: Mode::Sum,
                    })
                };
                models.map(spend).collect()
            }
            _ => Vec::new(),
        }
    }
}

fn claude(record: &Value) -> Vec<Record> {
    let message = &record["message"];
    let is = |name: &str| record.get(name).and_then(Value::as_bool) == Some(true);
    match text(record, "/type").unwrap_or_default() {
        "user" => {
            let is_own = is("isMeta") || is("isSynthetic") || is("isCompactSummary") || is("isSidechain");
            let content = message.get("content");
            let is_result = |block: &Value| block["type"] == "tool_result" || block.get("tool_use_id").is_some();
            let has_result = content.and_then(Value::as_array).is_some_and(|blocks| blocks.iter().any(is_result));
            if is_own || has_result || text(record, "/origin/kind") == Some("task-notification") {
                return Vec::new();
            }
            asked(&blocks(content, &["text"])).into_iter().collect()
        }
        // What was typed while it worked is only here.
        "attachment" => {
            let attachment = &record["attachment"];
            let is_prompt = attachment["type"] == "queued_command" && attachment["commandMode"] == "prompt";
            let is_human = text(attachment, "/origin/kind").is_none_or(|kind| kind == "human");
            let prompt = blocks(attachment.get("prompt").filter(|_| is_prompt && is_human), &["text"]);
            asked(&prompt).into_iter().collect()
        }
        "assistant" if text(message, "/model") != Some("<synthetic>") => {
            let usage = &message["usage"];
            let written = number(usage, "/cache_creation_input_tokens");
            let written_long = number(usage, "/cache_creation/ephemeral_1h_input_tokens").min(written);
            let tokens = Tokens {
                input: number(usage, "/input_tokens"),
                cached: number(usage, "/cache_read_input_tokens"),
                written: written - written_long,
                written_long,
                output: number(usage, "/output_tokens"),
            };
            let id = text(message, "/id");
            let key = match (id, text(record, "/requestId")) {
                (Some(id), Some(request)) => Some(format!("{id}:{request}")),
                (Some(id), None) => Some(id.to_owned()),
                (None, _) => text(record, "/uuid").map(str::to_owned),
            };
            let model = text(message, "/model").map(str::to_owned);
            let mode = if text(usage, "/speed") == Some("fast") { Mode::Fast } else { Mode::Usual };
            let spend = Record::Spent(Spend { key, turn: None, at: time(record), model, tokens, micros: None, mode });
            // What a subagent says is not said to the user.
            let words = blocks(message.get("content").filter(|_| !is("isSidechain")), &["text"]);
            said(None, &words).into_iter().chain([spend]).collect()
        }
        _ => Vec::new(),
    }
}

/// One element of `messages`, or one line in newer versions.
fn gemini(record: &Value) -> Vec<Record> {
    let words = blocks(record.get("content"), &["text"]);
    match text(record, "/type").unwrap_or_default() {
        "user" => asked(&words).into_iter().collect(),
        "gemini" => {
            let (id, usage) = (text(record, "/id"), &record["tokens"]);
            let cached = number(usage, "/cached").min(number(usage, "/input"));
            let tokens = Tokens {
                input: number(usage, "/input") - cached + number(usage, "/tool"),
                cached,
                output: number(usage, "/output") + number(usage, "/thoughts"),
                ..Tokens::default()
            };
            let model = text(record, "/model").map(str::to_owned);
            let key = id.map(str::to_owned);
            let spend = Record::Spent(Spend {
                key,
                turn: None,
                at: time(record),
                model,
                tokens,
                micros: None,
                mode: Mode::Usual,
            });
            said(id, &words).into_iter().chain([spend]).collect()
        }
        _ => Vec::new(),
    }
}

/// Grok and Cursor, which have the same form since they are one program.
fn grok(record: &Value) -> Vec<Record> {
    let message = record.get("message").unwrap_or(record);
    let role = text(record, "/type").or_else(|| text(record, "/role")).unwrap_or_default();
    let words = blocks(message.get("content"), &["text"]);
    match role {
        "user" if text(record, "/synthetic_reason").is_none() => asked(&words).into_iter().collect(),
        "assistant" => said(None, &words).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// A row of its database: `data`, with the texts of its parts in `text`.
fn opencode(record: &Value) -> Vec<Record> {
    let data = &record["data"];
    let words = text(record, "/text").unwrap_or_default();
    match text(data, "/role").or_else(|| text(record, "/type")).unwrap_or_default() {
        "user" => asked(words).into_iter().collect(),
        "assistant" => {
            let usage = &data["tokens"];
            let tokens = Tokens {
                input: number(usage, "/input"),
                cached: number(usage, "/cache/read"),
                written: number(usage, "/cache/write"),
                written_long: 0,
                output: number(usage, "/output") + number(usage, "/reasoning"),
            };
            let model = ["/modelID", "/modelId", "/model/id", "/model/modelID"];
            let spend = Spend {
                key: text(record, "/id").map(str::to_owned),
                turn: None,
                at: record.get("time").and_then(Value::as_u64),
                model: model.iter().find_map(|path| text(data, path)).map(str::to_owned),
                tokens,
                micros: dollars(data.get("cost")),
                mode: Mode::Usual,
            };
            said(None, words).into_iter().chain([Record::Spent(spend)]).collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    fn read(kind: AgentKind, records: &[Value]) -> Vec<Record> {
        let mut reader = Reader::new(kind);
        records.iter().flat_map(|record| reader.read(record)).collect()
    }

    fn words(kind: AgentKind, records: &[Value]) -> Vec<String> {
        let words = |record| match record {
            Record::Asked(text) => Some(format!("asked {text}")),
            Record::Said { text, .. } => Some(format!("said {text}")),
            Record::Spent(_) | Record::Opened => None,
        };
        read(kind, records).into_iter().filter_map(words).collect()
    }

    fn spends(kind: AgentKind, records: &[Value]) -> Vec<(Tokens, Option<String>)> {
        let spend = |record| match record {
            Record::Spent(spend) => Some((spend.tokens, spend.model)),
            _ => None,
        };
        read(kind, records).into_iter().filter_map(spend).collect()
    }

    #[rstest]
    #[case::typed(json!({"type": "user", "message": {"content": "mend it"}}), &["asked mend it"])]
    #[case::blocks(
        json!({"type": "user", "message": {"content": [{"type": "text", "text": "a"}, {"type": "image"}]}}), &["asked a"])]
    #[case::result_of_a_tool(
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t", "content": "x"}]}}), &[])]
    #[case::summary(json!({"type": "user", "isCompactSummary": true, "message": {"content": "so far"}}), &[])]
    #[case::own_command(
        json!({"type": "user", "message": {"content": "<command-name>/model</command-name>"}}), &[])]
    #[case::tag_of_the_user(json!({"type": "user", "message": {"content": "<div> is wrong"}}), &["asked <div> is wrong"])]
    #[case::typed_while_it_worked(
        json!({"type": "attachment", "attachment": {"type": "queued_command", "commandMode": "prompt", "prompt": "also b"}}),
        &["asked also b"])]
    #[case::answer(
        json!({"type": "assistant", "message": {"model": "m", "content": [
            {"type": "thinking", "thinking": "hm"}, {"type": "text", "text": "done"}]}}), &["said done"])]
    #[case::repair(
        json!({"type": "assistant", "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "x"}]}}), &[])]
    #[case::subagent(
        json!({"type": "assistant", "isSidechain": true, "message": {"content": [{"type": "text", "text": "x"}]}}), &[])]
    fn given_record_of_claude_when_reading_then_only_words_between_it_and_the_user_count(
        #[case] record: Value,
        #[case] expected: &[&str],
    ) {
        // Given
        let records = [record];

        // When
        let words = words(AgentKind::Claude, &records);

        // Then
        assert_eq!(words, expected);
    }

    #[rstest]
    #[case::codex(AgentKind::Codex, &[
        json!({"type": "event_msg", "payload": {"type": "user_message", "message": "mend it"}}),
        json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"text": "mend it"}]}}),
        json!({"type": "event_msg", "payload": {"type": "agent_message", "message": "done"}}),
    ])]
    #[case::codex_with_pages(AgentKind::Codex, &[
        json!({"type": "session_meta", "payload": {"history_mode": "paginated"}}),
        json!({"type": "event_msg", "payload": {"type": "user_message", "message": "mend it"}}),
        json!({"type": "event_msg", "payload": {"type": "item_completed",
            "item": {"type": "UserMessage", "content": [{"type": "text", "text": "mend it"}]}}}),
        json!({"type": "event_msg", "payload": {"type": "item_completed",
            "item": {"type": "AgentMessage", "content": [{"type": "Text", "text": "done"}]}}}),
    ])]
    #[case::pi(AgentKind::Pi, &[
        json!({"type": "message", "message": {"role": "user", "content": [{"type": "text", "text": "mend it"}]}}),
        json!({"type": "message", "message": {"role": "toolResult", "content": [{"type": "text", "text": "x"}]}}),
        json!({"type": "message", "message": {"role": "assistant", "content": [{"type": "text", "text": "done"}]}}),
    ])]
    #[case::gemini(AgentKind::Gemini, &[
        json!({"type": "user", "content": [{"text": "<session_context>x</session_context>"}]}),
        json!({"type": "user", "content": [{"text": "mend it"}]}),
        json!({"type": "gemini", "id": "1", "content": "done"}),
    ])]
    #[case::copilot(AgentKind::Copilot, &[
        json!({"type": "user.message", "data": {"content": "mend it", "transformedContent": "x"}}),
        json!({"type": "user.message", "data": {"content": "x", "source": "agent-1"}}),
        json!({"type": "assistant.message", "agentId": "a", "data": {"content": "x"}}),
        json!({"type": "assistant.message", "data": {"content": "done"}}),
    ])]
    #[case::grok(AgentKind::Grok, &[
        json!({"type": "user", "content": "<user_info>x</user_info>"}),
        json!({"type": "user", "content": "x", "synthetic_reason": "reminder"}),
        json!({"type": "user", "content": [{"type": "text", "text": "<user_query>\nmend it\n</user_query>"}]}),
        json!({"type": "assistant", "content": "done"}),
    ])]
    #[case::grok_of_today(AgentKind::Cursor, &[
        json!({"role": "user", "message": {"content": [{"type": "text", "text": "<timestamp>1</timestamp><user_query>mend it</user_query>"}]}}),
        json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "done"}]}}),
    ])]
    #[case::opencode(AgentKind::Opencode, &[
        json!({"id": "1", "text": "mend it", "data": {"role": "user"}}),
        json!({"id": "2", "text": "done", "type": "assistant", "data": {}}),
    ])]
    fn given_conversation_of_an_agent_when_reading_then_it_has_the_request_and_the_answer(
        #[case] kind: AgentKind,
        #[case] records: &[Value],
    ) {
        // Given
        let records = records.to_vec();

        // When
        let words = words(kind, &records);

        // Then
        assert_eq!(words, ["asked mend it", "said done"]);
    }

    fn told(total: Option<[u64; 3]>, last: Option<[u64; 3]>) -> Value {
        let usage = |[input, cached, output]: [u64; 3]| json!({"input_tokens": input, "cached_input_tokens": cached, "output_tokens": output});
        let info = json!({"total_token_usage": total.map(usage), "last_token_usage": last.map(usage)});
        json!({"type": "event_msg", "timestamp": "2026-01-01T00:00:00Z", "payload": {"type": "token_count", "info": info}})
    }

    #[rstest]
    #[case::told_again(&[told(Some([10, 4, 2]), Some([10, 4, 2])), told(Some([10, 4, 2]), Some([10, 4, 2]))], [6, 4, 2])]
    #[case::grows(&[told(Some([10, 4, 2]), Some([10, 4, 2])), told(Some([25, 10, 3]), Some([15, 6, 1]))], [15, 10, 3])]
    #[case::sums_alone(&[told(Some([10, 4, 2]), None), told(Some([25, 10, 3]), None)], [15, 10, 3])]
    #[case::older_one_is_late(
        &[told(Some([1000, 0, 0]), Some([1000, 0, 0])), told(Some([990, 0, 0]), Some([5, 0, 0]))], [1000, 0, 0])]
    #[case::begins_anew(
        &[told(Some([1000, 0, 0]), Some([1000, 0, 0])), told(Some([50, 0, 0]), Some([50, 0, 0]))], [1050, 0, 0])]
    fn given_sums_of_codex_when_adding_up_then_nothing_counts_twice(
        #[case] records: &[Value],
        #[case] expected: [u64; 3],
    ) {
        // Given
        let [input, cached, output] = expected;

        // When
        let spends = spends(AgentKind::Codex, records);

        // Then
        let sum = spends.into_iter().fold(Tokens::default(), |sum, (tokens, _)| sum.plus(tokens));
        assert_eq!(sum, Tokens { input, cached, output, ..Tokens::default() });
    }

    #[test]
    fn given_answer_of_claude_when_reading_then_what_was_written_to_the_cache_is_told_apart() {
        // Given
        let usage = json!({"input_tokens": 1, "output_tokens": 2, "cache_read_input_tokens": 3,
            "cache_creation_input_tokens": 10, "cache_creation": {"ephemeral_1h_input_tokens": 4}});
        let record = json!({"type": "assistant", "requestId": "r", "timestamp": "2026-12-25T10:00:00.123Z",
            "message": {"id": "m", "model": "claude-x", "usage": usage}});

        // When
        let records = read(AgentKind::Claude, &[record]);

        // Then
        let tokens = Tokens { input: 1, cached: 3, written: 6, written_long: 4, output: 2 };
        let (key, model) = (Some("m:r".to_owned()), Some("claude-x".to_owned()));
        assert_eq!(
            records,
            [Record::Spent(Spend {
                key,
                turn: None,
                at: Some(1_798_192_800_123),
                model,
                tokens,
                micros: None,
                mode: Mode::Usual
            })]
        );
    }

    #[test]
    fn given_answer_of_pi_that_names_its_price_when_reading_then_that_is_what_it_cost() {
        // Given
        let usage = json!({"input": 5, "output": 6, "cacheRead": 7, "cacheWrite": 8, "cost": {"total": 0.0125}});
        let record = json!({"type": "message", "message": {"role": "assistant", "model": "m", "usage": usage}});

        // When
        let records = read(AgentKind::Pi, &[record]);

        // Then
        let tokens = Tokens { input: 5, cached: 7, written: 8, written_long: 0, output: 6 };
        let spend = Spend {
            key: None,
            turn: None,
            at: None,
            model: Some("m".into()),
            tokens,
            micros: Some(12_500),
            mode: Mode::Usual,
        };
        assert_eq!(records, [Record::Spent(spend)]);
    }

    #[rstest]
    #[case::begin("1970-01-01T00:00:00Z", Some(0))]
    #[case::day_that_is_rare("2024-02-29T12:30:15.500Z", Some(1_709_209_815_500))]
    #[case::other_zone("2024-02-29T12:30:15+09:00", None)]
    #[case::nonsense("2024-13-01T00:00:00Z", None)]
    #[case::other_letters("\u{ac00}024-02-29T12:30:15Z", None)]
    fn given_time_in_a_transcript_when_reading_then_it_is_the_same_moment(
        #[case] text: &str,
        #[case] expected: Option<u64>,
    ) {
        // Given
        let text = text.to_owned();

        // When
        let time = instant(&text);

        // Then
        assert_eq!(time, expected);
    }
}
