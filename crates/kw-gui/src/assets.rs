//! Pictures that are part of the program.

use std::borrow::Cow;

use gpui::{AssetSource, Hsla, IntoElement, Pixels, SharedString, Styled, svg};
use kw_core::agent::AgentKind;

/// Where the icon of a kind of agent is.
pub fn icon_of(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "agents/claude.svg",
        AgentKind::Codex => "agents/codex.svg",
        AgentKind::Grok => "agents/grok.svg",
        AgentKind::Pi => "agents/pi.svg",
        AgentKind::Gemini => "agents/gemini.svg",
        AgentKind::Opencode => "agents/opencode.svg",
        AgentKind::Cursor => "agents/cursor.svg",
        AgentKind::Copilot => "agents/copilot.svg",
    }
}

pub const FOLDER: &str = "folder.svg";
pub const BELL: &str = "bell.svg";
pub const REFRESH: &str = "refresh.svg";
/// What stands below a row is shown, or hidden.
const OPEN: &str = "open.svg";
const CLOSED: &str = "closed.svg";

/// Shapes in the color of the text around them. The colors of the brands would drown the one that means "needs you".
pub fn icon(path: &'static str, side: Pixels, color: Hsla) -> impl IntoElement + use<> {
    svg().path(path).size(side).flex_none().text_color(color)
}

/// Shows that a click on the row hides what stands below it, or shows it again.
pub fn arrow(is_open: bool, side: Pixels, color: Hsla) -> impl IntoElement + use<> {
    icon(if is_open { OPEN } else { CLOSED }, side, color)
}

pub struct Assets;

fn find(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        "agents/claude.svg" => include_bytes!("../assets/agents/claude.svg"),
        "agents/codex.svg" => include_bytes!("../assets/agents/codex.svg"),
        "agents/grok.svg" => include_bytes!("../assets/agents/grok.svg"),
        "agents/pi.svg" => include_bytes!("../assets/agents/pi.svg"),
        "agents/gemini.svg" => include_bytes!("../assets/agents/gemini.svg"),
        "agents/opencode.svg" => include_bytes!("../assets/agents/opencode.svg"),
        "agents/cursor.svg" => include_bytes!("../assets/agents/cursor.svg"),
        "agents/copilot.svg" => include_bytes!("../assets/agents/copilot.svg"),
        FOLDER => include_bytes!("../assets/folder.svg"),
        BELL => include_bytes!("../assets/bell.svg"),
        REFRESH => include_bytes!("../assets/refresh.svg"),
        OPEN => include_bytes!("../assets/open.svg"),
        CLOSED => include_bytes!("../assets/closed.svg"),
        _ => return None,
    })
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(find(path).map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case(AgentKind::Claude)]
    #[case(AgentKind::Codex)]
    #[case(AgentKind::Grok)]
    #[case(AgentKind::Pi)]
    #[case(AgentKind::Gemini)]
    #[case(AgentKind::Opencode)]
    #[case(AgentKind::Cursor)]
    #[case(AgentKind::Copilot)]
    fn given_kind_of_agent_when_loading_its_icon_then_it_is_part_of_the_program(#[case] kind: AgentKind) {
        // Given
        let path = icon_of(kind);

        // When
        let icon = Assets.load(path).unwrap();

        // Then
        assert!(icon.is_some_and(|icon| icon.starts_with(b"<svg")));
    }
}
