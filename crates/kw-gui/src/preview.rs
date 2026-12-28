//! A Markdown file as readers see it.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, BoxShadow, ClipboardItem, Div, ElementId, Entity, FocusHandle, FontWeight, HighlightStyle, Hsla,
    KeyDownEvent, ListOffset, Overflow, Pixels, SharedString, StyleRefinement, WeakEntity, Window, canvas, div, img,
    px, relative,
};
use gpui_base::{TextView, TextViewStyle};
use gpui_component::ActiveTheme as _;
use gpui_component::text::{
    FrontmatterPlugin, MarkdownExtensions, MarkdownNode, RangeHighlight, RenderedText, TextViewState, markdown_ast,
};
use gpui_component::tooltip::Tooltip;
use kw_core::files::is_inside;
use kw_core::markdown::{self, BESIDE, COLUMN, FoldHead, Heading, LETTER, Look, Obstacle, Shown, Table, is_diagram};
use kw_core::path::one_line;
use kw_core::seek::seek;
use kw_core::words::text;

use crate::assets::{COPY, arrow};
use crate::files::Files;
use crate::pictures::{self, Pictures, Scope, Wanted, on_deep_stack, pictures};
use crate::syntax::block_colors;
use crate::theme::{self, Palette, dp};
use crate::tool::{toggle, tool};

const TEXT: f32 = 14.0;
const MARGIN: f32 = 28.0;
/// How far an arrow key goes.
const STEP: f32 = 40.0;
/// Letters of an address that are shown before it is followed.
const LONGEST_SHOWN: usize = 200;
/// Places that are marked when somebody looks for words. More of them help nobody.
pub const MOST_FOUND: usize = 1000;
/// Blocks are there with the first frame after a text was read, or the one after it.
const MOST_WAITED: u8 = 5;

/// Between the line below a heading and the text.
const GAP: f32 = 10.0;
/// Fine enough for columns of any width.
const TRACKS: f32 = 240.0;

/// Quotes that begin with `[!NOTE]` and the like, as on GitHub.
const CALLOUTS: [(&str, &str); 5] = [
    ("note", later!("Note")),
    ("tip", later!("Tip")),
    ("important", later!("Important")),
    ("warning", later!("Warning")),
    ("caution", later!("Caution")),
];

fn callout(title: &'static str, cx: &App) -> Div {
    let palette = Palette::get(cx);
    let color = if matches!(title, "Warning" | "Caution") { palette.danger } else { palette.dim };
    let heading = div().text_color(color).font_weight(FontWeight::SEMIBOLD).child(text(title));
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
    /// The set of picture files in this preview changed.
    Pictures,
}

pub(crate) type Tell = dyn Fn(ReaderSignal, &mut App) + Send + Sync;

/// What the parts of a text need that are drawn here and not by the library.
struct Parts {
    tell: Arc<Tell>,
    /// Of the last frame.
    look: Mutex<(WeakEntity<Pictures>, SharedString)>,
    /// What somebody looks for. The library marks nothing in these parts.
    words: Mutex<String>,
}

impl Parts {
    /// Does a part have the words that somebody looks for?
    fn has_words(&self, text: &str) -> bool {
        let words = self.words.lock().unwrap_or_else(PoisonError::into_inner);
        !words.is_empty() && !seek(text, &words, 1).0.is_empty()
    }

    /// A piece of HTML in such a part, which looks like the rest.
    fn dressed(self: &Arc<Self>, view: TextView, cx: &App) -> TextView {
        let (pictures, mono) = self.look.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let own = self.clone();
        view.style(style(mono, cx))
            .shared_code_block_highlighter(block_colors(&cx.theme().highlight_theme))
            .image_source(move |address| pictures::named(pictures.clone(), address))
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
        .when(parts.has_words(&head.text), |row| row.bg(marked(cx)))
        .child(div().flex_none().pt(dp(5.0)).child(arrow(head.is_open, dp(12.0), palette.dim)))
        .child(div().flex_1().min_w_0().child(title))
}

/// Behind words that somebody looks for.
fn marked(cx: &App) -> Hsla {
    cx.theme().selection.opacity(0.45)
}

/// The picture of a diagram, or its source and why there is none.
fn draw_diagram(source: &SharedString, parts: &Arc<Parts>, cx: &App) -> Div {
    let palette = Palette::get(cx);
    let (pictures, mono) = parts.look.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let address = pictures::diagram(source, palette.is_dark);
    let why = pictures.upgrade().and_then(|pictures| pictures.read(cx).reason(&address));
    let part = div().w_full().py(dp(6.0));
    let Some(why) = why else {
        return part.flex().justify_center().child(img(pictures::source(pictures, &address)).max_w_full());
    };
    let text = div().p(dp(12.0)).rounded(dp(4.0)).bg(palette.panel).font_family(mono).text_size(dp(TEXT - 1.5));
    let why = div()
        .pb(dp(4.0))
        .text_size(theme::SMALL)
        .text_color(palette.dim)
        .child(t!("This diagram is not drawn: {why}", why = why));
    part.child(why).child(text.child(source.clone()))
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
            .when(parts.has_words(&cell.text), |own| own.bg(marked(cx)))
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
    let extensions = extensions.block_parser(move |node, cx| {
        let markdown_ast::Node::Code(code) = node else { return None };
        is_diagram(code.lang.as_deref()).then(|| {
            // What it was written as is nothing that a reader sees, or finds.
            MarkdownNode::new("diagram", SharedString::from(code.value.clone()))
                .text("")
                .markdown(cx.node_source(node).unwrap_or_default().to_owned())
        })
    });
    let (folds, tables, diagrams) = (parts.clone(), parts.clone(), parts.clone());
    let extensions = extensions
        .block_renderer("diagram", move |node, _, cx| {
            div().children(node.data::<SharedString>().map(|source| draw_diagram(source, &diagrams, cx)))
        })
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
    let checked = on_deep_stack(read).await.ok_or(t!("The file could not be read"))?;
    checked.map_err(|obstacle: Obstacle| obstacle.to_string().into())
}

/// The words somebody looks for.
#[derive(Default)]
struct Seeking {
    words: String,
    /// The text they were looked for in.
    text: Option<RenderedText>,
    places: Vec<Range<usize>>,
    /// There are more.
    is_cut: bool,
    chosen: usize,
}

pub struct Preview {
    state: Entity<TextViewState>,
    files: Entity<Files>,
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
    seeking: Seeking,
    /// Frames without a block since the text was read. An empty text never has one.
    waited: u8,
    /// Where the reader was before the text changed. A new number of blocks begins at the top otherwise.
    kept: Rc<Cell<Option<ListOffset>>>,
    /// Of the last frame.
    width: Rc<Cell<Pixels>>,
    /// Local pictures of this text in order, for this folder and root.
    known: Vec<PathBuf>,
    known_for: Option<(PathBuf, PathBuf)>,
}

impl Preview {
    /// `tell` hears what the reader does.
    pub fn new(
        checked: Checked,
        tell: impl Fn(ReaderSignal, &mut App) + Send + Sync + 'static,
        files: Entity<Files>,
        cx: &mut App,
    ) -> Self {
        let look = Mutex::new((WeakEntity::new_invalid(), SharedString::default()));
        let tell: Arc<Tell> = Arc::new(tell);
        let parts = Arc::new(Parts { tell: tell.clone(), look, words: Mutex::default() });
        Self {
            state: cx.new(|cx| TextViewState::markdown(&checked.shown.text, cx)),
            files,
            shown: checked.shown,
            look: checked.look,
            turned: BTreeSet::new(),
            wanted: Arc::default(),
            extensions: extensions(&parts),
            parts,
            goal: None,
            seeking: Seeking::default(),
            waited: 0,
            kept: Rc::default(),
            width: Rc::default(),
            known: Vec::new(),
            known_for: None,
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

    /// Pictures of the workspace that this preview shows, relative to its root.
    pub fn picture_paths(&self, cx: &App) -> Vec<PathBuf> {
        let weak = self.parts.look.lock().unwrap_or_else(PoisonError::into_inner).0.clone();
        weak.upgrade().map(|pictures| pictures.read(cx).watched_paths()).unwrap_or_default()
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
        self.known_for = None;
        let text = &self.shown.text;
        if old == *text {
            return;
        }
        let pictures = self.parts.look.lock().unwrap_or_else(PoisonError::into_inner).0.clone();
        // Without them none were shown yet.
        let _ = pictures.update(cx, |pictures, _| {
            pictures.begin_anew();
        });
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
        self.shown.places.find(name).map_or(Way::Nowhere, |at| self.go_to(at))
    }

    pub fn headings(&self) -> &[Heading] {
        self.shown.places.headings()
    }

    /// Why this diagram of the text has no picture.
    pub fn diagram_trouble(&self, source: &str, cx: &App) -> Option<SharedString> {
        let pictures = self.parts.look.lock().unwrap_or_else(PoisonError::into_inner).0.clone();
        pictures.upgrade()?.read(cx).reason(&pictures::diagram(source, Palette::get(cx).is_dark))
    }

    /// Goes to a place in the source.
    pub fn go_to(&mut self, at: usize) -> Way {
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

    /// Marks these words wherever they are, and shows the first ones. None when there are no words.
    pub fn seek(&mut self, words: &str, cx: &mut App) {
        // A field also says that it has changed when somebody presses Enter in it.
        if words == self.seeking.words {
            return;
        }
        self.seeking = Seeking { words: words.to_owned(), ..Seeking::default() };
        words.clone_into(&mut self.parts.words.lock().unwrap_or_else(PoisonError::into_inner));
        if words.is_empty() {
            return self.mark(cx);
        }
        self.look_again(cx);
        self.reveal(cx);
    }

    /// Goes to the next place with the words, or the one before, and round at the ends.
    pub fn step(&mut self, is_next: bool, cx: &mut App) {
        self.look_at_new_text(cx);
        let count = self.seeking.places.len();
        if count == 0 {
            return;
        }
        self.seeking.chosen = (self.seeking.chosen + if is_next { 1 } else { count - 1 }) % count;
        self.mark(cx);
        self.reveal(cx);
    }

    /// Which place is shown, and how many there are.
    pub fn found(&self) -> (usize, usize) {
        (self.seeking.chosen, self.seeking.places.len())
    }

    /// Are there more places than are marked?
    pub fn is_cut(&self) -> bool {
        self.seeking.is_cut
    }

    /// The places are those of an old text for a moment.
    fn look_at_new_text(&mut self, cx: &mut App) {
        let state = self.state.read(cx);
        let is_old = self.seeking.text.as_ref().is_some_and(|text| *text != state.rendered_text());
        if is_old && !state.is_parsing() {
            self.look_again(cx);
        }
    }

    /// Finds the words in the text as it is now. The reader stays where they are.
    fn look_again(&mut self, cx: &mut App) {
        let text = self.state.read(cx).rendered_text();
        (self.seeking.places, self.seeking.is_cut) = seek(text.as_str(), &self.seeking.words, MOST_FOUND);
        self.seeking.chosen = self.seeking.chosen.min(self.seeking.places.len().saturating_sub(1));
        self.seeking.text = Some(text);
        self.mark(cx);
    }

    fn mark(&self, cx: &mut App) {
        let chosen = self.seeking.chosen;
        let (usual, own) = (marked(cx), cx.theme().selection);
        let marks = self.seeking.places.iter().enumerate();
        let marks = marks.map(|(at, place)| RangeHighlight::new(place.clone(), if at == chosen { own } else { usual }));
        let marks: Vec<_> = marks.collect();
        self.state.update(cx, |state, cx| {
            // The places are those of this very text.
            let _ = state.set_range_highlights(marks, cx);
        });
    }

    fn reveal(&mut self, cx: &mut App) {
        let Some(place) = self.seeking.places.get(self.seeking.chosen).cloned() else { return };
        // Nobody goes anywhere else meanwhile.
        self.goal = None;
        self.state.update(cx, |state, cx| {
            // The same.
            let _ = state.reveal_range(place, cx);
        });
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

    /// Has the keyboard after a click into the text.
    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).focus_handle().clone()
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
        let text = tn!(count, "One picture from the web is not loaded", "{count} pictures from the web are not loaded");
        let parts = self.parts.clone();
        let row = div().flex().flex_none().items_center().gap(dp(8.0)).px(dp(12.0)).py(dp(4.0)).bg(palette.panel);
        row.border_b_1().border_color(palette.line).text_size(theme::SMALL).text_color(palette.dim).child(text).child(
            toggle("load-pictures", t!("Load"), false, palette)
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
        self.look_at_new_text(cx);
        let palette = Palette::get(cx);
        let web = if has_web { Wanted::All } else { Wanted::These(self.wanted.clone()) };
        let scope = Scope { folder: folder.to_path_buf(), root: root.to_path_buf(), web };
        let place = (folder.to_path_buf(), root.to_path_buf());
        if self.known_for.as_ref() != Some(&place) {
            let mut known = Vec::new();
            let mut seen = BTreeSet::new();
            for address in &self.shown.pictures {
                let Some(path) = pictures::picture(address, folder, root) else { continue };
                let Ok(relative) = path.strip_prefix(root) else { continue };
                if !is_inside(relative) {
                    continue;
                }
                let relative = relative.to_path_buf();
                if seen.insert(relative.clone()) {
                    known.push(relative);
                    if known.len() >= pictures::MOST_WATCHED_PICTURES {
                        break;
                    }
                }
            }
            self.known = known;
            self.known_for = Some(place);
        }
        let known = self.known.clone();
        let pictures =
            pictures(scope, &self.state, self.parts.tell.clone(), &self.files, known, window, cx).downgrade();
        *self.parts.look.lock().unwrap_or_else(PoisonError::into_inner) = (pictures, mono);
        let widest = dp(COLUMN).to_pixels(window.rem_size());
        let margin = ((self.width.get() - widest) / 2.0).max(dp(MARGIN).to_pixels(window.rem_size()));
        let view = self
            .parts
            .dressed(TextView::new(&self.state), cx)
            .markdown_extensions(self.extensions.clone())
            .selectable(true)
            .scrollable(true)
            .code_block_actions(move |block, _, _| {
                let code = block.code();
                tool("copy-code", COPY, t!("Copy the code"), palette)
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
