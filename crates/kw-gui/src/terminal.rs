//! One terminal in the window.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, ExternalPaths, FocusHandle, Focusable, Font,
    FontFallbacks, FontFeatures, FontStyle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, InteractiveElement, IntoElement, KeyDownEvent, LayoutId, Modifiers, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels, Point, Render, Rgba,
    ScrollDelta, ScrollEvent, ShapedLine, StatefulInteractiveElement, Style, Styled, Subscription, Task, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, outline, point, px, relative, rgba, size,
};
use gpui_component::Sizable;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenu};
use kw_core::session::GridSize;
use libghostty_vt::key::{Key, Mods};
use libghostty_vt::mouse;
use libghostty_vt::style::Underline;
use unicode_width::UnicodeWidthChar as _;

use crate::assets::{CLOSE, DOWN, UP};
use crate::boxes::{self, Shape, Step};
use crate::emulator::{
    CellSize, Copied, Cursor, Deeds, Emulator, Frame, Ink, Link, MOST_MATCHES, Mark, Press, Row, Run, Scroll, Spot,
    UnsafePaste,
};
use crate::ghostty::{Adjust, Color, CopyOnSelect, CursorShape, FONT_SIZE, Settings};
use crate::links::Target;
use crate::theme::{self, Palette};
use crate::tool::tool;
use crate::words::Hinted;
use crate::{hangul, keys, shell};

actions!(terminal, [Copy, Paste, SelectAll, Find, FindOlder, FindNewer, Larger, Smaller, UsualSize]);

/// Name of the terminal in key bindings.
pub const CONTEXT: &str = "Terminal";
/// The same with the bar open that looks for text.
pub const FINDING: &str = "Finding";
const FAINT: f32 = 0.5;
/// How long the window may be busy with looking for text before it draws again.
const LOOK: Duration = Duration::from_millis(4);
/// Room for the bar that shows the place in the output, and the least it is high.
const BAR: f32 = 8.0;
const LEAST_THUMB: f32 = 24.0;
/// How often lines go by while text is selected beyond the edge.
const STEP: Duration = Duration::from_millis(40);
/// As long as in Ghostty.
const BLINK: Duration = Duration::from_millis(600);
/// Longer than anything an input method looks back at.
const MOST_RECENT: usize = 4096;
#[cfg(target_os = "macos")]
const USUAL_FONTS: [&str; 3] = ["JetBrains Mono", "SF Mono", "Menlo"];
#[cfg(not(target_os = "macos"))]
const USUAL_FONTS: [&str; 3] = ["JetBrains Mono", "DejaVu Sans Mono", "Liberation Mono"];

/// Where input goes. Must not wait: a program that takes no input would freeze the window.
pub trait Wire: 'static {
    fn send(&self, bytes: Vec<u8>);
    fn resize(&self, size: GridSize);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalSignal {
    /// Text that could run commands. Pasting it again confirmed types it.
    UnsafePaste(String),
    /// The user has followed a link.
    Open(Target),
    /// The program wants to be looked at.
    Rang,
}

pub fn hsla(color: Color) -> Hsla {
    let part = |value: u8| f32::from(value) / 255.0;
    Rgba { r: part(color.0), g: part(color.1), b: part(color.2), a: 1.0 }.into()
}

/// Letters that take two cells.
const WIDE: [char; 3] = ['\u{ac00}', '\u{6f22}', '\u{3042}'];
/// The last word of fonts that call every letter one cell wide. The same font without it mostly does not.
const NARROW: &str = " Mono";

/// The fonts of the terminals, for text of files. Unlike in a terminal nobody puts each letter into its cells there, so
/// fonts that call wide letters as narrow as others would draw them on top of each other.
pub fn font(settings: &Settings, cx: &App) -> Font {
    let text = cx.text_system();
    let is_narrow = |name: &str| {
        let font = text.resolve_font(&gpui::font(name.to_owned()));
        // The error is for a letter that is not in the font, which another one draws then.
        let width = |letter| text.advance(font, px(FONT_SIZE), letter).ok().map(|advance| advance.width);
        let Some(usual) = width('M') else { return false };
        WIDE.into_iter().filter_map(width).any(|wide| crowds(width('i'), usual, wide))
    };
    with_fonts(settings, for_files(fonts(settings, cx), |name| is_there(name, cx), is_narrow))
}

/// Would letters as wide as `wide` lie on top of each other? In a font whose letters are not all of one width, an M is
/// nearly as wide as they are, and they have their room.
fn crowds(thin: Option<Pixels>, usual: Pixels, wide: Pixels) -> bool {
    thin.is_none_or(|thin| thin > usual * 0.9) && wide < usual * 1.5
}

fn for_files(fonts: Vec<String>, is_there: impl Fn(&str) -> bool, is_narrow: impl Fn(&str) -> bool) -> Vec<String> {
    let better = |name: String| {
        if !is_narrow(&name) {
            return Some(name);
        }
        let other = name.strip_suffix(NARROW)?;
        (is_there(other) && !is_narrow(other)).then(|| other.to_owned())
    };
    fonts.into_iter().filter_map(better).collect()
}

/// For one that is missing the toolkit takes another.
fn is_there(name: &str, cx: &App) -> bool {
    let text = cx.text_system();
    let found = text.get_font_for_id(text.resolve_font(&gpui::font(name.to_owned())));
    found.is_some_and(|font| font.family == *name)
}

/// Those the user wants and the usual ones, as far as they are there.
fn fonts(settings: &Settings, cx: &App) -> Vec<String> {
    let wanted = settings.font_families.iter().map(String::as_str).chain(USUAL_FONTS);
    wanted.filter(|name| is_there(name, cx)).map(str::to_owned).collect()
}

fn with_fonts(settings: &Settings, fonts: Vec<String>) -> Font {
    let mut fonts = fonts.into_iter();
    let family = fonts.next().unwrap_or_else(|| "monospace".to_owned());
    Font {
        family: family.into(),
        // Ligatures of fonts for code are as wide as their letters. Those that are not are drawn letter by letter.
        features: FontFeatures(Arc::new(settings.font_features.clone())),
        fallbacks: Some(FontFallbacks::from_fonts(fonts.collect())),
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    }
}

/// Fonts and measures, the same for all terminals.
#[derive(Clone)]
struct Type {
    font: Font,
    size: Pixels,
    cell_height: Option<Adjust>,
}

impl Type {
    fn new(settings: &Settings, cx: &App) -> Self {
        let font = with_fonts(settings, fonts(settings, cx));
        Self { font, size: px(settings.font_size.unwrap_or(FONT_SIZE)), cell_height: settings.cell_height }
    }

    fn cell(&self, window: &Window) -> CellSize {
        let text = window.text_system();
        let font = text.resolve_font(&self.font);
        let width = text.advance(font, self.size, 'M').map_or(self.size * 0.6, |advance| advance.width);
        let height = text.ascent(font, self.size) + text.descent(font, self.size).abs();
        // Cells that end between two pixels would leave lines between filled ones.
        let scale = window.scale_factor();
        let whole = |length: Pixels| ((f32::from(length) * scale).ceil() / scale).max(1.0);
        let height = match self.cell_height {
            None => height,
            Some(Adjust::Pixels(more)) => height + px(more / scale),
            Some(Adjust::Part(more)) => height * (1.0 + more),
        };
        CellSize { width: whole(width), height: whole(height) }
    }

    fn line(&self) -> Pixels {
        px((f32::from(self.size) / 14.0).max(1.0))
    }

    fn run(&self, text: &str, ink: &Ink) -> TextRun {
        let mut font = self.font.clone();
        if ink.is_bold {
            font.weight = FontWeight::BOLD;
        }
        if ink.is_italic {
            font.style = FontStyle::Italic;
        }
        let mut color = hsla(ink.color);
        if ink.is_faint {
            color.a = FAINT;
        }
        // Lines are drawn by us, as long as the cells are.
        TextRun { len: text.len(), font, color, background_color: None, underline: None, strikethrough: None }
    }

    fn shape_at(&self, run: &Run, cell: CellSize, window: &Window) -> Letters {
        let width = px(cell.width * f32::from(run.width));
        let style = self.run(&run.text, &run.ink);
        let is_drawn = run.text.starts_with(boxes::is_drawn);
        let shapes = if is_drawn { self.shapes(run, cell, window.scale_factor()) } else { Vec::new() };
        // Only to know where lines below and above it go.
        let text = if is_drawn { " ".to_owned() } else { run.text.clone() };
        let color = style.color;
        let style = TextRun { len: text.len(), ..style };
        let line = window.text_system().shape_line(text.into(), self.size, &[style], Some(width));
        let lines = Lines {
            below: run.ink.underline.map(|(line, color)| (line, hsla(color))),
            is_struck: run.ink.is_struck,
            is_overlined: run.ink.is_overlined,
            width: self.line(),
        };
        Letters { column: run.column, cells: run.width * run.cells, line, color, lines, shapes }
    }

    /// Lines and blocks of a run, from its first cell. Equal ones next to each other become one.
    fn shapes(&self, run: &Run, cell: CellSize, scale: f32) -> Vec<Shape> {
        let (width, height) = (cell.width * f32::from(run.width) * scale, cell.height * scale);
        let line = (f32::from(self.line()) * scale).round().max(1.0);
        let mut all = Vec::new();
        let mut letters = run.text.chars().zip(0_u16..).peekable();
        while let Some((letter, first)) = letters.next() {
            let mut count = 1_u16;
            while boxes::can_stretch(letter) && letters.next_if(|(next, _)| *next == letter).is_some() {
                count += 1;
            }
            let shapes = boxes::shapes(letter, width * f32::from(count), height, line);
            all.extend(shapes.into_iter().map(|shape| shape.moved(width * f32::from(first), scale)));
        }
        all
    }

    /// Fonts have their own idea of how wide a letter is. Some made for terminals say one cell for all of them, also for
    /// Korean ones that need two, and the toolkit then takes every second letter for an accent of the one before. The
    /// terminal decides where letters are, so those that are not there are drawn one by one.
    fn shape(&self, run: &Run, cell: CellSize, window: &Window, to: &mut Vec<Letters>) {
        let all = self.shape_at(run, cell, window);
        if run.cells <= 1
            || run.text.starts_with(boxes::is_drawn)
            || is_in_cells(&all.line, &run.text, cell.width * f32::from(run.width))
        {
            return to.push(all);
        }
        let columns = (run.column..).step_by(usize::from(run.width));
        to.extend(run.text.chars().zip(columns).filter(|(letter, _)| *letter != ' ' || run.ink.has_line()).map(
            |(letter, column)| {
                let alone = Run { column, cells: 1, text: letter.to_string(), ..run.clone() };
                self.shape_at(&alone, cell, window)
            },
        ));
    }
}

/// Letters in cells next to each other.
struct Letters {
    column: u16,
    /// How many cells they take.
    cells: u16,
    line: ShapedLine,
    color: Hsla,
    lines: Lines,
    /// Drawn by us in place of the text.
    shapes: Vec<Shape>,
}

/// Below, through, and above letters.
struct Lines {
    below: Option<(Underline, Hsla)>,
    is_struck: bool,
    is_overlined: bool,
    width: Pixels,
}

impl Lines {
    /// `below` is where the text sits, from the top of the cells.
    fn paint(&self, place: Bounds<Pixels>, line: &ShapedLine, color: Hsla, window: &mut Window) {
        let (width, height) = (place.size.width, place.size.height);
        let baseline = (height - line.ascent - line.descent) * 0.5 + line.ascent;
        // As far below as the toolkit has its own, but never outside the cell.
        let under = (baseline + line.descent * 0.618).min(height - self.width);
        let at = |x: Pixels, y: Pixels, long: Pixels| Bounds::new(place.origin + point(x, y), size(long, self.width));
        if let Some((kind, color)) = self.below {
            let mut dashes = |long: Pixels, step: Pixels| {
                let mut x = px(0.0);
                while x < width {
                    window.paint_quad(fill(at(x, under, long.min(width - x)), color));
                    x += step;
                }
            };
            match kind {
                Underline::Curly => {
                    let style = UnderlineStyle { thickness: self.width, color: Some(color), wavy: true };
                    window.paint_underline(place.origin + point(px(0.0), under), width, &style);
                }
                Underline::Dotted => dashes(self.width, self.width * 2.0),
                Underline::Dashed => dashes(self.width * 4.0, self.width * 6.0),
                Underline::Double => {
                    let upper = (under - self.width).max(px(0.0));
                    let lower = (under + self.width).min(height - self.width);
                    window.paint_quad(fill(at(px(0.0), upper, width), color));
                    window.paint_quad(fill(at(px(0.0), lower, width), color));
                }
                _ => window.paint_quad(fill(at(px(0.0), under, width), color)),
            }
        }
        if self.is_struck {
            window.paint_quad(fill(at(px(0.0), (line.ascent * 0.5 + baseline) * 0.5, width), color));
        }
        if self.is_overlined {
            window.paint_quad(fill(at(px(0.0), px(0.0), width), color));
        }
    }
}

fn paint_shape(shape: &Shape, from: Point<Pixels>, color: Hsla, window: &mut Window) {
    let at = |(x, y): boxes::Place| from + point(px(x), px(y));
    match shape {
        Shape::Fill { x, y, strength } => {
            let place = Bounds::from_corners(at((x.start, y.start)), at((x.end, y.end)));
            window.paint_quad(fill(place, color.opacity(*strength)));
        }
        Shape::Path { start, steps, line } => {
            let mut path = line.map_or_else(PathBuilder::fill, |width| PathBuilder::stroke(px(width)));
            path.move_to(at(*start));
            for step in steps {
                match step {
                    Step::Line(to) => path.line_to(at(*to)),
                    Step::Curve(one, two, to) => path.cubic_bezier_to(at(*to), at(*one), at(*two)),
                }
            }
            if line.is_none() {
                path.close();
            }
            // One that cannot be drawn leaves its cell empty.
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        }
    }
}

impl Letters {
    fn paint(&self, place: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        if self.shapes.is_empty() {
            // A glyph that cannot be drawn leaves its cell empty.
            let _ = self.line.paint(place.origin, place.size.height, TextAlign::Left, None, window, cx);
        }
        for shape in &self.shapes {
            paint_shape(shape, place.origin, self.color, window);
        }
        self.lines.paint(place, &self.line, self.color, window);
    }
}

/// Is every letter where its cell begins?
fn is_in_cells(line: &ShapedLine, text: &str, width: f32) -> bool {
    let mut letters = text.char_indices().enumerate();
    line.runs.iter().flat_map(|run| &run.glyphs).all(|glyph| {
        let letter = letters.find(|(_, (index, _))| *index == glyph.index);
        // The toolkit leaves letters alone that are only one pixel away.
        #[expect(clippy::cast_precision_loss, reason = "a row has few letters")]
        letter.is_some_and(|(at, _)| (f32::from(glyph.position.x) - at as f32 * width).abs() <= 1.5)
    })
}

/// What the input method is still composing, with the cells it takes.
fn composed(text: &str, column: u16, ink: &Ink) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for letter in text.chars() {
        let width = letter.width().and_then(|width| u16::try_from(width).ok()).unwrap_or(0);
        match runs.last_mut() {
            Some(last) if width == 0 => last.text.push(letter),
            last => {
                let column = last.map_or(column, |last| last.column + last.width);
                runs.push(Run { column, width: width.max(1), cells: 1, text: letter.into(), ink: *ink });
            }
        }
    }
    runs
}

/// What an input method is about to write, and what it may look back at. It counts from the first letter it has ever
/// written here, so positions that it remembers stay right.
#[derive(Debug, Default)]
pub(crate) struct Writing {
    /// Letters before `recent`, which nobody remembers any more.
    forgotten: usize,
    /// What was typed last, since the last key that did something else. The program has it.
    recent: String,
    /// Text that may still change. The program does not have it yet.
    composing: String,
    /// The part of it that the input method has marked. Without one, it is a syllable that it can only replace.
    marked: Option<Range<usize>>,
}

impl Writing {
    /// Where `composing` begins.
    fn sent(&self) -> usize {
        self.forgotten + units(&self.recent)
    }

    fn end(&self) -> usize {
        self.sent() + units(&self.composing)
    }

    fn forget(&mut self) {
        self.forgotten += units(&self.recent);
        self.recent.clear();
    }

    /// The program has got this.
    fn typed(&mut self, text: &str) {
        self.recent.push_str(text);
        if text.contains(char::is_control) {
            return self.forget();
        }
        if self.recent.len() > MOST_RECENT {
            let half = self.recent.len() / 2;
            let half = (half..self.recent.len()).find(|at| self.recent.is_char_boundary(*at)).unwrap_or(half);
            self.forgotten += units(&self.recent[..half]);
            self.recent.drain(..half);
        }
    }
}

type Shaped = (Arc<Row>, Vec<Letters>);

/// A cursor that comes and goes.
#[derive(Default)]
struct Blink {
    is_hidden: bool,
    /// Runs only while there is one that blinks.
    clock: Option<Task<()>>,
}

pub struct TerminalView {
    emulator: Emulator,
    wire: Box<dyn Wire>,
    focus: FocusHandle,
    look: Type,
    cursor_text: Option<Color>,
    padding: Point<Pixels>,
    /// Size last asked for. The daemon tells when the terminal has it.
    wanted: Option<GridSize>,
    keeps_size: bool,
    cell: CellSize,
    rows: Vec<Shaped>,
    /// Pixels of the screen in one of ours, when they were shaped.
    scale: f32,
    blink: Blink,
    writing: Writing,
    _blur: Option<Subscription>,
    began: Instant,
    is_selecting: bool,
    /// Button that a program which follows the mouse believes to be held.
    held: Option<mouse::Button>,
    /// Part of a line that the wheel has turned.
    turned: f32,
    /// Upper left corner of the first cell, as it was last drawn.
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    find: Option<FindBar>,
    marks: Vec<Mark>,
    /// The link below the pointer, while the key is held that opens it.
    link: Option<Link>,
    /// What the last picture named as the target of the link below the pointer.
    named: Option<Target>,
    pointer: Option<Point<Pixels>>,
    /// Where in the bar beside the output it was taken, from the top of what moves.
    bar: Option<Pixels>,
    is_near_bar: bool,
    /// Lines go by while the pointer is held beyond the edge.
    passing: Option<Task<()>>,
    copy_on_select: CopyOnSelect,
    /// Where the input method was told to show what it composes. None while the keyboard belongs to something else.
    told: Option<Bounds<Pixels>>,
    /// The user has typed or pasted something here.
    pub was_typed_into: bool,
    /// Nobody would get what is typed here.
    is_read_only: bool,
}

impl EventEmitter<TerminalSignal> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn padding(settings: &Settings) -> Point<Pixels> {
    point(px(settings.padding_x.unwrap_or(6.0)), px(settings.padding_y.unwrap_or(4.0)))
}

/// As input methods count.
fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Failures of the library mean that it is out of memory or was used wrongly. The terminal stays as it is then.
fn or_nothing<T: Default>(result: Result<T, libghostty_vt::Error>) -> T {
    result.unwrap_or_default()
}

impl TerminalView {
    pub fn new(emulator: Emulator, settings: &Settings, wire: impl Wire, cx: &mut Context<Self>) -> Self {
        Self {
            emulator,
            wire: Box::new(wire),
            focus: cx.focus_handle(),
            look: Type::new(settings, cx),
            cursor_text: settings.cursor_text,
            padding: padding(settings),
            wanted: None,
            keeps_size: false,
            cell: CellSize { width: 8.0, height: 16.0 },
            rows: Vec::new(),
            scale: 0.0,
            blink: Blink::default(),
            writing: Writing::default(),
            _blur: None,
            began: Instant::now(),
            is_selecting: false,
            held: None,
            turned: 0.0,
            origin: Point::default(),
            bounds: Bounds::default(),
            find: None,
            marks: Vec::new(),
            link: None,
            named: None,
            pointer: None,
            bar: None,
            is_near_bar: false,
            passing: None,
            copy_on_select: settings.copy_on_select,
            told: None,
            was_typed_into: false,
            is_read_only: false,
        }
    }

    /// It can be read, searched, and copied, and takes no text.
    #[must_use]
    pub fn read_only(mut self) -> Self {
        self.is_read_only = true;
        self
    }

    pub fn set_look(&mut self, settings: &Settings, cx: &mut Context<Self>) {
        or_nothing(self.emulator.set_look(settings));
        self.look = Type::new(settings, cx);
        self.cursor_text = settings.cursor_text;
        self.padding = padding(settings);
        self.copy_on_select = settings.copy_on_select;
        // Also those whose text has not changed are shaped with the new font.
        self.rows.clear();
        cx.notify();
    }

    /// Some input methods, as most on X11, show in a window of their own what they compose, and do not ask where.
    fn tell_place(&mut self, frame: &Frame, window: &mut Window) {
        let cursor = frame.cursor.as_ref().filter(|_| self.focus.is_focused(window));
        let place = cursor.map(|cursor| self.cell_bounds(cursor.column, cursor.row, cursor.width));
        if place.is_some() && place != self.told {
            window.invalidate_character_coordinates();
        }
        self.told = place;
    }

    pub fn emulator(&mut self) -> &mut Emulator {
        &mut self.emulator
    }

    pub fn feed(&mut self, output: &[u8], cx: &mut Context<Self>) {
        let Deeds { rang, copied } = self.emulator.feed(output);
        if rang {
            cx.emit(TerminalSignal::Rang);
        }
        match copied {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            Some(Copied { text, is_primary: true }) => cx.write_to_primary(ClipboardItem::new_string(text)),
            Some(Copied { text, .. }) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            None => {}
        }
        if let Some(pointer) = self.pointer.filter(|_| self.link.is_some()) {
            self.look_for_link(pointer, Modifiers::secondary_key(cx), cx);
        }
        cx.notify();
    }

    /// While its place changes all the time, its program is not told, or it would draw itself anew each time.
    pub fn keep_size(&mut self, keeps_size: bool, cx: &mut Context<Self>) {
        if self.keeps_size != keeps_size {
            self.keeps_size = keeps_size;
            cx.notify();
        }
    }

    /// The daemon has changed the size of the terminal.
    pub fn resized(&mut self, size: GridSize, cx: &mut Context<Self>) {
        or_nothing(self.emulator.resize(size));
        cx.notify();
    }

    fn send(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.wire.send(bytes);
        }
    }

    /// Sends what the user has typed or pasted.
    fn type_in(&mut self, bytes: Vec<u8>) {
        if self.is_read_only {
            return;
        }
        self.blink = Blink::default();
        self.was_typed_into |= !bytes.is_empty();
        self.send(bytes);
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.is_read_only {
            return self.leaf(event, cx);
        }
        let is_alt = self.emulator.is_alt(keys::mods(event.keystroke.modifiers));
        // The input method may be in the middle of a word, and then needs also Enter and the arrows.
        let is_korean = event.keystroke.key_char.as_deref().is_some_and(|text| text.chars().any(hangul::is_letter));
        let is_text = keys::is_text(&event.keystroke, is_alt);
        if self.writing.marked.is_none()
            && let Some(shortcut) = keys::shortcut(&event.keystroke, cfg!(target_os = "macos"))
        {
            cx.stop_propagation();
            return self.take_shortcut(shortcut, cx);
        }
        if self.writing.marked.is_some() || is_text && (is_korean || !self.emulator.wants_all_keys()) {
            return;
        }
        // Shortcuts of the window have been looked at already. Others with Command do nothing in a terminal.
        if event.keystroke.modifiers.platform && !self.emulator.wants_all_keys() {
            return;
        }
        cx.stop_propagation();
        cx.notify();
        let is_plain = event.keystroke.modifiers == Modifiers::default();
        let last = self.writing.composing.chars().last();
        if let Some(last) = last.filter(|_| is_plain && event.keystroke.key == "backspace") {
            self.writing.composing.pop();
            self.writing.composing.extend(hangul::take_back(last));
            return;
        }
        self.finish(cx);
        self.writing.forget();
        let bytes = or_nothing(self.emulator.press(&keys::press(event, is_alt)));
        self.type_in(bytes);
    }

    /// Keys that nobody else wants go through the text.
    fn leaf(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let is_plain = event.keystroke.modifiers == Modifiers::default();
        let line = match event.keystroke.key.as_str() {
            "up" if is_plain => -1,
            "down" if is_plain => 1,
            _ => 0,
        };
        if line != 0 {
            cx.stop_propagation();
            or_nothing(self.emulator.scroll_lines(line));
            return cx.notify();
        }
        let plain = match event.keystroke.key.as_str() {
            "pageup" => Some(Scroll::Pages(-1)),
            "pagedown" => Some(Scroll::Pages(1)),
            "home" => Some(Scroll::Top),
            "end" => Some(Scroll::Bottom),
            _ => None,
        };
        let plain = plain.filter(|_| is_plain);
        let known = plain.or(match keys::shortcut(&event.keystroke, cfg!(target_os = "macos")) {
            Some(keys::Shortcut::Scroll(to)) => Some(to),
            _ => None,
        });
        if let Some(to) = known {
            cx.stop_propagation();
            or_nothing(self.emulator.scroll(to));
            cx.notify();
        }
    }

    fn take_shortcut(&mut self, shortcut: keys::Shortcut, cx: &mut Context<Self>) {
        match shortcut {
            keys::Shortcut::Send(bytes) => {
                self.finish(cx);
                self.writing.forget();
                or_nothing(self.emulator.scroll(Scroll::Bottom));
                self.type_in(bytes.to_vec());
            }
            keys::Shortcut::Scroll(to) => or_nothing(self.emulator.scroll(to)),
        }
        cx.notify();
    }

    /// Opens the bar that looks for text, or goes back to it.
    fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        self.finish(cx);
        let selected = or_nothing(self.emulator.selected_text()).filter(|text| !text.contains('\n'));
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).hinted(later!("Find"), window, cx));
            let events = cx.subscribe_in(&input, window, |view, input, event, _, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value();
                    or_nothing(view.emulator.seek(&text));
                    cx.notify();
                }
                InputEvent::PressEnter { shift, .. } => view.step(!shift, cx),
                InputEvent::Focus | InputEvent::Blur => {}
            });
            self.find = Some(FindBar { input, _events: events });
        }
        let Some(input) = self.find.as_ref().map(|find| find.input.clone()) else { return };
        input.update(cx, |input, cx| {
            if let Some(text) = selected {
                input.set_value(text, window, cx);
            }
            input.focus(window, cx);
        });
        let text = input.read(cx).value();
        or_nothing(self.emulator.seek(&text));
        cx.notify();
    }

    fn step(&mut self, is_older: bool, cx: &mut Context<Self>) {
        or_nothing(self.emulator.step(is_older));
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.marks.clear();
        self.emulator.stop_seeking();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Files that were dropped here are typed as a shell reads them.
    pub fn drop_files(&mut self, files: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_read_only {
            return;
        }
        let names: Vec<_> = files.paths().iter().map(|path| path.to_string_lossy()).collect();
        let text = names.iter().map(|name| escaped(name)).collect::<Vec<_>>().join(" ");
        window.focus(&self.focus, cx);
        // Not every shell reads such a name as we write it.
        if names.iter().any(|name| name.contains(char::is_control)) {
            return cx.emit(TerminalSignal::UnsafePaste(text));
        }
        self.paste(&text, false, cx);
    }

    /// Sends what was still being composed.
    fn finish(&mut self, cx: &mut Context<Self>) {
        self.writing.marked = None;
        let text = std::mem::take(&mut self.writing.composing);
        let bytes = or_nothing(self.emulator.text(&text));
        self.type_in(bytes);
        self.writing.typed(&text);
        cx.notify();
    }

    /// Whoever writes into this view goes on in another one of the same terminal.
    pub(crate) fn hand_over(&mut self) -> Writing {
        std::mem::take(&mut self.writing)
    }

    pub(crate) fn take_over(&mut self, writing: Writing) {
        self.writing = writing;
    }

    /// Changes a part of what was typed last. Without a range, what is marked, or nothing. The program is told to erase what
    /// it has already. Returns where the text is in what is composed now.
    fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let (sent, forgotten) = (units(&self.writing.recent), self.writing.forgotten);
        let all: Vec<u16> = self.writing.recent.encode_utf16().chain(self.writing.composing.encode_utf16()).collect();
        let marked = self.writing.marked.clone().map(|marked| sent + marked.start..sent + marked.end);
        let range = range.map(|range| range.start.saturating_sub(forgotten)..range.end.saturating_sub(forgotten));
        let range = range.or(marked).unwrap_or(all.len()..all.len());
        let start = range.start.min(all.len());
        let end = range.end.clamp(start, all.len());
        let from = start.min(sent);
        let text_of = |units: &[u16]| String::from_utf16_lossy(units);
        for _ in text_of(&all[from..sent]).chars() {
            let key = Press { key: Key::Backspace, mods: Mods::empty(), text: None, unshifted: None, is_repeat: false };
            let bytes = or_nothing(self.emulator.press(&key));
            self.type_in(bytes);
        }
        self.writing.recent = text_of(&all[..from]);
        self.writing.composing = text_of(&all[from..start]) + text + &text_of(&all[end..]);
        start - from..start - from + units(text)
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        match or_nothing(self.emulator.selected_text()) {
            Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            None => cx.propagate(),
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        or_nothing(self.emulator.select_all());
        cx.notify();
    }

    fn paste_clipboard(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste(&text, false, cx);
        }
    }

    /// Types text somebody copied. Unless they have confirmed it, not when it could run commands.
    pub fn paste(&mut self, text: &str, is_confirmed: bool, cx: &mut Context<Self>) {
        if self.is_read_only {
            return;
        }
        self.finish(cx);
        self.writing.forget();
        match self.emulator.paste(text, is_confirmed) {
            Ok(Ok(bytes)) => self.type_in(bytes),
            Ok(Err(UnsafePaste)) => cx.emit(TerminalSignal::UnsafePaste(text.to_owned())),
            Err(_) => {}
        }
        cx.notify();
    }

    fn spot(&self, position: Point<Pixels>) -> Spot {
        let inside = position - self.origin;
        Spot { x: inside.x.into(), y: inside.y.into() }
    }

    fn pressed(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.finish(cx);
        self.writing.forget();
        if event.button == MouseButton::Left && self.take_bar(event.position) {
            return cx.notify();
        }
        self.look_for_link(event.position, event.modifiers, cx);
        if let Some(link) = self.link.take_if(|_| event.button == MouseButton::Left) {
            // The program may have put another link there since, or nothing was shown yet. Then it is shown first.
            if self.named.as_ref() == Some(&link.target) {
                cx.emit(TerminalSignal::Open(link.target));
            } else {
                self.link = Some(link);
            }
            return cx.notify();
        }
        let spot = self.spot(event.position);
        // Shift selects also while the program follows the mouse.
        if self.emulator.follows_mouse() && !event.modifiers.shift {
            let button = button(event.button);
            self.held = button;
            let bytes = self.emulator.mouse(mouse::Action::Press, button, keys::mods(event.modifiers), spot);
            self.send(or_nothing(bytes));
        } else if event.button == MouseButton::Left {
            self.is_selecting = true;
            or_nothing(self.emulator.select_from(spot, self.began.elapsed()));
        } else if event.button == MouseButton::Middle {
            self.paste_primary(cx);
        }
        cx.notify();
    }

    /// As people know it from other terminals on Linux.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn paste_primary(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
            self.paste(&text, false, cx);
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    #[expect(clippy::unused_self, clippy::needless_pass_by_ref_mut, reason = "the same on every system")]
    fn paste_primary(&mut self, _: &mut Context<Self>) {}

    fn copy_selected(&mut self, cx: &mut Context<Self>) {
        if self.copy_on_select == CopyOnSelect::Never {
            return;
        }
        let Some(text) = or_nothing(self.emulator.selected_text()) else { return };
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        cx.write_to_primary(ClipboardItem::new_string(text.clone()));
        if self.copy_on_select == CopyOnSelect::Clipboard {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Links are for whoever holds the key, so that others can select their text.
    fn look_for_link(&mut self, position: Point<Pixels>, held: Modifiers, cx: &App) {
        let is_wanted = held == Modifiers::secondary_key(cx) && self.bounds.contains(&position);
        let spot = is_wanted.then(|| self.spot(position));
        self.link = spot.and_then(|spot| or_nothing(self.emulator.link_at(spot)));
    }

    fn holds(&mut self, held: Modifiers, cx: &mut Context<Self>) {
        let before = self.link.take();
        if let Some(pointer) = self.pointer {
            self.look_for_link(pointer, held, cx);
        }
        if self.link != before {
            cx.notify();
        }
    }

    /// The bar beside the output, and the part of it that shows where one is. Without older output there is none.
    fn bar(&self) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        let position = self.emulator.position().ok().filter(|position| position.total > position.shown)?;
        let whole = self.bounds;
        let track = Bounds::new(point(whole.right() - px(BAR), whole.top()), size(px(BAR), whole.size.height));
        #[expect(clippy::cast_precision_loss, reason = "a bar has few pixels")]
        let part = |rows: u64| rows as f32 / position.total as f32;
        let height = (track.size.height * part(position.shown)).max(px(LEAST_THUMB)).min(track.size.height);
        #[expect(clippy::cast_precision_loss, reason = "a bar has few pixels")]
        let way = position.offset as f32 / (position.total - position.shown) as f32;
        let top = track.top() + (track.size.height - height) * way;
        Some((track, Bounds::new(point(track.left(), top), size(track.size.width, height))))
    }

    /// A press on the bar takes it, and goes there when it was beside what moves.
    fn take_bar(&mut self, position: Point<Pixels>) -> bool {
        let Some((_, thumb)) = self.bar().filter(|(track, _)| track.contains(&position)) else { return false };
        let is_on = thumb.contains(&position);
        self.bar = Some(if is_on { position.y - thumb.top() } else { thumb.size.height * 0.5 });
        self.pull_bar(position);
        true
    }

    fn pull_bar(&mut self, position: Point<Pixels>) {
        let (Some(held), Some((track, thumb))) = (self.bar, self.bar()) else { return };
        let Ok(place) = self.emulator.position() else { return };
        let way = (track.size.height - thumb.size.height).max(px(1.0));
        let part = ((position.y - held - track.top()) / way).clamp(0.0, 1.0);
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a place between the first row and the last"
        )]
        let row = (part * (place.total - place.shown) as f32).round() as usize;
        or_nothing(self.emulator.scroll_to(row));
    }

    /// Rows that the pointer is above the first one, or below the last one.
    fn beyond(&self, position: Point<Pixels>) -> i32 {
        let height = px(self.cell.height);
        let (above, below) = (self.bounds.top() - position.y, position.y - self.bounds.bottom());
        #[expect(clippy::cast_possible_truncation, reason = "the screen has few rows")]
        let rows = |past: Pixels| (past / height).ceil() as i32;
        if above > px(0.0) { -rows(above) } else { rows(below.max(px(0.0))) }
    }

    /// Goes on selecting while the pointer is held outside, also when it does not move.
    fn pass_by(&mut self, is_alt: bool, cx: &mut Context<Self>) {
        if self.passing.is_some() {
            return;
        }
        self.passing = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(STEP).await;
                let goes_on = view.update(cx, |view, cx| {
                    let rows = view.pointer.map_or(0, |pointer| view.beyond(pointer));
                    if rows == 0 || !view.is_selecting {
                        view.passing = None;
                        return false;
                    }
                    or_nothing(view.emulator.scroll_lines(rows));
                    view.select_to_pointer(is_alt);
                    cx.notify();
                    true
                });
                if !matches!(goes_on, Ok(true)) {
                    return;
                }
            }
        }));
    }

    fn select_to_pointer(&mut self, is_alt: bool) {
        if let Some(pointer) = self.pointer {
            let spot = self.spot(pointer);
            or_nothing(self.emulator.select_to(spot, is_alt));
        }
    }

    fn moved(&mut self, event: &MouseMoveEvent, is_over: bool, cx: &mut Context<Self>) {
        let spot = self.spot(event.position);
        self.pointer = (is_over || self.is_selecting).then_some(event.position);
        if self.bar.is_some() {
            self.pull_bar(event.position);
            return cx.notify();
        }
        let is_near_bar = is_over && self.bar().is_some_and(|(track, _)| track.contains(&event.position));
        if std::mem::replace(&mut self.is_near_bar, is_near_bar) != is_near_bar {
            cx.notify();
        }
        if !self.is_selecting && self.held.is_none() {
            self.holds(event.modifiers, cx);
        }
        if self.is_selecting && self.beyond(event.position) != 0 {
            self.pass_by(event.modifiers.alt, cx);
        }
        if self.is_selecting {
            or_nothing(self.emulator.select_to(spot, event.modifiers.alt));
            cx.notify();
        } else if (is_over || self.held.is_some()) && self.emulator.follows_mouse() {
            let bytes = self.emulator.mouse(mouse::Action::Motion, self.held, keys::mods(event.modifiers), spot);
            self.send(or_nothing(bytes));
        }
    }

    fn released(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.bar.is_some() && event.button == MouseButton::Left {
            self.bar = None;
            cx.notify();
        } else if self.is_selecting && event.button == MouseButton::Left {
            self.is_selecting = false;
            self.passing = None;
            or_nothing(self.emulator.end_selecting());
            self.copy_selected(cx);
            cx.notify();
        } else if self.held.is_some() && self.held == button(event.button) {
            let spot = self.spot(event.position);
            let bytes = self.emulator.mouse(mouse::Action::Release, self.held, keys::mods(event.modifiers), spot);
            self.held = None;
            self.send(or_nothing(bytes));
        }
    }

    fn turned(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        self.turned -= match event.delta {
            ScrollDelta::Pixels(moved) => f32::from(moved.y) / self.cell.height,
            ScrollDelta::Lines(moved) => moved.y,
        };
        // Whole lines are used up, the rest waits for more.
        #[expect(clippy::cast_possible_truncation)]
        let lines = self.turned.trunc() as i32;
        self.turned = self.turned.fract();
        if lines != 0 {
            let spot = self.spot(event.position);
            let bytes = self.emulator.wheel(lines, keys::mods(event.modifiers), spot);
            self.send(or_nothing(bytes));
            cx.notify();
        }
    }

    /// Asks for the size that fits, and reads and shapes what changed.
    fn prepare(&mut self, bounds: Bounds<Pixels>, window: &mut Window) -> Option<Frame> {
        let cell = self.look.cell(window);
        if cell != self.cell || self.scale.to_bits() != window.scale_factor().to_bits() {
            (self.cell, self.scale) = (cell, window.scale_factor());
            self.rows.clear();
        }
        or_nothing(self.emulator.set_cell(cell));
        self.origin = bounds.origin + self.padding;
        self.bounds = bounds;
        // Truncation leaves out the last cell when only a part of it fits.
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let count = |space: Pixels, size: f32| (f32::from(space) / size) as u16;
        let columns = count(bounds.size.width - self.padding.x * 2.0, cell.width);
        let rows = count(bounds.size.height - self.padding.y * 2.0, cell.height);
        let fits = GridSize { cols: columns, rows };
        // One without a size needs its first one.
        let may_ask = !self.keeps_size || self.wanted.is_none();
        if may_ask && columns > 0 && rows > 0 && self.wanted.replace(fits) != Some(fits) {
            self.wire.resize(fits);
        }
        if self.find.is_some() {
            if !or_nothing(self.emulator.look(LOOK)) {
                window.request_animation_frame();
            }
            self.marks = or_nothing(self.emulator.marks());
        }
        let frame = self.emulator.frame().ok()?.clone();
        self.rows.truncate(frame.rows.len());
        for (index, row) in frame.rows.iter().enumerate() {
            if self.rows.get(index).is_some_and(|(known, _)| Arc::ptr_eq(known, row)) {
                continue;
            }
            let mut letters = Vec::with_capacity(row.runs.len());
            row.runs.iter().for_each(|run| self.look.shape(run, cell, window, &mut letters));
            let shaped = (row.clone(), letters);
            match self.rows.get_mut(index) {
                Some(slot) => *slot = shaped,
                None => self.rows.push(shaped),
            }
        }
        Some(frame)
    }

    fn cell_bounds(&self, column: u16, row: u16, width: u16) -> Bounds<Pixels> {
        let at = point(px(self.cell.width * f32::from(column)), px(self.cell.height * f32::from(row)));
        Bounds::new(self.origin + at, size(px(self.cell.width * f32::from(width)), px(self.cell.height)))
    }

    fn draw(&self, frame: &Frame, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        window.paint_quad(fill(bounds, hsla(frame.background)));
        for (index, (row, _)) in self.rows.iter().enumerate() {
            let index = u16::try_from(index).unwrap_or(u16::MAX);
            for (columns, color) in &row.fills {
                let place = self.cell_bounds(columns.start, index, columns.end - columns.start);
                window.paint_quad(fill(place, hsla(*color)));
            }
        }
        for mark in &self.marks {
            let (row, columns) = &mark.cells;
            let place = self.cell_bounds(columns.start, *row, columns.end.saturating_sub(columns.start));
            window.paint_quad(fill(place, if mark.is_chosen { rgba(0xff8a1f99) } else { rgba(0xffd24d59) }));
        }
        for (index, (_, runs)) in self.rows.iter().enumerate() {
            let index = u16::try_from(index).unwrap_or(u16::MAX);
            for letters in runs {
                letters.paint(self.cell_bounds(letters.column, index, letters.cells), window, cx);
            }
        }
        if let Some(cursor) = &frame.cursor {
            self.draw_cursor(cursor, frame, window, cx);
        }
        for (row, columns) in self.link.iter().flat_map(|link| &link.places) {
            let place = self.cell_bounds(columns.start, *row, columns.end - columns.start);
            let line = self.look.line();
            let below = place.origin + point(px(0.0), place.size.height - line);
            window.paint_quad(fill(Bounds::new(below, size(place.size.width, line)), hsla(frame.foreground)));
        }
        let is_back = self.emulator.position().is_ok_and(|at| at.offset + at.shown < at.total);
        if let Some((_, thumb)) = self.bar().filter(|_| is_back || self.is_near_bar || self.bar.is_some()) {
            let strength = if self.is_near_bar || self.bar.is_some() { 0.55 } else { 0.3 };
            let inside = Bounds::new(thumb.origin + point(px(2.0), px(1.0)), thumb.size - size(px(3.0), px(2.0)));
            window.paint_quad(fill(inside, hsla(frame.foreground).opacity(strength)));
        }
    }

    /// It stays while somebody types, and only blinks where the keyboard is.
    fn blink(&mut self, is_wanted: bool, cx: &mut Context<Self>) {
        if !is_wanted {
            self.blink = Blink::default();
        } else if self.blink.clock.is_none() {
            self.blink.clock = Some(cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor().timer(BLINK).await;
                    let changed = view.update(cx, |view, cx| {
                        view.blink.is_hidden = !view.blink.is_hidden;
                        cx.notify();
                    });
                    if changed.is_err() {
                        return;
                    }
                }
            }));
        }
    }

    fn draw_cursor(&self, cursor: &Cursor, frame: &Frame, window: &mut Window, cx: &mut App) {
        let place = self.cell_bounds(cursor.column, cursor.row, cursor.width);
        let color = hsla(cursor.color);
        if !self.writing.composing.is_empty() {
            let ink = Ink {
                color: frame.foreground,
                is_bold: false,
                is_italic: false,
                is_faint: false,
                underline: Some((Underline::Single, frame.foreground)),
                is_struck: false,
                is_overlined: false,
            };
            for run in composed(&self.writing.composing, cursor.column, &ink) {
                let below = self.cell_bounds(run.column, cursor.row, run.width);
                window.paint_quad(fill(below, hsla(frame.background)));
                self.look.shape_at(&run, self.cell, window).paint(below, window, cx);
            }
            return;
        }
        let line = px(f32::from(self.look.size / 7.0).max(1.0).round());
        match cursor.shape {
            // Without the keyboard it is only an outline, whatever its shape.
            _ if !self.focus.is_focused(window) || !window.is_window_active() => {
                window.paint_quad(outline(place, color, gpui::BorderStyle::Solid));
            }
            _ if cursor.blinks && self.blink.is_hidden => {}
            CursorShape::Hollow => window.paint_quad(outline(place, color, gpui::BorderStyle::Solid)),
            CursorShape::Bar => {
                window.paint_quad(fill(Bounds::new(place.origin, size(line, place.size.height)), color));
            }
            CursorShape::Underline => {
                let below = place.origin + point(px(0.0), place.size.height - line);
                window.paint_quad(fill(Bounds::new(below, size(place.size.width, line)), color));
            }
            CursorShape::Block => {
                window.paint_quad(fill(place, color));
                let row = frame.rows.get(usize::from(cursor.row));
                if let Some(mut run) = row.and_then(|row| character_at(row, cursor.column)) {
                    run.ink.color = self.cursor_text.unwrap_or(frame.background);
                    self.look.shape_at(&run, self.cell, window).paint(place, window, cx);
                }
            }
        }
    }
}

struct FindBar {
    input: Entity<InputState>,
    _events: Subscription,
}

/// A name as one word of a shell.
fn escaped(name: &str) -> String {
    if name.contains(char::is_control) {
        // A backslash before a line break would take it away, and without one the rest of the name is a command.
        let sign = |letter: char| match letter {
            '\'' | '\\' => format!("\\{letter}"),
            letter if letter.is_control() => {
                letter.encode_utf8(&mut [0; 4]).bytes().map(|byte| format!("\\{byte:03o}")).collect()
            }
            letter => letter.to_string(),
        };
        return format!("$'{}'", name.chars().map(sign).collect::<String>());
    }
    let is_plain = |letter: char| {
        letter.is_alphanumeric() || matches!(letter, '/' | '.' | '-' | '_' | '+' | ':' | '@' | '%' | ',')
    };
    let mut text = String::with_capacity(name.len());
    for letter in name.chars() {
        if !is_plain(letter) {
            text.push('\\');
        }
        text.push(letter);
    }
    text
}

/// The character in a column, looking as it does there.
fn character_at(row: &Row, column: u16) -> Option<Run> {
    let run = row.runs.iter().rev().find(|run| run.column <= column)?;
    let index = (column - run.column) / run.width;
    let text = match run.cells {
        1 if index == 0 => run.text.clone(),
        _ => run.text.chars().nth(index.into())?.to_string(),
    };
    Some(Run { column, text, cells: 1, ..run.clone() })
}

fn button(button: MouseButton) -> Option<mouse::Button> {
    match button {
        MouseButton::Left => Some(mouse::Button::Left),
        MouseButton::Right => Some(mouse::Button::Right),
        MouseButton::Middle => Some(mouse::Button::Middle),
        MouseButton::Navigate(_) => None,
    }
}

/// Text that is typed goes to the program and stays with it. The input method still has to see what it has written last:
/// that of macOS corrects a Korean syllable by replacing it, with or without marking it before.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (writing, first) = (&self.writing, self.writing.forgotten);
        let units: Vec<u16> = writing.recent.encode_utf16().chain(writing.composing.encode_utf16()).collect();
        let own = |at: usize| at.saturating_sub(first).min(units.len());
        let range = own(range.start)..own(range.end);
        // An empty answer would say that there is text, and that it is empty.
        let text = String::from_utf16_lossy(units.get(range.clone()).filter(|units| !units.is_empty())?);
        *adjusted = Some(first + range.start..first + range.end);
        Some(text)
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        // While it marks something, the cursor stands behind that.
        let end = self.writing.marked.as_ref().map_or(self.writing.end(), |marked| self.writing.sent() + marked.end);
        Some(UTF16Selection { range: end..end, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let start = self.writing.sent();
        self.writing.marked.as_ref().map(|marked| start + marked.start..start + marked.end)
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.finish(cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut letters = text.chars();
        let letter = letters.next().filter(|letter| letters.next().is_none() && hangul::is_letter(*letter));
        let is_marked = self.writing.marked.is_some();
        let last = self.writing.composing.chars().last().filter(|_| !is_marked && range.is_none());
        if let Some((done, new)) = last.zip(letter).and_then(|(last, letter)| hangul::add(last, letter)) {
            self.writing.composing.pop();
            self.writing.composing.extend(done.into_iter().chain([new]));
        } else {
            self.replace(range, text);
        }
        if is_marked {
            return self.finish(cx);
        }
        // The input method may still replace this one.
        let composing = &mut self.writing.composing;
        let last = composing.chars().last().filter(|last| hangul::is_korean(*last));
        composing.truncate(composing.len() - last.map_or(0, char::len_utf8));
        self.finish(cx);
        self.writing.composing.extend(last);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.writing.marked.is_none() && range.is_none() {
            self.finish(cx);
        }
        let marked = self.replace(range, text);
        self.writing.marked = Some(marked).filter(|marked| !marked.is_empty());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cursor = self.emulator.frame().ok()?.cursor?;
        Some(self.cell_bounds(cursor.column, cursor.row, cursor.width))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._blur.is_none() {
            self._blur = Some(cx.on_blur(&self.focus, window, |view, _, cx| view.finish(cx)));
        }
        let palette = Palette::get(cx);
        let terminal = div()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste_clipboard))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::open_find))
            .on_key_down(cx.listener(|view, event, _, cx| view.key(event, cx)))
            .on_modifiers_changed(
                cx.listener(|view, event: &ModifiersChangedEvent, _, cx| view.holds(event.modifiers, cx)),
            )
            .on_drop(cx.listener(Self::drop_files))
            .child(TerminalElement(cx.entity()));
        // A program that follows the mouse gets also this button.
        let has_menu = !self.emulator.follows_mouse();
        let target = self.focus.clone();
        let terminal = if has_menu {
            let (has_selection, is_read_only) = (self.emulator.has_selection(), self.is_read_only);
            let menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let menu = menu.action_context(target.clone());
                let menu = menu.menu_with_disabled(t!("Copy"), Box::new(Copy), !has_selection);
                let menu = if is_read_only { menu } else { menu.menu(t!("Paste"), Box::new(Paste)) };
                menu.menu(t!("Select all"), Box::new(SelectAll))
                    .menu(t!("Find\u{2026}"), Box::new(Find))
                    .separator()
                    .menu(t!("Split right"), Box::new(shell::SplitRight))
                    .menu(t!("Split down"), Box::new(shell::SplitDown))
                    .separator()
                    .menu(t!("Terminal look\u{2026}"), Box::new(shell::ChangeLook))
            };
            terminal.id("terminal").context_menu(menu).into_any_element()
        } else {
            terminal.into_any_element()
        };
        self.named = self.link.as_ref().map(|link| link.target.clone());
        let link = self.link.as_ref().map(|link| {
            let text = div().absolute().left_0().bottom_0().max_w(relative(0.9)).px(px(8.0)).py(px(3.0));
            let text = text.bg(palette.panel).text_color(palette.text).text_size(theme::SMALL);
            text.border_t_1().border_r_1().border_color(palette.line).child(link.target.describe())
        });
        let bar = self.find.as_ref().map(|find| self.find_bar(find, palette, cx));
        div().size_full().relative().child(terminal).children(link).children(bar)
    }
}

impl TerminalView {
    fn find_bar(&self, find: &FindBar, palette: Palette, cx: &Context<Self>) -> impl IntoElement + use<> {
        let found = self.emulator.matches();
        let is_empty = find.input.read(cx).value().is_empty();
        let count = match found.chosen {
            _ if is_empty => String::new(),
            _ if found.count >= MOST_MATCHES => t!("Too many").to_owned(),
            Some(chosen) => t!("{chosen} of {count}", chosen = chosen + 1, count = found.count),
            None if found.count == 0 => t!("None").to_owned(),
            None => found.count.to_string(),
        };
        div()
            .absolute()
            .top(px(6.0))
            .right(px(BAR + 6.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .p(px(4.0))
            .bg(palette.panel)
            .border_1()
            .rounded(theme::ROUND_LARGE)
            .shadow_md()
            .border_color(palette.line)
            .text_size(theme::BODY)
            .key_context(FINDING)
            .occlude()
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    view.close_find(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &FindOlder, _, cx| view.step(true, cx)))
            .on_action(cx.listener(|view, _: &FindNewer, _, cx| view.step(false, cx)))
            .on_action(cx.listener(Self::open_find))
            .child(div().w(px(190.0)).child(Input::new(&find.input).small()))
            .child(div().w(px(76.0)).text_center().text_color(palette.dim).child(count))
            .child(
                tool("older", UP, t!("Older match"), palette)
                    .on_click(cx.listener(|view, _, _, cx| view.step(true, cx))),
            )
            .child(
                tool("newer", DOWN, t!("Newer match"), palette)
                    .on_click(cx.listener(|view, _, _, cx| view.step(false, cx))),
            )
            .child(
                tool("close-find", CLOSE, t!("Close"), palette)
                    .on_click(cx.listener(|view, _, window, cx| view.close_find(window, cx))),
            )
    }
}

struct TerminalElement(Entity<TerminalView>);

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = (Option<Frame>, Hitbox);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style { size: size(relative(1.0).into(), relative(1.0).into()), ..Style::default() };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let frame = self.0.update(cx, |view, cx| {
            let frame = view.prepare(bounds, window);
            let has_keyboard = view.focus.is_focused(window) && window.is_window_active();
            let blinks = frame.as_ref().and_then(|frame| frame.cursor).is_some_and(|cursor| cursor.blinks);
            view.blink(blinks && has_keyboard, cx);
            frame
        });
        (frame, window.insert_hitbox(bounds, HitboxBehavior::Normal))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        (frame, hitbox): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = self.0.clone();
        if !view.read(cx).is_read_only {
            window.handle_input(&view.read(cx).focus.clone(), ElementInputHandler::new(bounds, view.clone()), cx);
        }
        let over = view.read(cx);
        window.set_cursor_style(
            if over.link.is_some() {
                CursorStyle::PointingHand
            } else if over.is_near_bar || over.bar.is_some() {
                CursorStyle::Arrow
            } else {
                CursorStyle::IBeam
            },
            hitbox,
        );
        if let Some(frame) = frame {
            // Drawing needs the application, which holds the view.
            view.update(cx, |view, cx| {
                // It has its old size until the daemon tells the new one, and what is around it has no ground. The field to
                // find something may be wider, and is not cut off.
                window.with_content_mask(Some(ContentMask { bounds }), |window| view.draw(frame, bounds, window, cx));
                view.tell_place(frame, window);
            });
        }
        let (over, target) = (hitbox.clone(), view.clone());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && over.is_hovered(window) {
                target.update(cx, |view, cx| view.pressed(event, window, cx));
            }
        });
        let (over, target) = (hitbox.clone(), view.clone());
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                target.update(cx, |view, cx| view.moved(event, over.is_hovered(window), cx));
            }
        });
        let target = view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                target.update(cx, |view, cx| view.released(event, cx));
            }
        });
        let over = hitbox.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && over.should_handle_scroll(window) {
                view.update(cx, |view, cx| view.turned(event, cx));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    /// Widths as macOS tells them for 14 points: of an i, an M, and a Korean or Chinese letter.
    #[rstest]
    #[case::code_with_narrow_korean(7.0, 7.0, 7.0, true)]
    #[case::code_with_korean_of_two_cells(7.0, 7.0, 14.0, false)]
    #[case::text_in_korean(3.4, 11.14, 12.11, false)]
    #[case::text_in_chinese(3.5, 12.36, 14.0, false)]
    fn given_widths_of_letters_when_choosing_a_font_for_files_then_only_wide_letters_in_one_cell_crowd(
        #[case] thin: f32,
        #[case] usual: f32,
        #[case] wide: f32,
        #[case] expected: bool,
    ) {
        // Given
        let (thin, usual, wide) = (Some(px(thin)), px(usual), px(wide));

        // When
        let is_crowded = crowds(thin, usual, wide);

        // Then
        assert_eq!(is_crowded, expected);
    }

    #[rstest]
    #[case::with_a_better_one(&["Code Mono", "Hangul Mono"], &["Code Mono", "Hangul"])]
    #[case::without_one(&["Korean Mono", "Code Mono"], &["Code Mono"])]
    #[case::whose_other_one_is_as_narrow(&["Slim Mono", "Code Mono"], &["Code Mono"])]
    fn given_fonts_with_narrow_letters_when_choosing_those_for_files_then_none_of_them_is_left(
        #[case] wanted: &[&str],
        #[case] expected: &[&str],
    ) {
        // Given
        let is_there = |name: &str| ["Hangul", "Slim"].contains(&name);
        let is_narrow = |name: &str| ["Hangul Mono", "Korean Mono", "Slim Mono", "Slim"].contains(&name);

        // When
        let fonts = for_files(wanted.iter().map(|name| (*name).to_owned()).collect(), is_there, is_narrow);

        // Then
        assert_eq!(fonts, expected);
    }
}
