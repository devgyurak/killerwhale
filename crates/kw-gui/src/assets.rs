//! Pictures that are part of the program.

use std::borrow::Cow;

use gpui::{AssetSource, Hsla, IntoElement, Rems, SharedString, Styled, svg};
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

// One set: lines of the same weight on a square of 16, drawn for this window.
pub const BELL: &str = "bell.svg";
pub const CHECK: &str = "check.svg";
pub const CLASSES: &str = "classes.svg";
pub const CLOSE: &str = "close.svg";
pub const COLLAPSE: &str = "collapse.svg";
pub const CREW: &str = "crew.svg";
pub const DOWN: &str = "down.svg";
pub const FOLDER: &str = "folder.svg";
pub const KEYS: &str = "keys.svg";
pub const MERGES: &str = "merges.svg";
pub const MINUS: &str = "minus.svg";
pub const NEW_FOLDER: &str = "new-folder.svg";
pub const OUTSIDE: &str = "outside.svg";
pub const PANEL: &str = "panel.svg";
pub const PLUS: &str = "plus.svg";
pub const REFRESH: &str = "refresh.svg";
pub const SEARCH: &str = "search.svg";
pub const SIDEBAR: &str = "sidebar.svg";
pub const SPLIT_DOWN: &str = "split-down.svg";
pub const SPLIT_RIGHT: &str = "split-right.svg";
pub const UNDO: &str = "undo.svg";
pub const UP: &str = "up.svg";
pub const WARNING: &str = "warning.svg";
/// What stands below a row is shown, or hidden.
const OPEN: &str = "open.svg";
const CLOSED: &str = "closed.svg";

/// Shapes in the color of the text around them. The colors of the brands would drown the one that means "needs you".
pub fn icon(path: &'static str, side: Rems, color: Hsla) -> impl IntoElement + use<> {
    svg().path(path).size(side).flex_none().text_color(color)
}

/// Shows that a click on the row hides what stands below it, or shows it again.
pub fn arrow(is_open: bool, side: Rems, color: Hsla) -> impl IntoElement + use<> {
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
        "files/folder.svg" => include_bytes!("../assets/files/folder.svg"),
        "files/folder-open.svg" => include_bytes!("../assets/files/folder-open.svg"),
        "files/file.svg" => include_bytes!("../assets/files/file.svg"),
        "files/text.svg" => include_bytes!("../assets/files/text.svg"),
        "files/code.svg" => include_bytes!("../assets/files/code.svg"),
        "files/braces.svg" => include_bytes!("../assets/files/braces.svg"),
        "files/sliders.svg" => include_bytes!("../assets/files/sliders.svg"),
        "files/terminal.svg" => include_bytes!("../assets/files/terminal.svg"),
        "files/package.svg" => include_bytes!("../assets/files/package.svg"),
        "files/build.svg" => include_bytes!("../assets/files/build.svg"),
        "files/type.svg" => include_bytes!("../assets/files/type.svg"),
        "files/image.svg" => include_bytes!("../assets/files/image.svg"),
        "files/video.svg" => include_bytes!("../assets/files/video.svg"),
        "files/music.svg" => include_bytes!("../assets/files/music.svg"),
        "files/model.svg" => include_bytes!("../assets/files/model.svg"),
        "files/archive.svg" => include_bytes!("../assets/files/archive.svg"),
        "files/database.svg" => include_bytes!("../assets/files/database.svg"),
        "files/table.svg" => include_bytes!("../assets/files/table.svg"),
        "files/chart.svg" => include_bytes!("../assets/files/chart.svg"),
        "files/key.svg" => include_bytes!("../assets/files/key.svg"),
        "files/lock.svg" => include_bytes!("../assets/files/lock.svg"),
        "files/diff.svg" => include_bytes!("../assets/files/diff.svg"),
        BELL => include_bytes!("../assets/bell.svg"),
        CHECK => include_bytes!("../assets/check.svg"),
        CLASSES => include_bytes!("../assets/classes.svg"),
        CLOSE => include_bytes!("../assets/close.svg"),
        CLOSED => include_bytes!("../assets/closed.svg"),
        COLLAPSE => include_bytes!("../assets/collapse.svg"),
        CREW => include_bytes!("../assets/crew.svg"),
        DOWN => include_bytes!("../assets/down.svg"),
        FOLDER => include_bytes!("../assets/folder.svg"),
        KEYS => include_bytes!("../assets/keys.svg"),
        MERGES => include_bytes!("../assets/merges.svg"),
        MINUS => include_bytes!("../assets/minus.svg"),
        NEW_FOLDER => include_bytes!("../assets/new-folder.svg"),
        OPEN => include_bytes!("../assets/open.svg"),
        OUTSIDE => include_bytes!("../assets/outside.svg"),
        PANEL => include_bytes!("../assets/panel.svg"),
        PLUS => include_bytes!("../assets/plus.svg"),
        REFRESH => include_bytes!("../assets/refresh.svg"),
        SEARCH => include_bytes!("../assets/search.svg"),
        SIDEBAR => include_bytes!("../assets/sidebar.svg"),
        SPLIT_DOWN => include_bytes!("../assets/split-down.svg"),
        SPLIT_RIGHT => include_bytes!("../assets/split-right.svg"),
        UNDO => include_bytes!("../assets/undo.svg"),
        UP => include_bytes!("../assets/up.svg"),
        WARNING => include_bytes!("../assets/warning.svg"),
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
