//! A Markdown file as readers see it.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Div, Entity, FontWeight, HighlightStyle, ImageSource, KeyDownEvent, ListOffset,
    Overflow, Pixels, Resource, SharedString, StyleRefinement, Window, canvas, div, image_cache,
};
use gpui_component::text::{FrontmatterPlugin, MarkdownExtensions, TextView, TextViewState, TextViewStyle};
use gpui_component::tooltip::Tooltip;
use kw_core::markdown::{Obstacle, Places};
use kw_core::path::one_line;

use crate::assets::COPY;
use crate::pictures::{ShownPictures, on_deep_stack};
use crate::theme::{Palette, dp};
use crate::tool::tool;

const TEXT: f32 = 14.0;
/// Longer lines are hard to read.
const WIDEST: f32 = 820.0;
const MARGIN: f32 = 28.0;
/// How far an arrow key goes.
const STEP: f32 = 40.0;
/// Letters of an address that are shown before it is followed.
const LONGEST_SHOWN: usize = 200;
/// Blocks are there with the first frame after a text was read, or the one after it.
const MOST_WAITED: u8 = 5;

/// Quotes that begin with `[!NOTE]` and the like, as on GitHub.
const CALLOUTS: [(&str, &str); 5] =
    [("note", "Note"), ("tip", "Tip"), ("important", "Important"), ("warning", "Warning"), ("caution", "Caution")];

fn callout(title: &'static str, cx: &App) -> Div {
    let palette = Palette::get(cx);
    let color = if matches!(title, "Warning" | "Caution") { palette.danger } else { palette.dim };
    let heading = div().text_color(color).font_weight(FontWeight::SEMIBOLD).child(title);
    div().pl(dp(14.0)).py(dp(6.0)).mb(dp(10.0)).border_l_2().border_color(color).child(heading)
}

fn extensions() -> MarkdownExtensions {
    let extensions = MarkdownExtensions::default().frontmatter().plugin(FrontmatterPlugin::new());
    CALLOUTS
        .into_iter()
        .fold(extensions, |extensions, (name, title)| extensions.block_surface(name, move |_, cx| callout(title, cx)))
}

/// Where to go as soon as the text is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Goal {
    /// This place in the source stands on top.
    Top(usize),
    /// This place can be seen somewhere.
    Seen(usize),
}

/// A text that can be shown, with its places.
pub struct Checked {
    text: String,
    places: Places,
}

/// Reads a text before the parser of the window gets it, which goes down with every level of it.
pub async fn check(text: String) -> Result<Checked, SharedString> {
    let read = move || {
        let places = kw_core::markdown::read(&text)?;
        Ok(Checked { text, places })
    };
    let checked = on_deep_stack(read).await.ok_or("The file could not be read")?;
    checked.map_err(|obstacle: Obstacle| obstacle.to_string().into())
}

/// gpui-component reads only the end of a text that has grown, from the start of its last block. When that is a line of
/// `---`, it is front matter there and nothing like it in the whole text, which is what has been checked.
fn grows_behind_a_line(old: &str, new: &str) -> bool {
    new.starts_with(old) && old.lines().any(|line| line.starts_with("---") || line.starts_with("+++"))
}

pub struct Preview {
    state: Entity<TextViewState>,
    text: String,
    places: Places,
    extensions: MarkdownExtensions,
    goal: Option<Goal>,
    /// Frames without a block since the text was read. An empty text never has one.
    waited: u8,
    /// Where the reader was before the text changed. A new number of blocks begins at the top otherwise.
    kept: Rc<Cell<Option<ListOffset>>>,
    /// Of the last frame.
    width: Rc<Cell<Pixels>>,
}

impl Preview {
    pub fn new(checked: Checked, cx: &mut App) -> Self {
        Self {
            state: cx.new(|cx| TextViewState::markdown(&checked.text, cx)),
            text: checked.text,
            places: checked.places,
            extensions: extensions(),
            goal: None,
            waited: 0,
            kept: Rc::default(),
            width: Rc::default(),
        }
    }

    pub fn show(&mut self, checked: Checked, cx: &mut App) {
        self.places = checked.places;
        self.state.update(cx, |state, _| {
            if self.kept.get().is_none() {
                self.kept.set(Some(state.list_state().logical_scroll_top()));
            }
        });
        if grows_behind_a_line(&self.text, &checked.text) {
            self.state = cx.new(|cx| TextViewState::markdown(&checked.text, cx));
        } else {
            self.state.update(cx, |state, cx| state.set_text(&checked.text, cx));
        }
        self.text = checked.text;
    }

    /// Goes to a place by its name. False when there is none.
    pub fn go(&mut self, name: &str) -> bool {
        let at = self.places.find(name);
        self.goal = at.map(Goal::Top).or(self.goal);
        self.waited = 0;
        at.is_some()
    }

    /// Follows whoever writes beside it.
    pub fn follow(&mut self, at: usize) {
        self.goal = Some(Goal::Seen(at));
        self.waited = 0;
    }

    /// Does it still ask for frames to get somewhere?
    pub fn is_on_its_way(&self) -> bool {
        self.goal.is_some()
    }

    /// The whole text, as it is shown.
    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).rendered_text().as_str().to_owned()
    }

    pub fn scroll_top(&self, cx: &App) -> ListOffset {
        self.state.read(cx).list_state().logical_scroll_top()
    }

    fn reach_goal(&mut self, window: &Window, cx: &mut App) {
        let state = self.state.read(cx);
        let Some(goal) = self.goal else { return };
        let is_empty = state.list_state().item_count() == 0;
        if state.is_parsing() || (is_empty && self.waited < MOST_WAITED) {
            self.waited += u8::from(!state.is_parsing());
            return window.request_animation_frame();
        }
        self.goal = None;
        self.kept.set(None);
        let list = state.list_state().clone();
        let (Goal::Top(at) | Goal::Seen(at)) = goal;
        if goal == Goal::Top(0) {
            return list.scroll_to(ListOffset::default());
        }
        // Something at the place may not be shown, such as the name of an anchor. What comes after it is.
        let text = state.rendered_text();
        let Some(found) = text.range_for_source(at..text.source().len()) else { return };
        if matches!(goal, Goal::Top(_)) {
            // From below, it comes up only as far as the upper edge.
            list.scroll_to_end();
        }
        self.state.update(cx, |state, cx| {
            // The place is one of this very text.
            let _ = state.reveal_range(found.start..found.start, cx);
        });
    }

    /// Moves with the keys that a reader expects. False when the key is another one.
    pub fn press(&self, event: &KeyDownEvent, window: &Window, cx: &mut App) -> bool {
        let key = &event.keystroke;
        if key.modifiers.modified() && !(key.modifiers.shift && key.key == "space") {
            return false;
        }
        let list = self.state.read(cx).list_state().clone();
        let step = dp(STEP).to_pixels(window.rem_size());
        let page = list.viewport_bounds().size.height * 0.9;
        match key.key.as_str() {
            "down" => list.scroll_by(step),
            "up" => list.scroll_by(-step),
            "space" if key.modifiers.shift => list.scroll_by(-page),
            "pagedown" | "space" => list.scroll_by(page),
            "pageup" => list.scroll_by(-page),
            "home" => list.scroll_to(ListOffset::default()),
            "end" => list.scroll_to_end(),
            _ => return false,
        }
        self.state.update(cx, |_, cx| cx.notify());
        true
    }

    /// `follow` gets the address of a link.
    pub fn draw(
        &mut self,
        folder: &Path,
        root: &Path,
        mono: SharedString,
        follow: impl Fn(&SharedString, &mut Window, &mut App) + Send + Sync + 'static,
        window: &Window,
        cx: &mut App,
    ) -> AnyElement {
        self.reach_goal(window, cx);
        let palette = Palette::get(cx);
        let scrolls = {
            let mut style = StyleRefinement::default().border_color(palette.line);
            style.overflow.x = Some(Overflow::Scroll);
            style
        };
        let code = StyleRefinement::default().bg(palette.panel).font_family(mono).text_size(dp(TEXT - 1.5));
        let style = TextViewStyle::default()
            .code_block(code)
            .inline_code(HighlightStyle { background_color: Some(palette.hover), ..HighlightStyle::default() })
            .table(scrolls)
            .table_head(StyleRefinement::default().bg(palette.panel).text_color(palette.text));
        let widest = dp(WIDEST).to_pixels(window.rem_size());
        let margin = ((self.width.get() - widest) / 2.0).max(dp(MARGIN).to_pixels(window.rem_size()));
        let view = TextView::new(&self.state)
            .style(style)
            .markdown_extensions(self.extensions.clone())
            .selectable(true)
            .scrollable(true)
            .code_block_actions(move |block, _, _| {
                let code = block.code();
                tool("copy-code", COPY, "Copy the code", palette)
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(code.to_string())))
            })
            .image_source(|address| ImageSource::Resource(Resource::Uri(address.clone())))
            .on_link_click(move |address, _, window, cx| follow(address, window, cx))
            .link_tooltip(|address, window, cx| Tooltip::new(shown(address)).build(window, cx))
            .px(margin)
            .pt(dp(10.0));
        let (kept, state, width) = (self.kept.clone(), self.state.clone(), self.width.clone());
        let before = canvas(
            move |bounds, window, cx| {
                if width.replace(bounds.size.width) != bounds.size.width {
                    // The margins are for another width.
                    window.request_animation_frame();
                }
                let state = state.read(cx);
                if !state.is_parsing()
                    && let Some(at) = kept.take()
                {
                    state.list_state().scroll_to(at);
                }
            },
            |_, (), _, _| {},
        );
        let pictures = ShownPictures { folder: folder.to_path_buf(), root: root.to_path_buf() };
        let content = div()
            .relative()
            .size_full()
            .text_size(dp(TEXT))
            .line_height(gpui::relative(1.6))
            .text_color(palette.text)
            // It comes first, so that the list finds the place before it is laid out.
            .child(before.absolute().inset_0())
            .child(view);
        image_cache(pictures).size_full().child(content).into_any_element()
    }
}

/// An address for the user, before they follow it.
fn shown(address: &str) -> String {
    let address = one_line(address);
    let cut = address.char_indices().nth(LONGEST_SHOWN);
    cut.map_or_else(|| address.clone(), |(at, _)| format!("{}\u{2026}", &address[..at]))
}
