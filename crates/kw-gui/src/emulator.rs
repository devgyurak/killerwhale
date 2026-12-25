//! A terminal as the window sees it: a copy of the daemon's, fed with the same output.
//!
//! It answers no queries of programs, since the daemon's copy already does. Nothing here knows how it is drawn.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kw_core::session::GridSize;
use libghostty_vt::effect::{
    ClipboardLocation, ClipboardWrite, ClipboardWriteError, Effects, OnBell, OnClipboardWrite, Replied,
};
use libghostty_vt::grid_ref::{GridRef, TrackedGridRef};
use libghostty_vt::key::{self, KittyKeyFlags, Mods};
use libghostty_vt::mode::Mode;
use libghostty_vt::point::{Coordinate, Point, Space};
use libghostty_vt::render::{CellIteration, CellIterator, Dirty, RenderState, RowIterator};
use libghostty_vt::screen::{CellWide, Screen};
use libghostty_vt::search::{MatchBuffer, Search, Status};
use libghostty_vt::selection::gesture::{DragEvent, Geometry, Gesture, PressEvent, ReleaseEvent};
use libghostty_vt::style::Underline;
use libghostty_vt::terminal::{CursorStyle, ScrollViewport};
use libghostty_vt::{Error, Terminal, color, fmt, focus, mouse, paste};

use crate::boxes::is_drawn;
use crate::ghostty::{BACKGROUND, BoldColor, Color, CursorShape, OptionAsAlt, Settings};
use crate::links::{self, Target};

/// Rows above and below that can belong to the same link.
const MOST_ROWS: u16 = 16;
const MOST_ACCENTS: usize = 8;
/// Nobody goes through more of them, and each takes memory. The first letter of a longer text can be everywhere.
pub const MOST_MATCHES: usize = 50_000;
/// Bytes that a program may put into the clipboard at once.
const LARGEST_COPY: usize = 4 * 1024 * 1024;

/// Lines the wheel moves a program that does not follow the mouse.
const MOST_WHEEL_STEPS: usize = 100;

/// What Ghostty shows without settings. The library uses neither color unless it has both.
const FOREGROUND: Color = Color(0xff, 0xff, 0xff);

/// What a program did besides changing the screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deeds {
    pub rang: bool,
    pub copied: Option<Copied>,
}

/// Text a program wants in the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    pub text: String,
    /// For the clipboard that is pasted with the middle button, on systems that have that.
    pub is_primary: bool,
}

/// Nobody answers programs that want to read the clipboard, so they cannot.
struct Witness {
    deeds: Deeds,
    may_copy: bool,
}

impl OnBell for Witness {
    fn on_bell(&mut self, _: &Terminal<'_>) {
        self.deeds.rang = true;
    }
}

impl OnClipboardWrite for Witness {
    fn on_clipboard_write<'t>(&mut self, _: &'t Terminal<'_>, write: ClipboardWrite<'t>) -> Replied {
        if !self.may_copy {
            return write.reply(Err(ClipboardWriteError::Denied)).finish();
        }
        let plain = write.contents().find(|content| content.mime.starts_with(b"text/plain"));
        let text = plain.and_then(|content| std::str::from_utf8(content.data).ok());
        let text = text.filter(|text| text.len() <= LARGEST_COPY);
        // Whoever pastes it does not see the others, and another terminal might obey them.
        let is_text = |letter: &char| !letter.is_control() || matches!(letter, '\n' | '\r' | '\t');
        let text = text.map(|text| text.chars().filter(is_text).collect::<String>()).filter(|text| !text.is_empty());
        let Some(text) = text else { return write.reply(Err(ClipboardWriteError::Unsupported)).finish() };
        let is_primary = write.location() != ClipboardLocation::Standard;
        self.deeds.copied = Some(Copied { text, is_primary });
        write.reply(Ok(())).finish()
    }
}

/// How text is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ink {
    pub color: Color,
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_faint: bool,
    pub underline: Option<(Underline, Color)>,
    pub is_struck: bool,
    pub is_overlined: bool,
}

impl Ink {
    /// Also a blank shows it.
    pub fn has_line(&self) -> bool {
        self.underline.is_some() || self.is_struck || self.is_overlined
    }
}

/// Characters that are next to each other and look the same.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub column: u16,
    /// Cells per character.
    pub width: u16,
    /// Characters as the terminal counts them. One alone can consist of several, such as a letter and its accent.
    pub cells: u16,
    pub text: String,
    pub ink: Ink,
}

#[derive(Debug, Default, PartialEq)]
pub struct Row {
    /// Columns that differ from the background of the terminal.
    pub fills: Vec<(Range<u16>, Color)>,
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub column: u16,
    pub row: u16,
    pub width: u16,
    pub shape: CursorShape,
    pub blinks: bool,
    pub color: Color,
}

/// What to draw. A row that did not change since the last frame is the same `Arc`.
#[derive(Debug, Clone)]
pub struct Frame {
    pub rows: Vec<Arc<Row>>,
    pub cursor: Option<Cursor>,
    pub background: Color,
    pub foreground: Color,
}

/// Part of the history that is on the screen, in rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub total: u64,
    pub offset: u64,
    pub shown: u64,
}

/// Cells of one row of the screen.
pub type Cells = (u16, Range<u16>);

/// Something to open, with the cells that show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub target: Target,
    pub places: Vec<Cells>,
}

/// Where the text is that somebody looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub cells: Cells,
    /// The one they have stepped to.
    pub is_chosen: bool,
}

/// How many were found, and which of them is chosen, counted from the newest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Matches {
    pub count: usize,
    pub chosen: Option<usize>,
}

/// Where to go in the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scroll {
    Top,
    Bottom,
    /// Screens, up when negative.
    Pages(i8),
    /// Commands, when the shell tells where they begin.
    Prompts(i8),
}

/// One character of a line that can go over several rows.
struct Letter {
    row: u16,
    columns: Range<u16>,
    text: char,
    /// What the program says it leads to.
    address: Option<Vec<u8>>,
}

/// A key press with what the keyboard layout made of it.
#[derive(Debug, Clone)]
pub struct Press {
    pub key: key::Key,
    pub mods: Mods,
    pub text: Option<String>,
    pub unshifted: Option<char>,
    pub is_repeat: bool,
}

/// A place on the terminal in pixels, from its upper left cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellSize {
    pub width: f32,
    pub height: f32,
}

/// The pasted text could run commands, for example because it has several lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsafePaste;

/// A search that found too many, when the output had this many rows.
#[derive(Clone, Copy)]
struct GivenUp {
    rows: u64,
    lines_since: u64,
}

pub struct Emulator {
    terminal: Terminal<'static>,
    size: GridSize,
    cell: CellSize,
    state: RenderState<'static>,
    rows: RowIterator<'static>,
    cells: CellIterator<'static>,
    keys: key::Encoder<'static>,
    mouse: mouse::Encoder<'static>,
    gesture: Gesture<'static>,
    option_as_alt: key::OptionAsAlt,
    selection_colors: (Option<Color>, Option<Color>),
    bold_color: Option<BoldColor>,
    contrast: f32,
    /// While somebody looks for text.
    search: Option<Search<'static>>,
    needle: String,
    given_up: Option<GivenUp>,
    found: MatchBuffer,
    /// Where the chosen match begins.
    chosen: Option<TrackedGridRef<'static>>,
    frame: Frame,
    /// Everything has to be read again, for example because colors changed.
    is_stale: bool,
}

fn rgb(color: Color) -> color::Rgb {
    color::Rgb { r: color.0, g: color.1, b: color.2 }
}

fn own(color: color::Rgb) -> Color {
    Color(color.r, color.g, color.b)
}

/// Colors of one frame.
struct Colors {
    background: Color,
    foreground: Color,
    palette: [color::Rgb; 256],
    selection: (Option<Color>, Option<Color>),
    bold: Option<BoldColor>,
    /// Least contrast between text and what is behind it.
    contrast: f32,
}

impl Colors {
    /// Of bold text, when it is another one than of other text.
    fn of_bold(&self, color: libghostty_vt::style::StyleColor) -> Option<Color> {
        use libghostty_vt::style::StyleColor;
        match (self.bold?, color) {
            (BoldColor::Color(own), StyleColor::None) => Some(own),
            (BoldColor::Bright, StyleColor::Palette(index)) if index.0 < 8 => {
                self.palette.get(usize::from(index.0) + 8).copied().map(own)
            }
            _ => None,
        }
    }

    /// Text in this color, or in black or white where nobody could read it.
    fn readable(&self, front: Color, back: Color) -> Color {
        if self.contrast <= 1.0 || front.contrast(back) >= self.contrast {
            front
        } else if back.is_light() {
            Color(0, 0, 0)
        } else {
            Color(255, 255, 255)
        }
    }

    fn of_style(&self, color: libghostty_vt::style::StyleColor) -> Option<Color> {
        match color {
            libghostty_vt::style::StyleColor::None => None,
            libghostty_vt::style::StyleColor::Palette(index) => {
                self.palette.get(usize::from(index.0)).copied().map(own)
            }
            libghostty_vt::style::StyleColor::Rgb(color) => Some(own(color)),
        }
    }
}

/// Puts cells together into runs and fills.
#[derive(Default)]
struct RowBuilder {
    row: Row,
    /// Blank cells after the last run. They only matter when the run goes on.
    blanks: usize,
}

impl RowBuilder {
    fn fill(&mut self, columns: Range<u16>, color: Color) {
        match self.row.fills.last_mut() {
            Some((last, same)) if *same == color && last.end == columns.start => last.end = columns.end,
            _ => self.row.fills.push((columns, color)),
        }
    }

    fn blank(&mut self) {
        self.blanks += 1;
    }

    fn text(&mut self, column: u16, width: u16, text: &str, ink: Ink) {
        let blanks = std::mem::take(&mut self.blanks);
        // Several characters in a cell can be shaped into one glyph or many, so they stand alone.
        let is_simple = |text: &str, cells: u16| text.chars().count() == usize::from(cells);
        let gap = u16::try_from(blanks).unwrap_or(u16::MAX);
        if let Some(last) = self.row.runs.last_mut()
            && last.ink == ink
            && last.width == width
            && is_simple(text, 1)
            && last.text.starts_with(is_drawn) == text.starts_with(is_drawn)
            && is_simple(&last.text, last.cells)
            && (width == 1 || blanks == 0)
            && (blanks == 0 || !ink.has_line())
            && last.column + (last.cells + gap) * width == column
        {
            last.text.extend(std::iter::repeat_n(' ', blanks));
            last.text.push_str(text);
            last.cells += gap + 1;
            return;
        }
        self.row.runs.push(Run { column, width, cells: 1, text: text.into(), ink });
    }
}

fn read_row(cells: &mut CellIteration<'_, '_>, colors: &Colors, text: &mut String) -> Result<Row, Error> {
    let mut row = RowBuilder::default();
    let mut column = 0;
    while let Some(cell) = cells.next() {
        let at = column;
        column += 1;
        let raw = cell.raw_cell()?;
        let width = match raw.wide()? {
            CellWide::Wide => 2,
            CellWide::Narrow => 1,
            // The character before covers it, or the line was wrapped early.
            CellWide::SpacerTail => continue,
            CellWide::SpacerHead => {
                row.blank();
                continue;
            }
        };
        let style = if cell.has_styling()? { Some(cell.style()?) } else { None };
        let is = |flag: fn(&libghostty_vt::style::Style) -> bool| style.as_ref().is_some_and(flag);
        let mut front = cell.fg_color()?.map_or(colors.foreground, own);
        if let Some(bold) = style.as_ref().filter(|style| style.bold).and_then(|style| colors.of_bold(style.fg_color)) {
            front = bold;
        }
        let mut back = cell.bg_color()?.map(own);
        if is(|style| style.inverse) {
            (front, back) = (back.unwrap_or(colors.background), Some(front));
        }
        if cell.is_selected()? {
            let below = back.unwrap_or(colors.background);
            back = Some(colors.selection.0.unwrap_or(front));
            front = colors.selection.1.unwrap_or(if colors.selection.0.is_some() { front } else { below });
        }
        if let Some(back) = back.filter(|back| *back != colors.background) {
            row.fill(at..at + width, back);
        }
        text.clear();
        if !is(|style| style.invisible) {
            cell.graphemes_utf8(text)?;
        }
        let underline = style.as_ref().map(|style| style.underline).filter(|line| *line != Underline::None);
        let is_struck = is(|style| style.strikethrough);
        let is_overlined = is(|style| style.overline);
        if (text.is_empty() || text == " ") && underline.is_none() && !is_struck && !is_overlined {
            (0..width).for_each(|_| row.blank());
            continue;
        }
        if text.is_empty() {
            text.push(' ');
        }
        // Lines and blocks are no text, and often meant to be hard to see.
        if !text.starts_with(is_drawn) {
            front = colors.readable(front, back.unwrap_or(colors.background));
        }
        let line_color = style.as_ref().and_then(|style| colors.of_style(style.underline_color)).unwrap_or(front);
        let ink = Ink {
            color: front,
            is_bold: is(|style| style.bold),
            is_italic: is(|style| style.italic),
            is_faint: is(|style| style.faint),
            underline: underline.map(|line| (line, line_color)),
            is_struck,
            is_overlined,
        };
        row.text(at, width, text, ink);
    }
    Ok(row.row)
}

impl Emulator {
    /// `snapshot` is the state when the stream of output began.
    pub fn new(snapshot: &[u8], size: GridSize, settings: &Settings) -> Result<Self, Error> {
        let mut terminal = kw_term::decode(snapshot)?;
        terminal
            .register_effects(Witness { deeds: Deeds::default(), may_copy: true })
            .and_then(Effects::with_on_bell)
            .and_then(Effects::with_on_clipboard_write)?;
        let blank = Color(0, 0, 0);
        let mut emulator = Self {
            terminal,
            size,
            cell: CellSize { width: 8.0, height: 16.0 },
            state: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            keys: key::Encoder::new()?,
            mouse: mouse::Encoder::new()?,
            gesture: Gesture::new()?,
            option_as_alt: key::OptionAsAlt::False,
            selection_colors: (None, None),
            bold_color: None,
            contrast: 1.0,
            search: None,
            needle: String::new(),
            given_up: None,
            found: MatchBuffer::new(),
            chosen: None,
            frame: Frame { rows: Vec::new(), cursor: None, background: blank, foreground: blank },
            is_stale: true,
        };
        emulator.mouse.set_track_last_cell(true);
        emulator.set_look(settings)?;
        Ok(emulator)
    }

    pub fn set_look(&mut self, settings: &Settings) -> Result<(), Error> {
        let mut palette = self.terminal.set_default_color_palette(None)?.default_color_palette()?;
        for (index, color) in &settings.palette {
            palette.0[usize::from(*index)] = rgb(*color);
        }
        let shape = settings.cursor_shape.map(|shape| match shape {
            CursorShape::Block => CursorStyle::Block,
            CursorShape::Bar => CursorStyle::Bar,
            CursorShape::Underline => CursorStyle::Underline,
            CursorShape::Hollow => CursorStyle::BlockHollow,
        });
        self.terminal
            .set_default_color_palette(Some(palette))?
            .set_default_bg_color(Some(rgb(settings.background.unwrap_or(BACKGROUND))))?
            .set_default_fg_color(Some(rgb(settings.foreground.unwrap_or(FOREGROUND))))?
            .set_default_cursor_color(settings.cursor.map(rgb))?
            .set_default_cursor_style(shape)?
            .enable_default_cursor_blink(settings.cursor_blink)?;
        self.option_as_alt = match settings.option_as_alt {
            OptionAsAlt::None => key::OptionAsAlt::False,
            OptionAsAlt::Both => key::OptionAsAlt::True,
            OptionAsAlt::Left => key::OptionAsAlt::Left,
            OptionAsAlt::Right => key::OptionAsAlt::Right,
        };
        self.selection_colors = (settings.selection_background, settings.selection_foreground);
        self.bold_color = settings.bold_color;
        self.contrast = settings.contrast.unwrap_or(1.0);
        self.terminal.effect_handler_mut::<Witness>()?.may_copy = settings.keeps_clipboard != Some(true);
        self.is_stale = true;
        Ok(())
    }

    pub fn feed(&mut self, output: &[u8]) -> Deeds {
        if let Some(given_up) = &mut self.given_up {
            given_up.lines_since += output.iter().filter(|byte| **byte == b'\n').count() as u64;
        }
        self.terminal.vt_write(output);
        self.terminal
            .effect_handler_mut::<Witness>()
            .map(|witness| std::mem::take(&mut witness.deeds))
            .unwrap_or_default()
    }

    pub fn size(&self) -> GridSize {
        self.size
    }

    /// The daemon tells every client the size it gave the program, so all copies wrap lines alike.
    pub fn resize(&mut self, size: GridSize) -> Result<(), Error> {
        self.size = size;
        self.terminal.resize(size.cols, size.rows, pixels(self.cell.width), pixels(self.cell.height))
    }

    pub fn set_cell(&mut self, cell: CellSize) -> Result<(), Error> {
        if self.cell == cell {
            return Ok(());
        }
        self.cell = cell;
        self.resize(self.size)
    }

    /// Reads what changed since the last call.
    pub fn frame(&mut self) -> Result<&Frame, Error> {
        let snapshot = self.state.update(&self.terminal)?;
        let dirty = snapshot.dirty()?;
        let is_full = self.is_stale || dirty == Dirty::Full;
        if is_full || dirty == Dirty::Partial {
            let seen = snapshot.colors()?;
            let colors = Colors {
                background: own(seen.background),
                foreground: own(seen.foreground),
                palette: seen.palette,
                selection: self.selection_colors,
                bold: self.bold_color,
                contrast: self.contrast,
            };
            self.frame.background = colors.background;
            self.frame.foreground = colors.foreground;
            self.frame.rows.resize_with(usize::from(snapshot.rows()?), Arc::default);
            let mut text = String::new();
            let mut rows = self.rows.update(&snapshot)?;
            for slot in &mut self.frame.rows {
                let Some(row) = rows.next() else { break };
                if is_full || row.dirty()? {
                    let new = read_row(&mut self.cells.update(row)?, &colors, &mut text)?;
                    // Full updates are frequent, and most rows look the same after one.
                    if **slot != new {
                        *slot = Arc::new(new);
                    }
                }
            }
        }
        let cursor = snapshot.cursor()?;
        let color = snapshot.colors()?.cursor.map_or(self.frame.foreground, own);
        self.frame.cursor = cursor.viewport.filter(|_| cursor.visible).map(|at| Cursor {
            column: at.x.saturating_sub(u16::from(at.at_wide_tail)),
            row: at.y,
            width: if at.at_wide_tail { 2 } else { 1 },
            shape: match cursor.visual_style {
                CursorStyle::Bar => CursorShape::Bar,
                CursorStyle::Underline => CursorShape::Underline,
                CursorStyle::BlockHollow => CursorShape::Hollow,
                _ => CursorShape::Block,
            },
            blinks: cursor.blinking,
            color,
        });
        snapshot.clean()?;
        self.is_stale = false;
        Ok(&self.frame)
    }

    /// The program wants to hear of every key, also of those that only type text.
    pub fn wants_all_keys(&self) -> bool {
        self.terminal.kitty_keyboard_flags().is_ok_and(|flags| flags.contains(KittyKeyFlags::REPORT_ALL))
    }

    /// Whether Option should reach the program as Alt instead of typing a special character.
    pub fn is_alt(&self, mods: Mods) -> bool {
        let is_right = mods.contains(Mods::ALT_SIDE);
        mods.contains(Mods::ALT)
            && match self.option_as_alt {
                key::OptionAsAlt::False => !cfg!(target_os = "macos"),
                key::OptionAsAlt::True => true,
                key::OptionAsAlt::Left => !is_right,
                key::OptionAsAlt::Right => is_right,
            }
    }

    /// What a key press sends to the program.
    pub fn press(&mut self, press: &Press) -> Result<Vec<u8>, Error> {
        let mut event = key::Event::new()?;
        event
            .set_action(if press.is_repeat { key::Action::Repeat } else { key::Action::Press })
            .set_key(press.key)
            .set_mods(press.mods)
            .set_utf8(press.text.clone());
        if let Some(unshifted) = press.unshifted {
            event.set_unshifted_codepoint(unshifted);
            // Shift was used up when it changed the character.
            let is_changed = press.text.as_deref().is_some_and(|text| !text.starts_with(unshifted));
            event.set_consumed_mods(if is_changed { press.mods & Mods::SHIFT } else { Mods::empty() });
        }
        self.keys.set_options_from_terminal(&self.terminal).set_macos_option_as_alt(self.option_as_alt);
        let mut bytes = Vec::new();
        self.keys.encode_to_vec(&event, &mut bytes)?;
        self.follow(&bytes)?;
        Ok(bytes)
    }

    /// Text from the input method.
    pub fn text(&mut self, text: &str) -> Result<Vec<u8>, Error> {
        self.follow(text.as_bytes())?;
        Ok(text.into())
    }

    /// Typing shows the newest output again and ends the selection.
    fn follow(&mut self, input: &[u8]) -> Result<(), Error> {
        if !input.is_empty() {
            self.terminal.set_selection(None)?;
            self.terminal.scroll_viewport(ScrollViewport::Bottom)?;
        }
        Ok(())
    }

    pub fn paste(&mut self, text: &str, is_confirmed: bool) -> Result<Result<Vec<u8>, UnsafePaste>, Error> {
        let is_bracketed = self.terminal.mode(Mode::BRACKETED_PASTE)?;
        // Inside brackets a program takes lines as text, and only an end mark in the text could get out of them.
        let is_safe = if is_bracketed { !text.contains("\x1b[201~") } else { paste::is_safe(text) };
        if !is_safe && !is_confirmed {
            return Ok(Err(UnsafePaste));
        }
        let mut data = text.as_bytes().to_vec();
        let mut bytes = vec![0; data.len() + 16];
        let written = match paste::encode(&mut data, is_bracketed, &mut bytes) {
            Err(Error::OutOfSpace { required }) => {
                bytes.resize(required, 0);
                // The first attempt may already have changed the data in place.
                paste::encode(&mut text.as_bytes().to_vec(), is_bracketed, &mut bytes)?
            }
            other => other?,
        };
        bytes.truncate(written);
        self.follow(&bytes)?;
        Ok(Ok(bytes))
    }

    /// What to send when the terminal gets or loses the keyboard.
    pub fn focus(&self, is_focused: bool) -> Result<Vec<u8>, Error> {
        if !self.terminal.mode(Mode::FOCUS_EVENT)? {
            return Ok(Vec::new());
        }
        let mut bytes = vec![0; 16];
        let event = if is_focused { focus::Event::Gained } else { focus::Event::Lost };
        let written = event.encode(&mut bytes)?;
        bytes.truncate(written);
        Ok(bytes)
    }

    /// The program handles the mouse itself.
    pub fn follows_mouse(&self) -> bool {
        self.terminal.is_mouse_tracking().unwrap_or(false)
    }

    pub fn mouse(
        &mut self,
        action: mouse::Action,
        button: Option<mouse::Button>,
        mods: Mods,
        spot: Spot,
    ) -> Result<Vec<u8>, Error> {
        let mut event = mouse::Event::new()?;
        event
            .set_action(action)
            .set_button(button)
            .set_mods(mods)
            .set_position(mouse::Position { x: spot.x, y: spot.y });
        let (cell_width, cell_height) = (pixels(self.cell.width).max(1), pixels(self.cell.height).max(1));
        self.mouse.set_options_from_terminal(&self.terminal).set_size(mouse::EncoderSize {
            screen_width: cell_width * u32::from(self.size.cols),
            screen_height: cell_height * u32::from(self.size.rows),
            cell_width,
            cell_height,
            padding_top: 0,
            padding_bottom: 0,
            padding_right: 0,
            padding_left: 0,
        })?;
        self.mouse.set_any_button_pressed(button.is_some() && action != mouse::Action::Release);
        let mut bytes = Vec::new();
        self.mouse.encode_to_vec(&event, &mut bytes)?;
        Ok(bytes)
    }

    /// Turns the wheel by `lines`, up when negative. Returns what the program should get, if it handles the wheel.
    pub fn wheel(&mut self, lines: i32, mods: Mods, spot: Spot) -> Result<Vec<u8>, Error> {
        let steps = usize::try_from(lines.unsigned_abs()).unwrap_or(MOST_WHEEL_STEPS).min(MOST_WHEEL_STEPS);
        if self.follows_mouse() {
            let button = if lines < 0 { mouse::Button::Four } else { mouse::Button::Five };
            return Ok(self.mouse(mouse::Action::Press, Some(button), mods, spot)?.repeat(steps));
        }
        if self.terminal.active_screen()? == Screen::Alternate && self.terminal.mode(Mode::ALT_SCROLL)? {
            let key = if lines < 0 { key::Key::ArrowUp } else { key::Key::ArrowDown };
            let press = Press { key, mods: Mods::empty(), text: None, unshifted: None, is_repeat: false };
            return Ok(self.press(&press)?.repeat(steps));
        }
        self.terminal.scroll_viewport(ScrollViewport::Delta(isize::try_from(lines).unwrap_or(0)))?;
        Ok(Vec::new())
    }

    pub fn scroll_lines(&mut self, lines: i32) -> Result<(), Error> {
        self.terminal.scroll_viewport(ScrollViewport::Delta(isize::try_from(lines).unwrap_or(0)))
    }

    pub fn position(&self) -> Result<Position, Error> {
        let bar = self.terminal.scrollbar()?;
        Ok(Position { total: bar.total, offset: bar.offset, shown: bar.len })
    }

    pub fn scroll_to(&mut self, row: usize) -> Result<(), Error> {
        self.terminal.scroll_viewport(ScrollViewport::Row(row))
    }

    pub fn scroll(&mut self, to: Scroll) -> Result<(), Error> {
        // One row stays, so that the reader finds their place.
        let page = isize::try_from(self.size.rows.saturating_sub(1).max(1)).unwrap_or(1);
        self.terminal.scroll_viewport(match to {
            Scroll::Top => ScrollViewport::Top,
            Scroll::Bottom => ScrollViewport::Bottom,
            Scroll::Pages(pages) => ScrollViewport::Delta(page * isize::from(pages)),
            Scroll::Prompts(prompts) => ScrollViewport::DeltaPrompt(prompts.into()),
        })
    }

    /// Looks for this text from now on. Nothing is looked at yet.
    pub fn seek(&mut self, text: &str) -> Result<(), Error> {
        (self.needle, self.given_up) = (text.to_owned(), None);
        let search = match &mut self.search {
            Some(search) => search,
            none => none.insert(Search::new(&self.terminal)?),
        };
        search.set_needle(&mut self.terminal, text.as_bytes())?;
        // The same text again keeps everything that was found.
        if search.selected_index()?.is_none() {
            self.chosen = None;
        }
        Ok(())
    }

    pub fn stop_seeking(&mut self) {
        (self.search, self.chosen, self.found) = (None, None, MatchBuffer::new());
        self.given_up = None;
    }

    /// Goes on looking, also through what came since the last call, for about this long. True when it is through, or has
    /// found too many.
    pub fn look(&mut self, time: Duration) -> Result<bool, Error> {
        if let Some(GivenUp { rows, lines_since }) = self.given_up {
            // With more output there are not fewer of them, until the lines that had them are gone from a full history.
            if self.position()?.total >= rows && lines_since < rows {
                return Ok(true);
            }
            self.seek(&self.needle.clone())?;
        }
        let Some(search) = &mut self.search else { return Ok(true) };
        let until = Instant::now() + time;
        search.feed(&self.terminal)?;
        loop {
            let status = search.tick()?;
            if search.total_matches()? >= MOST_MATCHES {
                self.stop_seeking();
                self.given_up = Some(GivenUp { rows: self.position()?.total, lines_since: 0 });
                return Ok(true);
            }
            match status {
                Status::Complete => return Ok(true),
                Status::FeedRequired => search.feed(&self.terminal)?,
                _ => {}
            }
            if Instant::now() >= until {
                return Ok(false);
            }
        }
    }

    pub fn matches(&self) -> Matches {
        if self.given_up.is_some() {
            return Matches { count: MOST_MATCHES, chosen: None };
        }
        let of = |search: &Search<'static>| Matches {
            count: search.total_matches().unwrap_or(0),
            chosen: search.selected_index().ok().flatten(),
        };
        self.search.as_ref().map(of).unwrap_or_default()
    }

    /// Goes to the next match, towards older output or newer, and shows it.
    pub fn step(&mut self, is_older: bool) -> Result<(), Error> {
        let Some(search) = &mut self.search else { return Ok(()) };
        let found = if is_older { search.select_next(&self.terminal)? } else { search.select_prev(&self.terminal)? };
        let begin = found.map(|found| found.selection()).transpose()?.map(|found| found.start());
        let place = begin.map(|begin| self.terminal.point_from_grid_ref(begin, Space::Screen)).transpose()?.flatten();
        self.chosen = place.map(|place| self.terminal.track_grid_ref(Point::Screen(place))).transpose()?;
        Ok(())
    }

    /// The matches that can be seen.
    pub fn marks(&mut self) -> Result<Vec<Mark>, Error> {
        let Some(search) = &self.search else { return Ok(Vec::new()) };
        let chosen = self.chosen.as_ref().and_then(|chosen| chosen.point(Space::Viewport).ok().flatten());
        let mut marks = Vec::new();
        for found in search.viewport_matches(&self.terminal, &mut self.found)? {
            // The library also names some that are just outside.
            let place = |at| self.terminal.point_from_grid_ref(at, Space::Viewport).ok().flatten();
            let is_wide = matches!(found.end().cell().and_then(|cell| cell.wide()), Ok(CellWide::Wide));
            let Some((begin, end)) = place(found.start()).zip(place(found.end())) else { continue };
            let is_chosen = chosen.is_some_and(|chosen| (chosen.x, chosen.y) == (begin.x, begin.y));
            for row in begin.y..=end.y {
                let Some(row_here) = u16::try_from(row).ok().filter(|row| *row < self.size.rows) else { break };
                let first = if row == begin.y { begin.x } else { 0 };
                let last = if row == end.y { end.x.saturating_add(1 + u16::from(is_wide)) } else { self.size.cols };
                marks.push(Mark { cells: (row_here, first..last), is_chosen });
            }
        }
        Ok(marks)
    }

    /// The link at a place, as the program has marked it or as its text reads.
    pub fn link_at(&self, spot: Spot) -> Result<Option<Link>, Error> {
        let Point::Viewport(at) = self.point(spot) else { return Ok(None) };
        let row = u16::try_from(at.y).unwrap_or(u16::MAX);
        let line = self.line_around(row)?;
        let Some(index) = line.iter().position(|letter| letter.row == row && letter.columns.contains(&at.x)) else {
            return Ok(None);
        };
        let (range, target) = if let Some(address) = &line[index].address {
            let is_same = |letter: &&Letter| letter.address.as_ref() == Some(address);
            let before = line[..index].iter().rev().take_while(is_same).count();
            let after = line[index..].iter().take_while(is_same).count();
            let Some(target) = Target::read(&String::from_utf8_lossy(address)) else { return Ok(None) };
            (index - before..index + after, target)
        } else {
            let text: Vec<_> = line.iter().map(|letter| letter.text).collect();
            let Some(found) = links::find(&text, index) else { return Ok(None) };
            found
        };
        let mut places: Vec<Cells> = Vec::new();
        for letter in &line[range] {
            match places.last_mut() {
                Some((row, columns)) if *row == letter.row => columns.end = letter.columns.end,
                _ => places.push((letter.row, letter.columns.clone())),
            }
        }
        Ok(Some(Link { target, places }))
    }

    /// What can be seen of the line that goes through this row.
    fn line_around(&self, row: u16) -> Result<Vec<Letter>, Error> {
        let cell = |x: u16, y: u16| self.terminal.grid_ref(Point::Viewport(Coordinate { x, y: y.into() }));
        let mut first = row;
        while first > 0 && row - first < MOST_ROWS && cell(0, first)?.row()?.is_wrap_continuation()? {
            first -= 1;
        }
        let mut line = Vec::new();
        for row in first..self.size.rows.min(row.saturating_add(MOST_ROWS)) {
            for column in 0..self.size.cols {
                let at = cell(column, row)?;
                let raw = at.cell()?;
                let width = match raw.wide()? {
                    CellWide::Wide => 2,
                    CellWide::Narrow => 1,
                    CellWide::SpacerTail | CellWide::SpacerHead => continue,
                };
                let mut letters = ['\0'; MOST_ACCENTS];
                // Text with more accents than that is no address.
                let count = at.graphemes(&mut letters).unwrap_or(0);
                let text = letters.first().copied().filter(|letter| count > 0 && *letter != '\0').unwrap_or(' ');
                let address = if raw.has_hyperlink()? { Some(address_of(&at)?) } else { None };
                line.push(Letter { row, columns: column..column + width, text, address });
            }
            if !cell(0, row)?.row()?.is_wrapped()? {
                break;
            }
        }
        Ok(line)
    }

    fn point(&self, spot: Spot) -> Point {
        let cell = |at: f32, size: f32, count: u16| {
            // Truncation is what finds the cell. Out of range values saturate.
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let index = (at / size) as u16;
            index.min(count.saturating_sub(1))
        };
        Point::Viewport(Coordinate {
            x: cell(spot.x, self.cell.width, self.size.cols),
            y: cell(spot.y, self.cell.height, self.size.rows).into(),
        })
    }

    /// Begins to select. A second and third press at the same place select the word and the line.
    pub fn select_from(&mut self, spot: Spot, at: Duration) -> Result<(), Error> {
        let mut event = PressEvent::new()?;
        event.set_position(spot.x.into(), spot.y.into())?;
        event.set_time(Some(at))?.set_repeat_interval(Some(Duration::from_millis(500)))?;
        event.set_repeat_distance(Some(self.cell.width.into()))?;
        let at = self.terminal.grid_ref(self.point(spot))?;
        let selection = event.apply(&mut self.gesture, &self.terminal, at)?;
        self.terminal.set_selection(selection)?;
        Ok(())
    }

    pub fn select_to(&mut self, spot: Spot, is_rectangle: bool) -> Result<(), Error> {
        let mut event = DragEvent::new()?;
        event.set_position(spot.x.into(), spot.y.into())?.set_rectangle(Some(is_rectangle))?;
        let geometry = Geometry {
            columns: self.size.cols.into(),
            cell_width: pixels(self.cell.width).max(1),
            padding_left: 0,
            screen_height: (pixels(self.cell.height) * u32::from(self.size.rows)).max(1),
        };
        let at = self.terminal.grid_ref(self.point(spot))?;
        let selection = event.apply(&mut self.gesture, &self.terminal, at, geometry)?;
        self.terminal.set_selection(selection)?;
        Ok(())
    }

    pub fn end_selecting(&mut self) -> Result<(), Error> {
        ReleaseEvent::new()?.apply(&mut self.gesture, &self.terminal, None)
    }

    pub fn select_all(&mut self) -> Result<(), Error> {
        let all = self.terminal.select_all()?;
        self.terminal.set_selection(all)?;
        Ok(())
    }

    pub fn has_selection(&self) -> bool {
        matches!(self.terminal.selection(), Ok(Some(_)))
    }

    pub fn selected_text(&self) -> Result<Option<String>, Error> {
        let Some(selection) = self.terminal.selection()? else { return Ok(None) };
        let mut formatter = fmt::Formatter::new(&self.terminal)?;
        formatter.set_unwrap(Some(true))?.set_selection(Some(selection))?;
        let bytes = formatter.format_alloc(None)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()).filter(|text| !text.is_empty()))
    }
}

fn address_of(cell: &GridRef<'_>) -> Result<Vec<u8>, Error> {
    let mut bytes = vec![0; 256];
    let length = match cell.hyperlink_uri(&mut bytes) {
        Err(Error::OutOfSpace { required }) => {
            bytes.resize(required, 0);
            cell.hyperlink_uri(&mut bytes)?
        }
        other => other?,
    };
    bytes.truncate(length);
    Ok(bytes)
}

/// Whole pixels, as programs are told about them.
fn pixels(length: f32) -> u32 {
    // Cells are a few pixels large, and negative values become zero.
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole = length.round() as u32;
    whole
}
