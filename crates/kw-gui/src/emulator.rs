//! A terminal as the window sees it: a copy of the daemon's, fed with the same output.
//!
//! It answers no queries of programs, since the daemon's copy already does. Nothing here knows how it is drawn.

use std::ops::Range;
use std::sync::Arc;

use kw_core::session::GridSize;
use libghostty_vt::key::{self, KittyKeyFlags, Mods};
use libghostty_vt::mode::Mode;
use libghostty_vt::point::{Coordinate, Point};
use libghostty_vt::render::{CellIteration, CellIterator, Dirty, RenderState, RowIterator};
use libghostty_vt::screen::{CellWide, Screen};
use libghostty_vt::selection::gesture::{DragEvent, Geometry, Gesture, PressEvent, ReleaseEvent};
use libghostty_vt::style::Underline;
use libghostty_vt::terminal::{CursorStyle, ScrollViewport};
use libghostty_vt::{Error, Terminal, color, fmt, focus, mouse, paste};

use crate::ghostty::{Color, CursorShape, OptionAsAlt, Settings};

/// Lines the wheel moves a program that does not follow the mouse.
const MOST_WHEEL_STEPS: usize = 100;

/// What Ghostty shows without settings. The library uses neither color unless it has both.
pub const BACKGROUND: Color = Color(0x28, 0x2c, 0x34);
const FOREGROUND: Color = Color(0xff, 0xff, 0xff);

/// How text is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ink {
    pub color: Color,
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_faint: bool,
    pub underline: Option<(Underline, Color)>,
    pub is_struck: bool,
}

impl Ink {
    /// Also a blank shows it.
    pub fn has_line(&self) -> bool {
        self.underline.is_some() || self.is_struck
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
}

impl Colors {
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
            && is_simple(&last.text, last.cells)
            && (width == 1 || blanks == 0)
            && (blanks == 0 || ink.underline.is_none() && !ink.is_struck)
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
        if (text.is_empty() || text == " ") && underline.is_none() && !is_struck {
            (0..width).for_each(|_| row.blank());
            continue;
        }
        if text.is_empty() {
            text.push(' ');
        }
        let line_color = style.as_ref().and_then(|style| colors.of_style(style.underline_color)).unwrap_or(front);
        let ink = Ink {
            color: front,
            is_bold: is(|style| style.bold),
            is_italic: is(|style| style.italic),
            is_faint: is(|style| style.faint),
            underline: underline.map(|line| (line, line_color)),
            is_struck,
        };
        row.text(at, width, text, ink);
    }
    Ok(row.row)
}

impl Emulator {
    /// `snapshot` is the state when the stream of output began.
    pub fn new(snapshot: &[u8], size: GridSize, settings: &Settings) -> Result<Self, Error> {
        let terminal = kw_term::decode(snapshot)?;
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
        self.is_stale = true;
        Ok(())
    }

    pub fn feed(&mut self, output: &[u8]) {
        self.terminal.vt_write(output);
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

    pub fn position(&self) -> Result<Position, Error> {
        let bar = self.terminal.scrollbar()?;
        Ok(Position { total: bar.total, offset: bar.offset, shown: bar.len })
    }

    pub fn scroll_to(&mut self, row: usize) -> Result<(), Error> {
        self.terminal.scroll_viewport(ScrollViewport::Row(row))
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
    pub fn select_from(&mut self, spot: Spot, at: std::time::Duration) -> Result<(), Error> {
        let mut event = PressEvent::new()?;
        event.set_position(spot.x.into(), spot.y.into())?;
        event.set_time(Some(at))?.set_repeat_interval(Some(std::time::Duration::from_millis(500)))?;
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

    pub fn selected_text(&self) -> Result<Option<String>, Error> {
        let Some(selection) = self.terminal.selection()? else { return Ok(None) };
        let mut formatter = fmt::Formatter::new(&self.terminal)?;
        formatter.set_unwrap(Some(true))?.set_selection(Some(selection))?;
        let bytes = formatter.format_alloc(None)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()).filter(|text| !text.is_empty()))
    }
}

/// Whole pixels, as programs are told about them.
fn pixels(length: f32) -> u32 {
    // Cells are a few pixels large, and negative values become zero.
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole = length.round() as u32;
    whole
}
