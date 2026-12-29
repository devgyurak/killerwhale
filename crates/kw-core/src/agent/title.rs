//! Reads the activity of an agent from the title it gives its terminal. Used when it has no hooks.
//! Rules from Orca `src/shared/agent-status/title/agent-title-status.ts`.

use super::{AgentKind, Need, Signal};

fn is_spinner(c: char) -> bool {
    matches!(c, '\u{2801}'..='\u{28ff}' | '◐'..='◓')
}

const WAITING: &[&str] = &["action required", "permission", "waiting"];

/// Does the title tell when the agent asks something? The others look like they rest.
pub fn title_shows_questions(kind: AgentKind) -> bool {
    matches!(kind, AgentKind::Codex | AgentKind::Gemini)
}

/// Does the title also tell that the agent rests? Otherwise the last sign of work in it can be old.
pub fn title_shows_rest(kind: AgentKind) -> bool {
    matches!(kind, AgentKind::Claude | AgentKind::Codex | AgentKind::Pi | AgentKind::Opencode | AgentKind::Gemini)
}

/// None when the title says nothing about activity.
pub fn read_title(kind: AgentKind, title: &str) -> Option<Signal> {
    let title = title.trim();
    let first = title.chars().next()?;
    if kind == AgentKind::Gemini {
        return match first {
            '✦' => Some(Signal::Working),
            '✋' => Some(Signal::NeedsYou(Need::Permission)),
            '◇' => Some(Signal::Resting),
            _ => None,
        };
    }
    let lower = title.to_lowercase();
    // At the end only: a folder or conversation may be called anything.
    if WAITING.iter().any(|word| lower.ends_with(word)) && !matches!(kind, AgentKind::Claude | AgentKind::Pi) {
        return Some(Signal::NeedsYou(Need::Permission));
    }
    if title.chars().take(3).any(is_spinner) {
        return Some(Signal::Working);
    }
    match kind {
        AgentKind::Claude => (first == '✳').then_some(Signal::Resting),
        // These name the terminal after the conversation or folder when they rest.
        AgentKind::Codex | AgentKind::Pi | AgentKind::Opencode => Some(Signal::Resting),
        _ => None,
    }
}

/// What a harness wrote in its terminal title about its work, without the mark of what it does. None when the title
/// says nothing about the work, such as the name of the agent, its state, or a folder.
pub fn summary(kind: AgentKind, title: &str) -> Option<String> {
    summary_with(kind, title, &[])
}

/// The summary, knowing the folders it may stand for so that a title that only names one of them is no summary.
pub fn summary_with(kind: AgentKind, title: &str, folders: &[&str]) -> Option<String> {
    if kind == AgentKind::Gemini && title.trim_start().starts_with(['✦', '✋', '◇', '\u{23f2}']) {
        return None;
    }
    let braille = title.trim_start().chars().next().is_some_and(|c| ('\u{2800}'..='\u{28ff}').contains(&c));
    let stripped = without_activity(title);
    let text = stripped.trim();
    if text.is_empty() {
        return None;
    }
    let text =
        if kind == AgentKind::Opencode { text.strip_prefix("OC |").map(str::trim_start).unwrap_or(text) } else { text };
    if kind == AgentKind::Pi
        && let Some(parsed) = pi_summary(text, folders, braille)
    {
        return parsed;
    }
    let lower = text.to_lowercase();
    if is_unusable(kind, &lower) {
        return None;
    }
    Some(text.to_owned())
}

/// Orca: `parsePiCompatibleTitleLabel`. Pi emits "brand separator [session - ]folder". The outer option says whether
/// this is a Pi title at all; the inner option is its summary, or none when only brand, state, or folder is left.
fn pi_summary(text: &str, folders: &[&str], compaction: bool) -> Option<Option<String>> {
    let rest = if let Some(rest) = text.strip_prefix('π') {
        rest
    } else if let Some(prefix) = text.get(..2)
        && prefix.eq_ignore_ascii_case("pi")
        && pi_boundary(&text[2..])
    {
        &text[2..]
    } else if let Some(prefix) = text.get(..3)
        && prefix.eq_ignore_ascii_case("omp")
        && pi_boundary(&text[3..])
    {
        &text[3..]
    } else {
        return None;
    };
    let synthetic = rest.trim_start();
    let synthetic_lower = synthetic.to_lowercase();
    if synthetic.is_empty() || matches!(synthetic_lower.as_str(), "ready" | "idle" | "done" | "- action required") {
        return Some(None);
    }
    let body = if let Some(after) = rest.strip_prefix(':') {
        if !(after.is_empty() || after.starts_with(char::is_whitespace)) {
            return None;
        }
        after.trim()
    } else {
        let space = rest.chars().next().filter(|c| c.is_whitespace())?;
        let after = rest.strip_prefix(space)?;
        let mut chars = after.chars();
        let separator = chars.next()?;
        if separator == '~' && !compaction {
            return Some(None);
        }
        let is_separator =
            matches!(separator, '!' | '>' | ':' | '-') || is_spinner(separator) || compaction && separator == '~';
        if !is_separator {
            return None;
        }
        let after_separator = chars.as_str();
        if !(after_separator.is_empty() || after_separator.starts_with(char::is_whitespace)) {
            return None;
        }
        after_separator.trim()
    };
    if body.is_empty() {
        return Some(None);
    }
    if folders.contains(&body) {
        return Some(None);
    }
    let label = folders
        .iter()
        .find_map(|folder| {
            let suffix = format!(" - {folder}");
            body.strip_suffix(&suffix).map(str::trim).filter(|session| !session.is_empty())
        })
        .unwrap_or(body);
    if folders.contains(&label) || is_unusable(AgentKind::Pi, &label.to_lowercase()) {
        return Some(None);
    }
    Some(Some(label.to_owned()))
}

/// A brand is followed by a separator or the end, not by more letters as in `pilot` or `omp-harness`.
fn pi_boundary(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || c == ':')
}

/// The title without the mark of what the agent does.
pub fn plain_title(title: &str) -> String {
    without_activity(title).trim().to_owned()
}

fn is_activity(c: char) -> bool {
    is_spinner(c) || matches!(c, '✳' | '✦' | '⏲' | '◇' | '✋' | '▲' | '✓' | '⏳' | '⚠' | '\u{fe0f}')
}

fn without_activity(title: &str) -> String {
    let mut text = title.trim();
    loop {
        if let Some(rest) = text.strip_prefix(". ").or_else(|| text.strip_prefix("* ")) {
            text = rest.trim_start();
            continue;
        }
        let end = text.char_indices().find(|(_, c)| !is_activity(*c)).map_or(text.len(), |(at, _)| at);
        if end == 0 {
            break;
        }
        text = text[end..].trim_start();
    }
    without_segment_spinners(text)
}

/// Removes a spinner after a segment separator, as in `ZC | ⠋ Thinking`.
fn without_segment_spinners(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('|') {
        out.push_str(&rest[..=at]);
        let after = &rest[at + 1..];
        let trimmed = after.trim_start();
        out.push_str(&after[..after.len() - trimmed.len()]);
        if trimmed.chars().next().is_some_and(is_spinner) {
            let end = trimmed.char_indices().find(|(_, c)| !is_spinner(*c)).map_or(trimmed.len(), |(at, _)| at);
            rest = trimmed[end..].trim_start();
        } else {
            rest = trimmed;
        }
    }
    out.push_str(rest);
    out
}

fn is_agent_word(word: &str, aliases: &[&str]) -> bool {
    let word = word.trim_matches(|c: char| matches!(c, '\'' | '"' | ',' | ';' | '(' | ')'));
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let simple = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".cmd")).unwrap_or(base);
    let spaced = simple.replace(['-', '_'], " ");
    aliases.iter().any(|alias| alias.eq_ignore_ascii_case(simple) || alias.eq_ignore_ascii_case(&spaced))
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else { return false };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
}

fn is_unusable(kind: AgentKind, lower: &str) -> bool {
    let aliases: &[&str] = match kind {
        AgentKind::Claude => &["claude code", "claude"],
        AgentKind::Codex => &["codex"],
        AgentKind::Grok => &["cursor agent", "cursor-agent", "cursor", "grok"],
        AgentKind::Pi => &["pi"],
        AgentKind::Gemini => &["gemini cli", "gemini"],
        AgentKind::Opencode => &["opencode"],
        AgentKind::Copilot => &["github copilot", "copilot"],
    };
    let states = ["ready", "idle", "done", "working", "thinking", "running"];
    let state_with_context = |text: &str| {
        ["ready", "idle", "done"].iter().any(|base| {
            text == *base
                || text
                    .strip_prefix(base)
                    .and_then(|rest| rest.strip_prefix(" ("))
                    .is_some_and(|inner| inner.strip_suffix(')').is_some_and(|inner| !inner.contains(['(', ')'])))
        })
    };
    if WAITING.contains(&lower) {
        return true;
    }
    if kind == AgentKind::Codex {
        let first = lower.split('|').next().unwrap_or(lower).trim();
        let state = first.trim_start_matches(|c: char| !c.is_alphanumeric());
        if state == "action required" || lower.ends_with(" - action required") || lower.starts_with("action required |")
        {
            return true;
        }
    }
    if state_with_context(lower) {
        return true;
    }
    if lower.split_whitespace().next().is_some_and(|token| {
        token.contains('@') && token.contains(':') && !token.starts_with('@') && !token.contains('/')
    }) {
        return true;
    }
    let words: Vec<_> = lower.split_whitespace().collect();
    let mut at = 0;
    while at < words.len() && is_env_assignment(words[at]) {
        at += 1;
    }
    if let Some(first) = words.get(at).copied() {
        let wrappers = [
            "sudo",
            "doas",
            "env",
            "caffeinate",
            "mise",
            "npx",
            "bunx",
            "pnpm",
            "yarn",
            "uvx",
            "pipx",
            "node",
            "python",
            "python3",
            "exec",
            "command",
            "nohup",
            "nice",
            "time",
            "xcrun",
            "arch",
        ];
        if wrappers.contains(&first) {
            let mut next = words[at + 1..].iter().skip_while(|word| {
                word.starts_with('-') || is_env_assignment(word) || first == "mise" && **word == "exec"
            });
            if next.next().is_some_and(|word| is_agent_word(word, aliases)) {
                return true;
            }
        }
        if is_agent_word(first, aliases) {
            let rest = words[at + 1..].join(" ");
            let command_like =
                rest.starts_with(['-', '/', '~', '\\', '.', '\'', '"', '`', '(']) || rest.contains(" --");
            if command_like {
                return true;
            }
        }
    }
    let is_identity = |identity: &str| {
        lower == identity
            || states.iter().any(|state| lower == format!("{identity} {state}"))
            || lower == format!("{identity} - action required")
    };
    if is_identity(&kind.label().to_lowercase()) || aliases.iter().any(|alias| is_identity(alias)) {
        return true;
    }
    if matches!(
        lower,
        "ready"
            | "idle"
            | "done"
            | "working"
            | "thinking"
            | "running"
            | "agent"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ksh"
            | "tcsh"
            | "csh"
            | "nu"
    ) {
        return true;
    }
    if lower.strip_prefix("terminal ").is_some_and(|nth| !nth.is_empty() && nth.chars().all(|c| c.is_ascii_digit())) {
        return true;
    }
    if kind == AgentKind::Claude && matches!(lower, "claude agents" | "\"claude\" agents" | "'claude' agents") {
        return true;
    }
    if lower.starts_with('~') || lower.starts_with('/') || lower.starts_with('\\') {
        return true;
    }
    let path = lower.as_bytes();
    if path.get(1) == Some(&b':') && matches!(path.get(2), Some(b'\\' | b'/')) {
        return true;
    }
    !lower.contains(char::is_whitespace) && (lower.contains('/') || lower.contains('\\'))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::braille(AgentKind::Claude, "⠂ Fix login", Some("Fix login"))]
    #[case::idle(AgentKind::Claude, "✳ Fix login", Some("Fix login"))]
    #[case::quarter(AgentKind::Claude, "◐ Fix login", Some("Fix login"))]
    #[case::segment(AgentKind::Claude, "ZC | ⠋ Thinking", Some("ZC | Thinking"))]
    #[case::interval(AgentKind::Claude, "⏳ Review the change", Some("Review the change"))]
    #[case::plain(AgentKind::Claude, "Fix login", Some("Fix login"))]
    #[case::gemini(AgentKind::Gemini, "✦ Gemini CLI", None)]
    #[case::gemini_working(AgentKind::Gemini, "✦  Working… (web)", None)]
    #[case::gemini_permission(AgentKind::Gemini, "✋  Action Required (web)", None)]
    #[case::codex_permission(AgentKind::Codex, "app - Action Required", None)]
    #[case::codex_permission_segment(AgentKind::Codex, "Action Required | shop", None)]
    #[case::codex_permission_bracketed(AgentKind::Codex, "[ ! ] Action Required | shop", None)]
    #[case::opencode_native(AgentKind::Opencode, "OC | Fix login", Some("Fix login"))]
    #[case::opencode_native_spinner(AgentKind::Opencode, "OC | ⠋ Fix login", Some("Fix login"))]
    #[case::opencode_native_state(AgentKind::Opencode, "OC | Working", None)]
    #[case::gemini_silent_working(AgentKind::Gemini, "⏲  Working… (web)", None)]
    #[case::launch_env(AgentKind::Claude, "FOO=1 claude -c", None)]
    #[case::launch_wrapped(AgentKind::Claude, "npx claude --resume", None)]
    #[case::launch_args(AgentKind::Claude, "claude 'fix the bug'", None)]
    #[case::codex_resume(AgentKind::Codex, "codex resume --last", None)]
    #[case::launch_wrapped_sudo(AgentKind::Claude, "sudo claude", None)]
    #[case::launch_wrapped_sleep(AgentKind::Claude, "caffeinate -i claude", None)]
    #[case::launch_wrapped_mise(AgentKind::Claude, "mise exec -- claude", None)]
    #[case::launch_package(AgentKind::Claude, "npx @anthropic-ai/claude-code", None)]
    #[case::launch_path(AgentKind::Claude, "./claude --resume", None)]
    #[case::real_claude_word(AgentKind::Claude, "Claude hooks fail on restart", Some("Claude hooks fail on restart"))]
    #[case::real_codex_word(AgentKind::Codex, "Codex sandbox permissions", Some("Codex sandbox permissions"))]
    #[case::real_cursor_word(AgentKind::Grok, "Cursor position bug", Some("Cursor position bug"))]
    #[case::real_python_word(AgentKind::Claude, "Python SDK for Claude", Some("Python SDK for Claude"))]
    #[case::real_scoped_package(AgentKind::Claude, "@types/node: bump version", Some("@types/node: bump version"))]
    #[case::claude_permission_word(AgentKind::Claude, "✳ Fix upload permission", Some("Fix upload permission"))]
    #[case::claude_waiting_word(
        AgentKind::Claude,
        "⠂ Find why the queue is waiting",
        Some("Find why the queue is waiting")
    )]
    #[case::running_with_context(
        AgentKind::Claude,
        "Running (tests) in CI (local)",
        Some("Running (tests) in CI (local)")
    )]
    #[case::done_segment(AgentKind::Claude, "Done | release notes", Some("Done | release notes"))]
    #[case::shell_prompt(AgentKind::Claude, "user@mac: ~/orca", None)]
    #[case::shell_prompt_short(AgentKind::Claude, "user@mac:~", None)]
    #[case::launch_command(AgentKind::Claude, "claude --resume", None)]
    #[case::pi_session(AgentKind::Pi, "π - fix-auth - web", Some("fix-auth - web"))]
    #[case::identity(AgentKind::Claude, "Claude Code", None)]
    #[case::identity_status(AgentKind::Codex, "Codex ready", None)]
    #[case::context(AgentKind::Gemini, "◇ Ready (app)", None)]
    #[case::folder(AgentKind::Claude, "~/work/app", None)]
    #[case::slashes(AgentKind::Claude, "shop/packages", None)]
    #[case::shell(AgentKind::Claude, "zsh", None)]
    #[case::glyph_only(AgentKind::Claude, "⠋", None)]
    #[case::empty(AgentKind::Claude, "", None)]
    fn given_terminal_title_when_reading_a_summary_then_only_the_work_is_left(
        #[case] kind: AgentKind,
        #[case] title: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let input = title;

        // When
        let found = summary(kind, input);

        // Then
        assert_eq!(found.as_deref(), expected);
    }

    #[rstest]
    #[case::folder_only("π - web", &["web"], None)]
    #[case::folder_only_spinner("⠋ π - web", &["web"], None)]
    #[case::folder_only_colon("π: web", &["web"], None)]
    #[case::folder_only_pi_brand("Pi - web", &["web"], None)]
    #[case::folder_only_omp_brand("OMP - web", &["web"], None)]
    #[case::session_and_folder("π - fix-auth - web", &["web"], Some("fix-auth"))]
    #[case::session_and_folder_pi_brand("Pi - fix-auth - web", &["web"], Some("fix-auth"))]
    #[case::session_and_folder_omp_brand("⠋ OMP - fix-auth - web", &["web"], Some("fix-auth"))]
    #[case::session_permission_word("π - fix permission - web", &["web"], Some("fix permission"))]
    #[case::session_alias_word("π - pi extension cleanup - web", &["web"], Some("pi extension cleanup"))]
    #[case::compaction("⠂ π ~ fix-auth - web", &["web"], Some("fix-auth"))]
    #[case::compaction_folder_only("⠂ π ~ web", &["web"], None)]
    #[case::compaction_without_spinner("π ~ fix-auth - web", &["web"], None)]
    #[case::brand_only("Pi", &[], None)]
    #[case::state_only("OMP - action required", &[], None)]
    #[case::prose_not_brand("pilot - fix", &[], Some("pilot - fix"))]
    fn given_pi_title_when_reading_with_its_folders_then_only_the_session_is_left(
        #[case] title: &str,
        #[case] folders: &[&str],
        #[case] expected: Option<&str>,
    ) {
        // Given
        let input = title;

        // When
        let found = summary_with(AgentKind::Pi, input, folders);

        // Then
        assert_eq!(found.as_deref(), expected);
    }

    #[rstest]
    #[case(AgentKind::Claude, "⠂ Fix login", Some(Signal::Working))]
    #[case(AgentKind::Claude, "✳ Fix login", Some(Signal::Resting))]
    #[case(AgentKind::Claude, "~/work/app", None)]
    #[case(AgentKind::Claude, "✳ ask permission", Some(Signal::Resting))]
    #[case(AgentKind::Codex, "⠹ app", Some(Signal::Working))]
    #[case(AgentKind::Codex, "app - Action Required", Some(Signal::NeedsYou(Need::Permission)))]
    #[case(AgentKind::Codex, "app", Some(Signal::Resting))]
    #[case(AgentKind::Gemini, "✋ Action required (app)", Some(Signal::NeedsYou(Need::Permission)))]
    #[case(AgentKind::Gemini, "◇ Ready (app)", Some(Signal::Resting))]
    #[case(AgentKind::Grok, "", None)]
    fn given_title_when_reading_then_activity_follows_the_agents_marks(
        #[case] kind: AgentKind,
        #[case] title: &str,
        #[case] expected: Option<Signal>,
    ) {
        // Given
        let input = title;

        // When
        let signal = read_title(kind, input);

        // Then
        assert_eq!(signal, expected);
    }
}
