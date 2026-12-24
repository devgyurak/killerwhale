//! One terminal in the window.

use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, DispatchPhase, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font, FontFallbacks, FontFeatures, FontStyle, FontWeight,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, InteractiveElement, IntoElement, KeyDownEvent,
    LayoutId, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    Render, Rgba, ScrollDelta, ScrollEvent, ShapedLine, StrikethroughStyle, Style, Styled, Subscription, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, outline, point, px, relative, size,
};
use kw_core::session::GridSize;
use libghostty_vt::key::{Key, Mods};
use libghostty_vt::mouse;
use libghostty_vt::style::Underline;
use unicode_width::UnicodeWidthChar as _;

use crate::emulator::{CellSize, Cursor, Emulator, Frame, Ink, Press, Row, Run, Spot, UnsafePaste};
use crate::ghostty::{Color, CursorShape, Settings};
use crate::{hangul, keys};

actions!(terminal, [Copy, Paste, SelectAll]);

/// Name of the terminal in key bindings.
pub const CONTEXT: &str = "Terminal";
const DEFAULT_FONT_SIZE: f32 = 13.0;
const FAINT: f32 = 0.5;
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
}

pub fn hsla(color: Color) -> Hsla {
    let part = |value: u8| f32::from(value) / 255.0;
    Rgba { r: part(color.0), g: part(color.1), b: part(color.2), a: 1.0 }.into()
}

/// The font of the terminals, for other text in which every letter is as wide as the next.
pub fn font(settings: &Settings, cx: &App) -> Font {
    Type::new(settings, cx).font
}

/// Fonts and measures, the same for all terminals.
#[derive(Clone)]
struct Type {
    font: Font,
    size: Pixels,
}

impl Type {
    fn new(settings: &Settings, cx: &App) -> Self {
        let text = cx.text_system();
        // For one that is missing the toolkit takes another.
        let is_there = |name: &&str| {
            let found = text.get_font_for_id(text.resolve_font(&gpui::font((*name).to_owned())));
            found.is_some_and(|font| font.family == **name)
        };
        let wanted = settings.font_families.iter().map(String::as_str).chain(USUAL_FONTS);
        let mut found = wanted.filter(is_there).map(str::to_owned);
        let family = found.next().unwrap_or_else(|| "monospace".to_owned());
        let font = Font {
            family: family.into(),
            // Each character has its own cell.
            features: FontFeatures::disable_ligatures(),
            fallbacks: Some(FontFallbacks::from_fonts(found.collect())),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        };
        Self { font, size: px(settings.font_size.unwrap_or(DEFAULT_FONT_SIZE)) }
    }

    fn cell(&self, window: &Window) -> CellSize {
        let text = window.text_system();
        let font = text.resolve_font(&self.font);
        let width = text.advance(font, self.size, 'M').map_or(self.size * 0.6, |advance| advance.width);
        let height = text.ascent(font, self.size) + text.descent(font, self.size).abs();
        // Cells that end between two pixels would leave lines between filled ones.
        let scale = window.scale_factor();
        let whole = |length: Pixels| ((f32::from(length) * scale).ceil() / scale).max(1.0);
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
        let thickness = self.line();
        TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: ink.underline.map(|(line, color)| UnderlineStyle {
                thickness: if line == Underline::Double { thickness * 2.0 } else { thickness },
                color: Some(hsla(color)),
                wavy: line == Underline::Curly,
            }),
            // Drawn by us, as long as the cells are.
            strikethrough: None,
        }
    }

    fn shape_at(&self, run: &Run, cell: CellSize, window: &Window) -> Letters {
        let width = px(cell.width * f32::from(run.width));
        let style = self.run(&run.text, &run.ink);
        let strike =
            run.ink.is_struck.then_some(StrikethroughStyle { thickness: self.line(), color: Some(style.color) });
        let line = window.text_system().shape_line(run.text.clone().into(), self.size, &[style], Some(width));
        Letters { column: run.column, cells: run.width * run.cells, line, strike }
    }

    /// Fonts have their own idea of how wide a letter is. Some made for terminals say one cell for all of them, also for
    /// Korean ones that need two, and the toolkit then takes every second letter for an accent of the one before. The
    /// terminal decides where letters are, so those that are not there are drawn one by one.
    fn shape(&self, run: &Run, cell: CellSize, window: &Window, to: &mut Vec<Letters>) {
        let all = self.shape_at(run, cell, window);
        if run.cells <= 1 || is_in_cells(&all.line, &run.text, cell.width * f32::from(run.width)) {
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
    strike: Option<StrikethroughStyle>,
}

impl Letters {
    fn paint(&self, place: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let (line, height, width) = (&self.line, place.size.height, place.size.width);
        // The line below is as long as the cells, whatever the font says. A glyph that cannot be drawn leaves its cell
        // empty.
        let _ = line.paint_with_underline_handler(
            place.origin,
            height,
            TextAlign::Left,
            None,
            window,
            cx,
            |_, origin, _, style, window| window.paint_underline(point(place.origin.x, origin.y), width, style),
        );
        if let Some(strike) = &self.strike {
            let baseline = (height - line.ascent - line.descent) * 0.5 + line.ascent;
            let middle = (line.ascent * 0.5 + baseline) * 0.5;
            window.paint_strikethrough(place.origin + point(px(0.0), middle), width, strike);
        }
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

pub struct TerminalView {
    emulator: Emulator,
    wire: Box<dyn Wire>,
    focus: FocusHandle,
    look: Type,
    cursor_text: Option<Color>,
    padding: Point<Pixels>,
    /// Size last asked for. The daemon tells when the terminal has it.
    wanted: Option<GridSize>,
    cell: CellSize,
    rows: Vec<Shaped>,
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
    /// Where the input method was told to show what it composes. None while the keyboard belongs to something else.
    told: Option<Bounds<Pixels>>,
    /// The user has typed or pasted something here.
    pub was_typed_into: bool,
}

impl EventEmitter<TerminalSignal> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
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
            padding: point(px(settings.padding_x.unwrap_or(6.0)), px(settings.padding_y.unwrap_or(4.0))),
            wanted: None,
            cell: CellSize { width: 8.0, height: 16.0 },
            rows: Vec::new(),
            writing: Writing::default(),
            _blur: None,
            began: Instant::now(),
            is_selecting: false,
            held: None,
            turned: 0.0,
            origin: Point::default(),
            told: None,
            was_typed_into: false,
        }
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
        self.emulator.feed(output);
        cx.notify();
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
        self.was_typed_into |= !bytes.is_empty();
        self.send(bytes);
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let is_alt = self.emulator.is_alt(keys::mods(event.keystroke.modifiers));
        // The input method may be in the middle of a word, and then needs also Enter and the arrows.
        let is_korean = event.keystroke.key_char.as_deref().is_some_and(|text| text.chars().any(hangul::is_letter));
        let is_text = keys::is_text(&event.keystroke, is_alt);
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
        }
        cx.notify();
    }

    fn moved(&mut self, event: &MouseMoveEvent, is_over: bool, cx: &mut Context<Self>) {
        let spot = self.spot(event.position);
        if self.is_selecting {
            or_nothing(self.emulator.select_to(spot, event.modifiers.alt));
            cx.notify();
        } else if (is_over || self.held.is_some()) && self.emulator.follows_mouse() {
            let bytes = self.emulator.mouse(mouse::Action::Motion, self.held, keys::mods(event.modifiers), spot);
            self.send(or_nothing(bytes));
        }
    }

    fn released(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.is_selecting && event.button == MouseButton::Left {
            self.is_selecting = false;
            or_nothing(self.emulator.end_selecting());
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
        if cell != self.cell {
            self.cell = cell;
            self.rows.clear();
        }
        or_nothing(self.emulator.set_cell(cell));
        self.origin = bounds.origin + self.padding;
        // Truncation leaves out the last cell when only a part of it fits.
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let count = |space: Pixels, size: f32| (f32::from(space) / size) as u16;
        let columns = count(bounds.size.width - self.padding.x * 2.0, cell.width);
        let rows = count(bounds.size.height - self.padding.y * 2.0, cell.height);
        let fits = GridSize { cols: columns, rows };
        if columns > 0 && rows > 0 && self.wanted.replace(fits) != Some(fits) {
            self.wire.resize(fits);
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
        for (index, (_, runs)) in self.rows.iter().enumerate() {
            let index = u16::try_from(index).unwrap_or(u16::MAX);
            for letters in runs {
                letters.paint(self.cell_bounds(letters.column, index, letters.cells), window, cx);
            }
        }
        if let Some(cursor) = &frame.cursor {
            self.draw_cursor(cursor, frame, window, cx);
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
        div()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste_clipboard))
            .on_action(cx.listener(Self::select_all))
            .on_key_down(cx.listener(|view, event, _, cx| view.key(event, cx)))
            .child(TerminalElement(cx.entity()))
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
        let frame = self.0.update(cx, |view, _| view.prepare(bounds, window));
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
        window.handle_input(&view.read(cx).focus.clone(), ElementInputHandler::new(bounds, view.clone()), cx);
        window.set_cursor_style(CursorStyle::IBeam, hitbox);
        if let Some(frame) = frame {
            // Drawing needs the application, which holds the view.
            view.update(cx, |view, cx| {
                view.draw(frame, bounds, window, cx);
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
