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

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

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
    #[case(AgentKind::Cursor, "", None)]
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
