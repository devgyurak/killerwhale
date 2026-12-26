//! A Markdown file as readers see it.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, BoxShadow, ClipboardItem, Div, ElementId, Entity, FontWeight, HighlightStyle, KeyDownEvent,
    ListOffset, Overflow, Pixels, SharedString, StyleRefinement, WeakEntity, Window, canvas, div, px, relative,
};
use gpui_base::{TextView, TextViewStyle};
use gpui_component::ActiveTheme as _;
use gpui_component::text::{FrontmatterPlugin, MarkdownExtensions, MarkdownNode, TextViewState, markdown_ast};
use gpui_component::tooltip::Tooltip;
use kw_core::markdown::{self, FoldHead, Look, Obstacle, Shown, Table};
use kw_core::path::one_line;

use crate::assets::{COPY, arrow};
use crate::pictures::{self, Pictures, Scope, Wanted, on_deep_stack, pictures};
use crate::theme::{self, Palette, dp};
use crate::tool::{toggle, tool};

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

/// Between the line below a heading and the text.
const GAP: f32 = 10.0;
/// About the width of a letter, and what a cell has beside its text.
const LETTER: f32 = 7.4;
const BESIDE: f32 = 27.0;
/// Fine enough for columns of any width.
const TRACKS: f32 = 240.0;

/// Quotes that begin with `[!NOTE]` and the like, as on GitHub.
const CALLOUTS: [(&str, &str); 5] =
    [("note", "Note"), ("tip", "Tip"), ("important", "Important"), ("warning", "Warning"), ("caution", "Caution")];

fn callout(title: &'static str, cx: &App) -> Div {
    let palette = Palette::get(cx);
    let color = if matches!(title, "Warning" | "Caution") { palette.danger } else { palette.dim };
    let heading = div().text_color(color).font_weight(FontWeight::SEMIBOLD).child(title);
    div().pl(dp(14.0)).py(dp(6.0)).mb(dp(10.0)).border_l_2().border_color(color).child(heading)
}

/// What a reader does in a text that others have to answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReaderSignal {
    /// A click on a link with this address.
    Follow(SharedString),
    /// Opens or closes one of the parts that fold.
    Turn(usize),
    LoadPictures,
}

type Tell = dyn Fn(ReaderSignal, &mut App) + Send + Sync;

/// What the parts of a text need that are drawn here and not by the library.
struct Parts {
    tell: Box<Tell>,
    /// Of the last frame.
    look: Mutex<(WeakEntity<Pictures>, SharedString)>,
}

impl Parts {
    /// A piece of HTML in such a part, which looks like the rest.
    fn dressed(self: &Arc<Self>, view: TextView, cx: &App) -> TextView {
        let (pictures, mono) = self.look.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let own = self.clone();
        view.style(style(mono, cx))
            .image_source(move |address| pictures::source(pictures.clone(), address))
            .on_link_click(move |address, _, _, cx| (own.tell)(ReaderSignal::Follow(address.clone()), cx))
            .link_tooltip(|address, window, cx| Tooltip::new(shown(address)).build(window, cx))
    }
}

/// A line below a heading, with a gap below the line. The list of the blocks takes no margin into account, so both are
/// drawn into the block: a strip in the color of the line, and most of it in the color of the page again.
fn underlined(cx: &App) -> StyleRefinement {
    let palette = Palette::get(cx);
    let strip = |height: Pixels, color| BoxShadow::new(px(0.0), -height, color).inset();
    let gap = theme::pixels(GAP, cx);
    StyleRefinement::default()
        .pb(gap + theme::pixels(6.0, cx))
        .shadow(vec![strip(gap + px(1.0), palette.line), strip(gap, palette.ground)])
}

fn style(mono: SharedString, cx: &App) -> TextViewStyle {
    let palette = Palette::get(cx);
    let theme = cx.theme();
    let underlined = underlined(cx);
    let rounded = StyleRefinement::default().rounded(dp(4.0));
    let mut table = rounded.clone().border_color(palette.line);
    table.overflow.x = Some(Overflow::Scroll);
    TextViewStyle::default()
        .with_foreground(palette.text)
        .with_muted_foreground(palette.dim)
        .with_link(theme.link)
        .with_link_hover(theme.link_hover)
        .with_selection(theme.selection)
        .with_code_background(palette.panel)
        .with_border(palette.line)
        .with_code_block(rounded.bg(palette.panel).font_family(mono).text_size(dp(TEXT - 1.5)))
        .with_inline_code(HighlightStyle { background_color: Some(palette.hover), ..HighlightStyle::default() })
        .with_table(table)
        .with_table_head(StyleRefinement::default().bg(palette.panel).text_color(palette.text))
        .with_table_row_hover(theme.table_hover)
        .with_dark(palette.is_dark)
        .with_heading(move |level| if level <= 2 { underlined.clone() } else { StyleRefinement::default() })
}

fn draw_fold(head: &FoldHead, parts: &Arc<Parts>, cx: &App) -> impl IntoElement + use<> {
    let palette = Palette::get(cx);
    let (index, own) = (head.index, parts.clone());
    let title = parts.dressed(TextView::html(("fold-title", index), head.html.clone()), cx);
    let row = div().id(("fold", index)).flex().items_start().gap(dp(6.0)).py(dp(2.0)).rounded(dp(4.0));
    row.cursor_pointer()
        .hover(|row| row.bg(palette.hover))
        .on_click(move |_, _, cx| (own.tell)(ReaderSignal::Turn(index), cx))
        .child(div().flex_none().pt(dp(5.0)).child(arrow(head.is_open, dp(12.0), palette.dim)))
        .child(div().flex_1().min_w_0().child(title))
}

/// Where the columns of a table begin and end, in tracks of the same width.
fn edges(widths: &[usize]) -> Vec<i16> {
    let width = |letters: &usize| *letters as f32 * LETTER + BESIDE;
    let sum: f32 = widths.iter().map(width).sum();
    let mut edges = vec![0];
    let (mut at, mut last) = (0.0, 0);
    for letters in widths {
        at += width(letters);
        last = ((at / sum * TRACKS).round() as i16).max(last + 1);
        edges.push(last);
    }
    edges
}

fn draw_table(id: &ElementId, table: &Table, parts: &Arc<Parts>, cx: &App) -> impl IntoElement + use<> {
    let palette = Palette::get(cx);
    let edges = edges(&table.widths);
    let line = |at: usize| i16::try_from(at + 1).unwrap_or(i16::MAX);
    let edge = |column: usize| edges.get(column).or(edges.last()).copied().unwrap_or_default() + 1;
    let cells = table.rows.iter().enumerate().flat_map(|(row, cells)| cells.iter().map(move |cell| (row, cell)));
    let cells = cells.map(|(row, cell)| {
        let name = SharedString::from(format!("{id}-{row}-{}", cell.column));
        let text = parts.dressed(TextView::html(name, cell.html.clone()), cx).selectable(true);
        let own = div().px(dp(13.0)).py(dp(6.0)).min_w_0().border_r_1().border_b_1().border_color(palette.line);
        own.when(cell.is_head, |own| own.bg(palette.panel).font_weight(FontWeight::SEMIBOLD))
            .col_start(edge(cell.column))
            .col_end(edge(cell.column + cell.columns))
            .row_start(line(row))
            .row_end(line(row + cell.rows))
            .child(text)
    });
    let width: f32 = table.widths.iter().map(|letters| *letters as f32 * LETTER + BESIDE).sum();
    let tracks = edges.last().copied().unwrap_or(1).unsigned_abs();
    let grid = div().grid().grid_cols(tracks).w(dp(width)).max_w_full();
    grid.border_t_1().border_l_1().border_color(palette.line).children(cells)
}

fn extensions(parts: &Arc<Parts>) -> MarkdownExtensions {
    let html = |node: &markdown_ast::Node| match node {
        markdown_ast::Node::Html(html) => Some(html.value.clone()),
        _ => None,
    };
    let extensions = MarkdownExtensions::default()
        .frontmatter()
        .plugin(FrontmatterPlugin::new())
        .block_parser(move |node, cx| {
            let head = markdown::fold_head(&html(node)?)?;
            let text = head.text.clone();
            Some(
                MarkdownNode::new("fold", head)
                    .text(text)
                    .markdown(cx.node_source(node).unwrap_or_default().to_owned()),
            )
        })
        .block_parser(move |node, cx| {
            let table = markdown::table(&html(node)?)?;
            let row = |cells: &Vec<markdown::Cell>| {
                cells.iter().map(|cell| cell.text.as_str()).collect::<Vec<_>>().join("\t")
            };
            let text = table.rows.iter().map(row).collect::<Vec<_>>().join("\n");
            let source = cx.node_source(node).unwrap_or_default().to_owned();
            Some(MarkdownNode::new("table-of-html", table).text(text).markdown(source))
        });
    let (folds, tables) = (parts.clone(), parts.clone());
    let extensions = extensions
        .block_renderer("fold", move |node, _, cx| {
            div().children(node.data::<FoldHead>().map(|head| draw_fold(head, &folds, cx)))
        })
        .block_renderer("table-of-html", move |node, _, cx| {
            let at = node.source_range().map_or(0, |range| range.start);
            let id = ElementId::from(("table", at));
            div().children(node.data::<Table>().map(|table| draw_table(&id, table, &tables, cx)))
        });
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

/// Whether a reader gets to a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    There,
    /// It is in a part that was closed. The text has to be read again.
    Hidden,
    Nowhere,
}

/// A text that can be shown, with its places.
pub struct Checked {
    shown: Shown,
    look: Look,
}

/// How a text looks that nobody has read yet.
pub fn first_look(cx: &App) -> Look {
    Look { is_dark: Palette::get(cx).is_dark, ..Look::default() }
}

/// Reads a text before the parser of the window gets it, which goes down with every level of it.
pub async fn check(text: String, look: Look) -> Result<Checked, SharedString> {
    let read = move || {
        let shown = markdown::show(&text, &look)?;
        Ok(Checked { shown, look })
    };
    let checked = on_deep_stack(read).await.ok_or("The file could not be read")?;
    checked.map_err(|obstacle: Obstacle| obstacle.to_string().into())
}

pub struct Preview {
    state: Entity<TextViewState>,
    shown: Shown,
    /// How it was read.
    look: Look,
    /// What the reader has turned since then, too.
    turned: BTreeSet<String>,
    /// Pictures from the web that the reader wants. Others that an agent writes into the text later are not loaded.
    wanted: Arc<BTreeSet<String>>,
    parts: Arc<Parts>,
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
    /// `tell` hears what the reader does.
    pub fn new(checked: Checked, tell: impl Fn(ReaderSignal, &mut App) + Send + Sync + 'static, cx: &mut App) -> Self {
        let look = Mutex::new((WeakEntity::new_invalid(), SharedString::default()));
        let parts = Arc::new(Parts { tell: Box::new(tell), look });
        Self {
            state: cx.new(|cx| TextViewState::markdown(&checked.shown.text, cx)),
            shown: checked.shown,
            look: checked.look,
            turned: BTreeSet::new(),
            wanted: Arc::default(),
            extensions: extensions(&parts),
            parts,
            goal: None,
            waited: 0,
            kept: Rc::default(),
            width: Rc::default(),
        }
    }

    /// How the text should be read next.
    pub fn look(&self, cx: &App) -> Look {
        Look { is_dark: Palette::get(cx).is_dark, turned: self.turned.clone() }
    }

    /// How it was read.
    pub fn shown_look(&self) -> &Look {
        &self.look
    }

    /// Opens or closes a part. False when there is none.
    pub fn turn(&mut self, fold: usize) -> bool {
        let Some(fold) = self.shown.folds.get(fold) else { return false };
        if !self.turned.remove(&fold.name) {
            self.turned.insert(fold.name.clone());
        }
        true
    }

    pub fn load_pictures(&mut self) {
        self.wanted = Arc::new(self.shown.web.union(&self.wanted).cloned().collect());
    }

    pub fn show(&mut self, checked: Checked, cx: &mut App) {
        let old = std::mem::replace(&mut self.shown, checked.shown).text;
        self.look = checked.look;
        let text = &self.shown.text;
        if old == *text {
            return;
        }
        self.state.update(cx, |state, cx| {
            if self.kept.get().is_none() {
                self.kept.set(Some(state.list_state().logical_scroll_top()));
            }
            if text.starts_with(&old) {
                // The library would read only the end of a text that has grown, and see something else in it than in the
                // whole text, which is what has been checked. Nothing grows out of this one. It is as long, as the
                // library reads short texts at once and shows the old text until a long one is read.
                let other = if text.starts_with('x') { "y" } else { "x" };
                state.set_text(&other.repeat(text.len()), cx);
            }
            state.set_text(text, cx);
        });
    }

    /// Goes to a place by its name.
    pub fn go(&mut self, name: &str) -> Way {
        let Some(at) = self.shown.places.find(name) else { return Way::Nowhere };
        let hiding: Vec<_> = self.shown.hiding(at).map(str::to_owned).collect();
        if !hiding.is_empty() {
            for name in hiding {
                if !self.turned.remove(&name) {
                    self.turned.insert(name);
                }
            }
            return Way::Hidden;
        }
        self.goal = Some(Goal::Top(self.shown.place(at)));
        self.waited = 0;
        Way::There
    }

    /// Follows whoever writes beside it.
    pub fn follow(&mut self, at: usize) {
        self.goal = Some(Goal::Seen(self.shown.place(at)));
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

    /// Pictures from the web are only there when the user wants them, here or everywhere.
    fn offer(&self, count: usize, cx: &App) -> Div {
        let palette = Palette::get(cx);
        let text = if count == 1 {
            "One picture from the web is not loaded".to_owned()
        } else {
            format!("{count} pictures from the web are not loaded")
        };
        let parts = self.parts.clone();
        let row = div().flex().flex_none().items_center().gap(dp(8.0)).px(dp(12.0)).py(dp(4.0)).bg(palette.panel);
        row.border_b_1().border_color(palette.line).text_size(theme::SMALL).text_color(palette.dim).child(text).child(
            toggle("load-pictures", "Load", false, palette)
                .border_1()
                .border_color(palette.line)
                .text_color(palette.text)
                .on_click(move |_, _, cx| (parts.tell)(ReaderSignal::LoadPictures, cx)),
        )
    }

    pub fn draw(
        &mut self,
        folder: &Path,
        root: &Path,
        has_web: bool,
        mono: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.reach_goal(window, cx);
        let palette = Palette::get(cx);
        let web = if has_web { Wanted::All } else { Wanted::These(self.wanted.clone()) };
        let scope = Scope { folder: folder.to_path_buf(), root: root.to_path_buf(), web };
        let pictures = pictures(scope, &self.state, window, cx).downgrade();
        *self.parts.look.lock().unwrap_or_else(PoisonError::into_inner) = (pictures, mono);
        let widest = dp(WIDEST).to_pixels(window.rem_size());
        let margin = ((self.width.get() - widest) / 2.0).max(dp(MARGIN).to_pixels(window.rem_size()));
        let view = self
            .parts
            .dressed(TextView::new(&self.state), cx)
            .markdown_extensions(self.extensions.clone())
            .selectable(true)
            .scrollable(true)
            .code_block_actions(move |block, _, _| {
                let code = block.code();
                tool("copy-code", COPY, "Copy the code", palette)
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(code.to_string())))
            })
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
        let content = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .text_size(dp(TEXT))
            .line_height(relative(1.6))
            .text_color(palette.text)
            // It comes first, so that the list finds the place before it is laid out.
            .child(before.absolute().inset_0())
            .child(view);
        let missing = if has_web { 0 } else { self.shown.web.difference(&self.wanted).count() };
        let offer = (missing > 0).then(|| self.offer(missing, cx));
        div().flex().flex_col().size_full().children(offer).child(content).into_any_element()
    }
}

/// An address for the user, before they follow it.
fn shown(address: &str) -> String {
    let address = one_line(address);
    let cut = address.char_indices().nth(LONGEST_SHOWN);
    cut.map_or_else(|| address.clone(), |(at, _)| format!("{}\u{2026}", &address[..at]))
}
