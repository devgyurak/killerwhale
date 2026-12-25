//! Colors and marks of everything around the terminals: an instrument panel in warm graphite or on paper, with one signal
//! color that only means "this needs you".

use std::sync::Arc;

use gpui::{App, Global, Hsla, IntoElement, ParentElement, Styled, Window, WindowAppearance, div, px, rgb};
use gpui_component::highlighter::HighlightTheme;
use gpui_component::theme::{Theme, ThemeMode};
use kw_core::agent::{Activity, Agent, Need};
use kw_core::graph::NodeState;

use crate::store::state_of;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub is_dark: bool,
    /// Behind the terminals and other content.
    pub ground: Hsla,
    /// Sidebar, tabs, and status bar.
    pub panel: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    /// Hairlines between areas.
    pub line: Hsla,
    pub text: Hsla,
    pub dim: Hsla,
    pub faint: Hsla,
    /// Something needs the user. Nothing else has this color.
    pub signal: Hsla,
    pub danger: Hsla,
    /// Added lines: their sign, the ground behind them, and behind changed words. Muted, so that code stays readable.
    pub added: Hsla,
    pub added_ground: Hsla,
    pub added_word: Hsla,
    pub removed: Hsla,
    pub removed_ground: Hsla,
    pub removed_word: Hsla,
}

impl Global for Palette {}

/// The font of the system.
pub const UI_FONT: &str = ".SystemUIFont";

/// Follows the system between dark and light, also in the text fields and tooltips of the widget library.
pub fn apply(window: &mut Window, cx: &mut App) {
    paint(Palette::of(window.appearance()), window, cx);
}

pub fn paint(palette: Palette, window: &mut Window, cx: &mut App) {
    cx.set_global(palette);
    let mode = if palette.is_dark { ThemeMode::Dark } else { ThemeMode::Light };
    Theme::change(mode, Some(window), cx);
    let theme = Theme::global_mut(cx);
    theme.font_size = px(13.0);
    theme.radius = px(0.0);
    theme.background = palette.ground;
    theme.foreground = palette.text;
    theme.muted_foreground = palette.dim;
    theme.border = palette.line;
    theme.popover = palette.panel;
    theme.popover_foreground = palette.text;
    theme.caret = palette.text;
    theme.selection = palette.selected;
    let mut colors = HighlightTheme::clone(&theme.highlight_theme);
    colors.style.editor_background = Some(palette.ground);
    colors.style.editor_gutter_background = Some(palette.ground);
    colors.style.editor_active_line = Some(palette.panel);
    colors.style.editor_line_number = Some(palette.faint);
    colors.style.editor_active_line_number = Some(palette.text);
    theme.highlight_theme = Arc::new(colors);
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            ground: rgb(0x0017_1614).into(),
            panel: rgb(0x001f_1d1a).into(),
            hover: rgb(0x0029_2622).into(),
            selected: rgb(0x0034_302a).into(),
            line: rgb(0x0036_322c).into(),
            text: rgb(0x00ea_e5db).into(),
            dim: rgb(0x00bd_b6a9).into(),
            faint: rgb(0x00a0_998c).into(),
            signal: rgb(0x00ff_7a1a).into(),
            danger: rgb(0x00f0_756b).into(),
            added: rgb(0x0093_b37c).into(),
            added_ground: rgb(0x001f_2a1c).into(),
            added_word: rgb(0x0036_4d2d).into(),
            removed: rgb(0x00cf_8476).into(),
            removed_ground: rgb(0x002f_1e1a).into(),
            removed_word: rgb(0x0058_332b).into(),
        }
    }

    pub fn light() -> Self {
        Self {
            is_dark: false,
            ground: rgb(0x00fb_f9f4).into(),
            panel: rgb(0x00f2_eee5).into(),
            hover: rgb(0x00e9_e4d8).into(),
            selected: rgb(0x00df_d8c9).into(),
            line: rgb(0x00d6_cfbf).into(),
            text: rgb(0x0023_201b).into(),
            dim: rgb(0x004d_483f).into(),
            faint: rgb(0x0062_5c51).into(),
            signal: rgb(0x00a2_3d00).into(),
            danger: rgb(0x00ae_2620).into(),
            added: rgb(0x004c_6b1f).into(),
            added_ground: rgb(0x00e9_f0dc).into(),
            added_word: rgb(0x00cb_deb1).into(),
            removed: rgb(0x009c_3a24).into(),
            removed_ground: rgb(0x00f7_e5dd).into(),
            removed_word: rgb(0x00ee_c5b7).into(),
        }
    }

    pub fn of(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
        }
    }

    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_else(Self::dark)
    }

    /// Color of a state in strips and graphs.
    pub fn state(&self, state: NodeState) -> Hsla {
        match state {
            NodeState::NeedsYou => self.signal,
            NodeState::Failed => self.danger,
            NodeState::Working | NodeState::Done => self.text,
            NodeState::Idle | NodeState::Stopped | NodeState::Unknown => self.faint,
        }
    }

    /// The mark of a state. Each has its own shape, so that nobody needs to tell colors apart.
    pub fn mark(&self, state: NodeState) -> impl IntoElement + use<> {
        let color = self.state(state);
        let base = div().size(px(9.0)).flex_none().flex().items_center().justify_center();
        let sign = |sign: &'static str| {
            let text = div().text_size(px(11.0)).line_height(px(9.0)).text_color(color);
            text.font_weight(gpui::FontWeight::BOLD).child(sign)
        };
        match state {
            NodeState::NeedsYou => base.bg(color),
            NodeState::Working => {
                base.rounded_full().border_1().border_color(color).child(div().size(px(4.0)).rounded_full().bg(color))
            }
            NodeState::Done => base.rounded_full().bg(color),
            NodeState::Idle => base.rounded_full().border_1().border_color(color),
            NodeState::Failed => base.child(sign("\u{d7}")),
            NodeState::Stopped => base.child(sign("\u{2013}")),
            NodeState::Unknown => base.child(sign("?")),
        }
    }
}

/// What a state is called, for tooltips and those who do not see the marks.
pub fn name(state: NodeState) -> &'static str {
    match state {
        NodeState::NeedsYou => "needs you",
        NodeState::Working => "working",
        NodeState::Done => "done, not seen yet",
        NodeState::Idle => "idle",
        NodeState::Failed => "failed",
        NodeState::Stopped => "stopped",
        NodeState::Unknown => "has not told what it does",
    }
}

/// What an agent does, in words. Also whether it waits for a permission or for an answer.
pub fn doing(agent: &Agent) -> &'static str {
    match (state_of(agent), agent.status.activity) {
        (NodeState::NeedsYou, Activity::NeedsYou(Need::Permission)) => "asks for permission",
        (NodeState::NeedsYou, Activity::NeedsYou(Need::Question)) => "asks a question",
        (state, _) => name(state),
    }
}

#[cfg(test)]
mod tests {
    use gpui::Rgba;
    use rstest::rstest;

    use super::*;

    fn light_of(color: Hsla) -> f32 {
        let color = Rgba::from(color);
        let part = |part: f32| if part <= 0.03928 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) };
        0.2126 * part(color.r) + 0.7152 * part(color.g) + 0.0722 * part(color.b)
    }

    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (light_of(a), light_of(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// The limit of the accessibility guidelines (WCAG 2, AA) for small text.
    #[rstest]
    #[case::dark(Palette::dark())]
    #[case::light(Palette::light())]
    fn given_any_ground_when_writing_small_text_on_it_then_it_can_be_read(#[case] palette: Palette) {
        // Given
        let grounds = [palette.ground, palette.panel, palette.hover, palette.selected];
        let inks = [palette.text, palette.dim, palette.faint, palette.signal, palette.danger];

        // When
        let all = grounds.iter().flat_map(|ground| inks.map(|ink| contrast(ink, *ground)));
        let worst = all.fold(f32::MAX, f32::min);

        // Then
        assert!(worst >= 4.5, "{worst}");
    }
}
