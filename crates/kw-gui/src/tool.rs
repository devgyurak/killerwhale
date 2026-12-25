//! Small buttons above content.

use gpui::prelude::*;
use gpui::{Div, SharedString, Stateful, div};
use gpui_component::tooltip::Tooltip;

use crate::assets::icon;
use crate::theme::{Palette, ROUND, dp};

/// One of several views, or something that is on or off.
pub fn toggle(id: &'static str, label: &'static str, is_on: bool, palette: Palette) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(dp(7.0))
        .py(dp(2.0))
        .rounded(ROUND)
        .cursor_pointer()
        .text_color(if is_on { palette.text } else { palette.dim })
        .when(is_on, |button| button.bg(palette.selected))
        .hover(|style| style.text_color(palette.text))
        .child(label)
}

/// A picture. The hint says in words what the picture means.
pub fn tool(id: impl Into<SharedString>, sign: &'static str, hint: &'static str, palette: Palette) -> Stateful<Div> {
    let button = div().id(id.into()).flex().flex_none().items_center().justify_center().size(dp(22.0)).rounded(ROUND);
    button
        .cursor_pointer()
        .hover(|style| style.bg(palette.hover))
        .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
        .child(icon(sign, dp(14.0), palette.dim))
}
