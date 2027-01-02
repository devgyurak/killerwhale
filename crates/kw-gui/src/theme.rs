//! Colors and marks of everything around the terminals: an instrument panel in warm graphite or on paper, with one signal
//! color that only means "this needs you".

use std::sync::Arc;

use gpui::{
    App, FontFeatures, Global, Hsla, IntoElement, ParentElement, Pixels, Rems, Styled, Window, WindowAppearance, div,
    px, rems, rgb,
};
use gpui_component::highlighter::HighlightTheme;
use gpui_component::theme::{Theme, ThemeMode};
use kw_core::agent::{Activity, Agent, Need};
use kw_core::graph::NodeState;

use crate::assets::{CLOSE, MINUS, icon};
use crate::store::state_of;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub is_dark: bool,
    /// Around everything: the sidebar, and the bars above and below. A step lower than the content.
    pub sunken: Hsla,
    /// Behind the terminals and other content.
    pub ground: Hsla,
    /// Tabs, toolbars, and what lies beside the content.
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
    /// Behind the row of an agent that waits for the user: a breath of the signal.
    pub waiting: Hsla,
    pub waiting_hover: Hsla,
    /// How strongly the marks of working agents shine at the moment. They breathe slowly.
    pub breath: f32,
    pub danger: Hsla,
    /// Lines chosen for a note, over what is added or removed. None of the colors that mean another thing.
    pub chosen: Hsla,
    pub chosen_bar: Hsla,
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

/// There are three sizes of text around the terminals and no others, so that one sees at once what belongs to what.
pub const TITLE: Rems = dp(15.0);
pub const BODY: Rems = dp(13.0);
pub const SMALL: Rems = dp(11.0);

/// The size of most text, as long as the user has not chosen another one.
const USUAL: f32 = 13.0;

/// A size that grows with the text of the window. Hairlines, corners, and widths that the user pulls stay in pixels.
pub const fn dp(size: f32) -> Rems {
    rems(size / USUAL)
}

/// How much larger everything in the window is than usual, other than the terminals, which have a size of their own.
struct Scale(f32);

impl Global for Scale {}

pub fn scale(cx: &App) -> f32 {
    cx.try_global::<Scale>().map_or(1.0, |scale| scale.0)
}

/// The same as `dp`, for what is computed in pixels.
pub fn pixels(size: f32, cx: &App) -> Pixels {
    px(size * scale(cx))
}

pub fn enlarge(percent: u16, window: &mut Window, cx: &mut App) {
    let scale = f32::from(percent) / 100.0;
    cx.set_global(Scale(scale));
    // The root of the window makes one rem of this.
    Theme::global_mut(cx).font_size = px(USUAL * scale);
    window.refresh();
}

/// Corners of rows, buttons and fields, and those of everything that lies above the window or stands out of it.
pub const ROUND: Pixels = px(6.0);
pub const ROUND_LARGE: Pixels = px(10.0);

/// Digits of one width: numbers that change do not push what is beside them.
pub fn tabular<E: Styled>(element: E) -> E {
    element.font_features(FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])))
}

/// Follows the system between dark and light, also in the text fields and tooltips of the widget library.
pub fn apply(window: &mut Window, cx: &mut App) {
    paint(Palette::of(window.appearance()), window, cx);
}

pub fn paint(palette: Palette, window: &mut Window, cx: &mut App) {
    cx.set_global(palette);
    let mode = if palette.is_dark { ThemeMode::Dark } else { ThemeMode::Light };
    Theme::change(mode, Some(window), cx);
    let scale = scale(cx);
    // This also changes the copies that the widget library keeps of its colors.
    Theme::update(cx, |theme| {
        theme.font_size = px(USUAL * scale);
        theme.radius = ROUND;
        theme.radius_lg = ROUND_LARGE;
        theme.background = palette.ground;
        theme.foreground = palette.text;
        theme.muted_foreground = palette.dim;
        theme.border = palette.line;
        theme.popover = palette.panel;
        theme.popover_foreground = palette.text;
        theme.caret = palette.text;
        theme.selection = palette.selected;
        theme.link = palette.text;
        theme.link_hover = palette.dim;
        theme.table = palette.ground;
        theme.table_hover = palette.panel;
        theme.description_list_label = palette.panel;
        theme.description_list_label_foreground = palette.dim;
        let mut colors = HighlightTheme::clone(&theme.highlight_theme);
        colors.style.editor_background = Some(palette.ground);
        colors.style.editor_gutter_background = Some(palette.ground);
        colors.style.editor_active_line = Some(palette.panel);
        colors.style.editor_line_number = Some(palette.faint);
        colors.style.editor_active_line_number = Some(palette.text);
        theme.highlight_theme = Arc::new(colors);
    });
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            sunken: rgb(0x000f_0e0d).into(),
            ground: rgb(0x0017_1614).into(),
            panel: rgb(0x001f_1d1a).into(),
            hover: rgb(0x0029_2622).into(),
            selected: rgb(0x0034_302a).into(),
            line: rgb(0x0036_322c).into(),
            text: rgb(0x00ea_e5db).into(),
            dim: rgb(0x00bd_b6a9).into(),
            faint: rgb(0x00a0_998c).into(),
            signal: rgb(0x00ff_7a1a).into(),
            waiting: rgb(0x003a_210f).into(),
            waiting_hover: rgb(0x0047_2811).into(),
            breath: 1.0,
            danger: rgb(0x00f0_756b).into(),
            chosen: rgb(0x001d_3145).into(),
            chosen_bar: rgb(0x006f_b4ff).into(),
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
            sunken: rgb(0x00eb_e6db).into(),
            ground: rgb(0x00fb_f9f4).into(),
            panel: rgb(0x00f4_f0e8).into(),
            hover: rgb(0x00e1_dbcd).into(),
            selected: rgb(0x00d8_d0bf).into(),
            line: rgb(0x00d6_cfbf).into(),
            text: rgb(0x0023_201b).into(),
            dim: rgb(0x0047_4239).into(),
            faint: rgb(0x0058_5247).into(),
            signal: rgb(0x0094_3700).into(),
            waiting: rgb(0x00ed_d9c4).into(),
            waiting_hover: rgb(0x00ef_d0b4).into(),
            breath: 1.0,
            danger: rgb(0x00a0_201b).into(),
            chosen: rgb(0x00d8_e7f5).into(),
            chosen_bar: rgb(0x002f_6fa8).into(),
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
            NodeState::Background => self.dim,
            NodeState::Idle | NodeState::Stopped | NodeState::Unknown => self.faint,
        }
    }

    /// The mark of a state. Each has its own shape, so that nobody needs to tell colors apart.
    pub fn mark(&self, state: NodeState) -> impl IntoElement + use<> {
        let color = self.state(state);
        let base = div().size(dp(9.0)).flex_none().flex().items_center().justify_center();
        let sign = |sign: &'static str| {
            let text = div().text_size(SMALL).line_height(dp(9.0)).text_color(color);
            text.font_weight(gpui::FontWeight::BOLD).child(sign)
        };
        match state {
            NodeState::NeedsYou => base.rounded(dp(2.0)).bg(color),
            NodeState::Working => {
                let core = div().size(dp(4.0)).rounded_full().bg(color);
                base.rounded_full().border_1().border_color(color).opacity(self.breath).child(core)
            }
            NodeState::Background => {
                let core = div().size(dp(3.0)).rounded(dp(1.0)).bg(color);
                base.rounded_full().border_1().border_color(color).child(core)
            }
            NodeState::Done => base.rounded_full().bg(color),
            NodeState::Idle => base.rounded_full().border_1().border_color(color),
            NodeState::Failed => base.child(icon(CLOSE, dp(11.0), color)),
            NodeState::Stopped => base.child(icon(MINUS, dp(11.0), color)),
            NodeState::Unknown => base.child(sign("?")),
        }
    }
}

/// What a state is called, for tooltips and those who do not see the marks.
pub fn name(state: NodeState) -> &'static str {
    match state {
        NodeState::NeedsYou => t!("needs you"),
        NodeState::Working => t!("working"),
        NodeState::Background => t!("waiting for background work"),
        NodeState::Done => t!("done, not seen yet"),
        NodeState::Idle => t!("idle"),
        NodeState::Failed => t!("failed"),
        NodeState::Stopped => t!("stopped"),
        NodeState::Unknown => t!("has not told what it does"),
    }
}

/// What an agent does, in words. Also whether it waits for a permission or for an answer.
pub fn doing(agent: &Agent) -> &'static str {
    match (state_of(agent), agent.status.activity) {
        (NodeState::NeedsYou, Activity::NeedsYou(Need::Permission)) => t!("asks for permission"),
        (NodeState::NeedsYou, Activity::NeedsYou(Need::Question)) => t!("asks a question"),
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
        let content = [palette.sunken, palette.ground, palette.panel, palette.hover, palette.selected];
        let grounds = [&content[..], &[palette.waiting, palette.waiting_hover]].concat();
        let inks = [palette.text, palette.dim, palette.faint, palette.signal, palette.danger];

        // When
        let all = grounds.iter().flat_map(|ground| inks.map(|ink| contrast(ink, *ground)));
        let worst = all.fold(f32::MAX, f32::min);

        // Then
        assert!(worst >= 4.5, "{worst}");
    }
}
