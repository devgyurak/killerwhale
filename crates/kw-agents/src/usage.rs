//! Asks the agent programs how much of the plan is used. Each one asks its provider with its own account, which we never
//! see. An error says why there is no answer.

use std::io::{BufRead, Read};
use std::time::Duration;

use kw_core::agent::AgentKind;
use kw_core::limits::Limits;
use kw_core::project::Millis;
use serde_json::{Value, json};

use crate::rpc::{self, Talk};
use crate::shell::{LoginShell, run};

/// The provider is asked meanwhile.
const TIMEOUT: Duration = Duration::from_secs(20);
/// The first version of OpenCode that can be asked.
const OPENCODE: [u32; 2] = [2, 2];
const MOST_IN_A_FRAME: usize = 1 << 20;

fn output(shell: &LoginShell, command: &[&str]) -> Result<String, String> {
    // The arguments are not a part of the script.
    let output = run(&mut shell.script(r#""$@""#, "$argv", command), b"", TIMEOUT);
    output
        .map(|output| String::from_utf8_lossy(&output).into_owned())
        .map_err(|e| format!("{}: {e}", command.join(" ")))
}

/// The first object in what a program has printed. Startup files of the shell may print before it.
fn object_in(output: &str) -> Option<Value> {
    let starts = output.match_indices('{').map(|(at, _)| at).filter(|at| *at == 0 || output[..*at].ends_with('\n'));
    let read = |at: usize| serde_json::Deserializer::from_str(&output[at..]).into_iter().next()?.ok();
    starts.filter_map(read).next()
}

/// `usage` of a program that does not know it would be the prompt of a new conversation, so its help is asked first.
fn has_usage(help: &str) -> bool {
    let is_own =
        |line: &str| line.trim_start().starts_with("Usage:") && line.split_whitespace().nth(2) == Some("usage");
    help.lines().any(is_own) && help.contains("--json")
}

pub(crate) fn grok(shell: &LoginShell, kind: AgentKind, now: Millis) -> Result<Limits, String> {
    let program = kind.program();
    if !output(shell, &[program, "usage", "--help"]).is_ok_and(|help| has_usage(&help)) {
        return Err("this version does not tell".into());
    }
    let answer = object_in(&output(shell, &[program, "usage", "--json"])?).ok_or("it did not tell")?;
    Limits::from_grok(kind, &answer, now).ok_or_else(|| "nobody has signed in with a plan".into())
}

fn is_since(version: &str, first: [u32; 2]) -> bool {
    let version =
        version.lines().filter_map(|line| line.split_whitespace().next_back()).rfind(|word| word.contains('.'));
    let mut numbers = version.unwrap_or_default().trim_start_matches('v').split('.').map(|part| part.parse().ok());
    let version = [numbers.next().flatten().unwrap_or(0), numbers.next().flatten().unwrap_or(0)];
    version >= first
}

pub(crate) fn opencode(shell: &LoginShell, now: Millis) -> Result<Limits, String> {
    if !is_since(&output(shell, &["opencode", "--version"])?, OPENCODE) {
        return Err(format!("it tells since version {}.{}", OPENCODE[0], OPENCODE[1]));
    }
    let answer = output(shell, &["opencode", "api", "get", "/api/experimental/usage/limits"])?;
    let answer = object_in(&answer).ok_or("it did not tell")?;
    Limits::from_opencode(&answer, now).ok_or_else(|| "it tells only about the plan OpenCode Go".into())
}

/// A message with its length before it, as language servers write them. None at the end.
fn framed(input: &mut dyn BufRead) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = Vec::new();
        if input.take(4096).read_until(b'\n', &mut line).ok()? == 0 {
            return None;
        }
        let line = String::from_utf8_lossy(&line);
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse().ok().filter(|length| *length <= MOST_IN_A_FRAME)?);
        } else if let (Some(length), true) = (length, line.trim().is_empty()) {
            let mut body = vec![0; length];
            input.read_exact(&mut body).ok()?;
            return Some(serde_json::from_slice(&body).unwrap_or(Value::Null));
        }
    }
}

pub(crate) fn copilot(shell: &LoginShell, now: Millis) -> Result<Limits, String> {
    let command = ["copilot", "--headless", "--no-auto-update", "--stdio"];
    let mut talk = Talk::open(&mut shell.script(r#"exec "$@""#, "exec $argv", &command), TIMEOUT, framed)?;
    let mut say = |id: u32, method: &str| {
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {}}).to_string();
        talk.write(&format!("Content-Length: {}\r\n\r\n{message}", message.len()))
    };
    // Whether it wants the first one depends on the version, and a refusal changes nothing.
    say(1, "connect")?;
    say(2, "account.getQuota")?;
    Limits::from_copilot(&talk.answer(2)?, now).ok_or_else(|| "the plan has no limits".into())
}

/// Starts Claude Code without anything of the user's that could run, such as hooks and servers, and without a conversation:
/// it ends before it gets a prompt. The name of the question is declared in the SDK of Anthropic, as an experiment.
const CLAUDE: [&str; 12] = [
    "claude",
    "-p",
    "--safe-mode",
    "--strict-mcp-config",
    "--no-session-persistence",
    "--tools",
    "",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
];

/// A function of the user with the name of the program could add options of its own.
const PROGRAM_ITSELF: &str = r#"unset -f "$1" 2>/dev/null; exec "$@""#;

pub(crate) fn claude(shell: &LoginShell, now: Millis) -> Result<Limits, String> {
    let mut command = shell.script(PROGRAM_ITSELF, "functions -e $argv[1]; exec $argv", &CLAUDE);
    let mut talk = Talk::open(&mut command, TIMEOUT, rpc::line)?;
    let answer = usage_of_claude(&mut talk);
    talk.end();
    let usage = answer?;
    if usage.get("rate_limits_available").and_then(Value::as_bool) != Some(true) {
        return Err("nobody has signed in with a plan".into());
    }
    Limits::from_claude_usage(&usage, now).ok_or_else(|| "it does not know them now".into())
}

fn usage_of_claude(talk: &mut Talk) -> Result<Value, String> {
    let request = json!({"subtype": "get_usage", "skip_behaviors": true});
    // Fails when it has ended already, as a version does that does not know one of the options.
    let _ = talk.write(&format!("{}\n", json!({"type": "control_request", "request_id": "usage", "request": request})));
    loop {
        let mut message = talk.next()?;
        let mut response = message.get_mut("response").map(Value::take).unwrap_or_default();
        if response.get("request_id").and_then(Value::as_str) == Some("usage") {
            let is_answer = response.get("subtype").and_then(Value::as_str) == Some("success");
            let usage = response.get_mut("response").filter(|_| is_answer).map(Value::take);
            return usage.ok_or_else(|| "this version does not tell".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::its_own("Print your plan's usage limit\n\nUsage: grok usage [OPTIONS]\n --json  As JSON", true)]
    #[case::help_of_the_whole_program("Usage: cursor-agent [options] [command] [prompt...]\n --json", false)]
    #[case::without_json("Usage: grok usage [SESSION_ID]", false)]
    fn given_help_of_a_program_when_reading_then_only_its_own_command_counts(
        #[case] help: &str,
        #[case] expected: bool,
    ) {
        // Given
        let help = format!("welcome\n{help}\n");

        // When
        let found = has_usage(&help);

        // Then
        assert_eq!(found, expected);
    }

    #[rstest]
    #[case("2.0.25\n", false)]
    #[case("welcome v9.9 !\n2.2.0\n", true)]
    #[case("opencode v2.10.1\n", true)]
    #[case("3.0.0-beta.1", true)]
    #[case("1.19.6", false)]
    #[case("", false)]
    fn given_version_when_comparing_then_its_numbers_count(#[case] version: &str, #[case] expected: bool) {
        // Given
        let first = [2, 2];

        // When
        let is_new = is_since(version, first);

        // Then
        assert_eq!(is_new, expected);
    }

    #[test]
    fn given_greeting_before_an_answer_of_several_lines_when_reading_then_the_answer_is_found() {
        // Given
        let output = "hi {you}\n{broken\n{\n  \"status\": \"ok\"\n}\nbye\n";

        // When
        let found = object_in(output);

        // Then
        assert_eq!(found, Some(json!({"status": "ok"})));
    }

    #[rstest]
    #[case::greeting("welcome\nContent-Length: 8\r\nX-Other: 1\r\n\r\n{\"id\":2}", Some(json!({"id": 2})))]
    #[case::cut_off("Content-Length: 80\r\n\r\n{\"id\":2}", None)]
    #[case::endless("Content-Length: 99999999999\r\n\r\n{\"id\":2}", None)]
    fn given_message_with_its_length_when_reading_then_it_is_whole_or_nothing(
        #[case] text: &str,
        #[case] expected: Option<Value>,
    ) {
        // Given
        let mut input = std::io::Cursor::new(text);

        // When
        let message = framed(&mut input);

        // Then
        assert_eq!(message, expected);
    }
}
