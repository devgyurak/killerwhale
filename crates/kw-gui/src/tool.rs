//! Small buttons that are only a picture.

use gpui::prelude::*;
use gpui::{Div, SharedString, Stateful, div, px};
use gpui_component::tooltip::Tooltip;

use crate::assets::icon;
use crate::theme::{Palette, ROUND};

/// The hint says in words what the picture means.
pub fn tool(id: impl Into<SharedString>, sign: &'static str, hint: &'static str, palette: Palette) -> Stateful<Div> {
    let button = div().id(id.into()).flex().flex_none().items_center().justify_center().size(px(22.0)).rounded(ROUND);
    button
        .cursor_pointer()
        .hover(|style| style.bg(palette.hover))
        .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
        .child(icon(sign, px(14.0), palette.dim))
}
