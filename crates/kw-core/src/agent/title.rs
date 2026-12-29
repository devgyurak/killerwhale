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
    let stripped = without_activity(title);
    let text = stripped.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    if is_unusable(kind, &lower) {
        return None;
    }
    Some(text.to_owned())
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
    let has_context =
        |state: &str| lower.strip_prefix(state).is_some_and(|rest| rest.starts_with(" (") && rest.ends_with(')'));
    if ["ready", "idle", "done"].iter().any(|state| has_context(state)) {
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
