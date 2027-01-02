//! Terminal state kept by libghostty.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use kw_app::ports::{TerminalError, TerminalNotice};
use kw_core::agent::{Need, Outcome, Signal};
use kw_core::session::GridSize;
use libghostty_vt::effect::{self, DesktopNotification, ProgramStatus, ProgramStatusKind, ProgramStatusState};
use libghostty_vt::fmt::{Extras, Format, Formatter};
use libghostty_vt::point::{Coordinate, Point};
use libghostty_vt::screen::CellContentTag;
use libghostty_vt::snapshot::Decoder;
use libghostty_vt::{Error, Terminal};

/// Orca's daemon keeps 1,000. A line costs little here and agents print a lot.
const SCROLLBACK_LINES: usize = 10_000;
const LONGEST_PATH: usize = 4096;
/// Longest unfinished escape sequence that can be part of a snapshot.
const CONTINUATION_BYTES: usize = 1 << 20;

pub(crate) fn failed(error: Error) -> TerminalError {
    TerminalError::Failed(error.to_string())
}

/// What processing output produced besides a new screen.
#[derive(Default)]
struct Effects {
    replies: Vec<u8>,
    notices: Vec<TerminalNotice>,
}

struct Handler(Rc<RefCell<Effects>>);

impl effect::OnPtyWrite for Handler {
    fn on_pty_write<'t>(&mut self, _: &'t Terminal<'_>, data: &'t [u8]) {
        self.0.borrow_mut().replies.extend_from_slice(data);
    }
}

impl effect::OnBell for Handler {
    fn on_bell(&mut self, _: &Terminal<'_>) {
        self.0.borrow_mut().notices.push(TerminalNotice::Bell);
    }
}

impl effect::OnTitleChanged for Handler {
    fn on_title_changed(&mut self, terminal: &Terminal<'_>) {
        if let Ok(title) = terminal.title() {
            self.0.borrow_mut().notices.push(TerminalNotice::Title(printable(&String::from_utf8_lossy(title))));
        }
    }
}

impl effect::OnPwdChanged for Handler {
    fn on_pwd_changed(&mut self, terminal: &Terminal<'_>) {
        if let Ok(Some(path)) = terminal.pwd().map(|pwd| local_path(&String::from_utf8_lossy(pwd))) {
            self.0.borrow_mut().notices.push(TerminalNotice::Cwd(path));
        }
    }
}

impl effect::OnProgramStatus for Handler {
    fn on_program_status<'t>(&mut self, _: &'t Terminal<'_>, report: ProgramStatus<'t>) {
        // Reports about parts of the work do not say what the program as a whole is doing.
        if report.id().is_empty()
            && let Some(signal) = signal(report)
        {
            self.0.borrow_mut().notices.push(TerminalNotice::Program(signal));
        }
    }
}

fn signal(report: ProgramStatus<'_>) -> Option<Signal> {
    let finished = |outcome| Signal::Unlisted { outcome };
    Some(match report.state().ok()? {
        ProgramStatusState::Working => Signal::Working,
        ProgramStatusState::Blocked if matches!(report.kind(), Ok(ProgramStatusKind::Permission)) => {
            Signal::NeedsYou(Need::Permission)
        }
        ProgramStatusState::Blocked => Signal::NeedsYou(Need::Question),
        ProgramStatusState::Done => finished(Outcome::Completed),
        ProgramStatusState::Error => finished(Outcome::Failed),
        ProgramStatusState::Idle => Signal::Resting,
        ProgramStatusState::Clear => Signal::Withdrawn,
        _ => return None,
    })
}

impl effect::OnDesktopNotification for Handler {
    fn on_desktop_notification<'t>(&mut self, _: &'t Terminal<'_>, sent: DesktopNotification<'t>) {
        let text = |bytes: &[u8]| printable(&String::from_utf8_lossy(bytes));
        let notice = TerminalNotice::Notification { title: text(sent.title()), body: text(sent.body()) };
        self.0.borrow_mut().notices.push(notice);
    }
}

/// Ends whatever an earlier program may have left on: the alternate screen, margins, inserting, line drawing, a hidden
/// cursor, mouse reporting, reports about the size, keys in another form, tab stops, colors.
const RESET: &[u8] = b"\x1b[?1049l\x1b[!p\x1b[?6;69l\x1b[r\x1b[4;20l\x1b(B\x0f\x1b[?1;5l\x1b>\x1b[?7;25h\
    \x1b[?9;1000;1002;1003;1004;1006;2004;2026;2031;2048l\x1b[<99u\x1b[?5W\x1b]110\x07\x1b]111\x07\x1b]112\x07\x1b[0m";

/// Text from a program, without characters that could disguise or break the UI around it.
fn printable(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    text.chars().filter(|c| !hidden(*c)).take(300).collect()
}

/// Folder in an OSC 7 report such as `file://host/a%20b`. Folders on another machine are not ours.
fn local_path(report: &str) -> Option<PathBuf> {
    let path = reported_path(report)?;
    // Shown to the user. Real folders have no such names.
    let plain = path.as_os_str().len() <= LONGEST_PATH && !path.to_str()?.chars().any(char::is_control);
    plain.then_some(path)
}

fn reported_path(report: &str) -> Option<PathBuf> {
    let Some(rest) = report.strip_prefix("file://").or_else(|| report.strip_prefix("kitty-shell-cwd://")) else {
        return report.starts_with('/').then(|| report.into());
    };
    let (host, path) = rest.split_at(rest.find('/')?);
    let own = rustix::system::uname();
    let own = own.nodename().to_string_lossy();
    if !(host.is_empty() || host == "localhost" || host.eq_ignore_ascii_case(&own)) {
        return None;
    }
    Some(percent_decoded(path)?.into())
}

fn percent_decoded(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let digits = [rest.next()?, rest.next()?];
        bytes.push(u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?);
    }
    String::from_utf8(bytes).ok().filter(|path| !path.contains('\0'))
}

/// The authoritative state of one terminal. Answers the queries programs send.
pub(crate) struct Screen {
    terminal: Terminal<'static>,
    effects: Rc<RefCell<Effects>>,
}

impl Screen {
    pub(crate) fn new(size: GridSize, previous: Option<&[u8]>) -> Result<Self, TerminalError> {
        let mut terminal = match previous.map(decode) {
            Some(Ok(terminal)) => terminal,
            // Losing old output is better than not being able to open a terminal.
            Some(Err(_)) | None => Terminal::new(size.cols, size.rows).map_err(failed)?,
        };
        terminal.set_scrollback_max_bytes(Some(usize::MAX)).map_err(failed)?;
        terminal.set_scrollback_max_lines(Some(SCROLLBACK_LINES)).map_err(failed)?;
        terminal.set_continuation_max_bytes(Some(CONTINUATION_BYTES)).map_err(failed)?;
        let effects = Rc::new(RefCell::new(Effects::default()));
        terminal
            .register_effects(Handler(effects.clone()))
            .and_then(effect::Effects::with_on_pty_write)
            .and_then(effect::Effects::with_on_bell)
            .and_then(effect::Effects::with_on_title_changed)
            .and_then(effect::Effects::with_on_pwd_changed)
            .and_then(effect::Effects::with_on_desktop_notification)
            .and_then(effect::Effects::with_on_program_status)
            .map_err(failed)?;
        let mut screen = Self { terminal, effects };
        if previous.is_some() {
            screen.feed(RESET);
            // Its cursor may have stood anywhere, as in a field for text with lines below it. The next program takes what
            // is below its own cursor for empty.
            let used = screen.used_rows().map_err(failed)?;
            screen.feed(format!("\x1b[{};1H\r\n", used.max(1)).as_bytes());
            screen.resize(size)?;
            // What the earlier program has asked for is no input for the next one.
            screen.effects.take();
        }
        Ok(screen)
    }

    /// Rows up to the last one with anything in it.
    fn used_rows(&self) -> Result<u16, Error> {
        let (rows, columns) = (self.terminal.rows()?, self.terminal.cols()?);
        for y in (0..rows).rev() {
            for x in 0..columns {
                let cell = self.terminal.grid_ref(Point::Active(Coordinate { x, y: y.into() }))?.cell()?;
                let is_colored =
                    matches!(cell.content_tag()?, CellContentTag::BgColorPalette | CellContentTag::BgColorRgb);
                if is_colored || cell.has_text()? {
                    return Ok(y + 1);
                }
            }
        }
        Ok(0)
    }

    /// Returns replies to write back to the program, and what changed.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<TerminalNotice>) {
        self.terminal.vt_write(bytes);
        let effects = std::mem::take(&mut *self.effects.borrow_mut());
        (effects.replies, effects.notices)
    }

    pub(crate) fn resize(&mut self, size: GridSize) -> Result<(), TerminalError> {
        self.terminal.resize(size.cols, size.rows, 0, 0).map_err(failed)
    }

    pub(crate) fn snapshot(&self) -> Result<Vec<u8>, TerminalError> {
        let bytes = self.terminal.encode_snapshot_alloc(None).map_err(failed)?;
        Ok(bytes.map(|b| b.to_vec()).unwrap_or_default())
    }

    pub(crate) fn text(&self) -> Result<String, TerminalError> {
        text_of(&self.terminal)
    }
}

/// Screen and scrollback, with wrapped lines joined.
pub(crate) fn text_of(terminal: &Terminal<'_>) -> Result<String, TerminalError> {
    let mut formatter = Formatter::new(terminal).map_err(failed)?;
    formatter.set_unwrap(Some(true)).map_err(failed)?;
    let bytes = formatter.format_alloc(None).map_err(failed)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Escape sequences that draw a snapshot in another terminal, with its modes and cursor.
pub fn redraw(snapshot: &[u8]) -> Result<Vec<u8>, Error> {
    let terminal = decode(snapshot)?;
    let mut formatter = Formatter::new(&terminal)?;
    formatter.set_format(Some(Format::Vt))?.set_extras(Some(Extras::ALL))?;
    Ok(formatter.format_alloc(None)?.to_vec())
}

/// The snapshot of a terminal in which nothing has happened yet. It keeps as much as any other.
pub fn blank(size: GridSize) -> Result<Vec<u8>, TerminalError> {
    Screen::new(size, None)?.snapshot()
}

/// Rebuilds a terminal from a snapshot. It answers no queries: the daemon's copy already does.
pub fn decode(snapshot: &[u8]) -> Result<Terminal<'static>, Error> {
    Decoder::new_buf(snapshot)?.decode()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const SIZE: GridSize = GridSize { cols: 20, rows: 4 };

    /// Text after a snapshot taken at `cut`, followed by the remaining bytes.
    fn text_continued_at(bytes: &[u8], cut: usize) -> String {
        let mut screen = Screen::new(SIZE, None).unwrap();
        screen.feed(&bytes[..cut]);
        let mut copy = decode(&screen.snapshot().unwrap()).unwrap();
        copy.vt_write(&bytes[cut..]);
        String::from_utf8(Formatter::new(&copy).unwrap().format_alloc(None).unwrap().to_vec()).unwrap()
    }

    #[test]
    fn given_output_split_inside_a_character_when_restoring_snapshot_then_rest_completes_it() {
        // Given
        let bytes = "한\x1b[31m글".as_bytes();

        // When
        let texts: Vec<_> = (0..bytes.len()).map(|cut| text_continued_at(bytes, cut)).collect();

        // Then
        assert_eq!(texts, vec!["한글"; bytes.len()]);
    }

    #[test]
    fn given_status_query_when_feeding_then_reply_is_returned() {
        // Given
        let mut screen = Screen::new(SIZE, None).unwrap();

        // When
        let (replies, _) = screen.feed(b"ab\x1b[6n");

        // Then
        assert_eq!(replies, b"\x1b[1;3R");
    }

    #[test]
    fn given_program_reports_when_feeding_then_they_become_notices() {
        // Given
        let mut screen = Screen::new(SIZE, None).unwrap();

        // When
        let (_, notices) = screen
            .feed(b"\x1b]2;a\xe2\x80\xaeb\x07\x1b]7;file://localhost/tmp/a%20b\x07\x07\x1b]7;file://elsewhere/x\x07");

        // Then
        let expected =
            [TerminalNotice::Title("ab".into()), TerminalNotice::Cwd("/tmp/a b".into()), TerminalNotice::Bell];
        assert_eq!(notices, expected);
    }

    #[test]
    fn given_screen_left_in_alternate_mode_when_reusing_it_then_old_text_stays_above_a_usable_screen() {
        // Given
        let mut old = Screen::new(SIZE, None).unwrap();
        old.feed(b"kept\r\n\x1b[?1049h\x1b[?1003hfull screen app");

        // When
        let mut reused = Screen::new(SIZE, Some(&old.snapshot().unwrap())).unwrap();
        reused.feed(b"new");

        // Then
        let text = reused.text().unwrap();
        assert!(text.starts_with("kept") && text.ends_with("new") && !text.contains("full screen"), "{text}");
        assert!(!reused.terminal.is_mouse_tracking().unwrap());
    }

    /// The field of an agent stands above lines with hints, and the cursor is in it.
    #[rstest]
    #[case::cursor_in_the_middle(b"one\r\n> typed\r\nhints\x1b[2;3H", "one\n> typed\nhints\nA B")]
    #[case::full_screen(b"one\r\ntwo\r\n> typed\r\nhints\x1b[1;1H", "one\ntwo\n> typed\nhints\nA B")]
    #[case::margins(b"one\r\ntwo\r\nhints\x1b[1;2r\x1b[?6h", "one\ntwo\nhints\nA B")]
    #[case::only_a_color_below(b"one\x1b[3;1H\x1b[41m\x1b[K\x1b[1;1H", "one\n\n\nA B")]
    #[case::empty(b"", "\nA B")]
    fn given_old_text_below_the_cursor_when_a_program_starts_again_then_it_draws_below_all_of_it(
        #[case] before: &[u8],
        #[case] expected: &str,
    ) {
        // Given
        let mut old = Screen::new(SIZE, None).unwrap();
        old.feed(before);

        // When
        let mut reused = Screen::new(SIZE, Some(&old.snapshot().unwrap())).unwrap();
        // Skips what it takes for an empty cell, as Claude Code does.
        reused.feed(b"A\x1b[CB");

        // Then
        assert_eq!(reused.text().unwrap(), expected);
    }

    #[test]
    fn given_program_that_hid_the_cursor_and_inserted_when_reusing_its_screen_then_both_are_as_usual() {
        // Given
        let mut old = Screen::new(SIZE, None).unwrap();
        old.feed(b"old\x1b[?25l\x1b[4h\x1b(0");

        // When
        let mut reused = Screen::new(SIZE, Some(&old.snapshot().unwrap())).unwrap();
        reused.feed(b"qxq\rab");

        // Then
        assert_eq!(reused.text().unwrap(), "old\nabq");
        assert!(reused.terminal.is_cursor_visible().unwrap());
    }

    #[test]
    fn given_program_that_wanted_reports_when_reusing_its_screen_then_the_next_one_gets_no_input_from_them() {
        // Given
        let mut screen = Screen::new(SIZE, None).unwrap();
        screen.feed(b"\x1b[?2048;2031h\x1b[?9h\x1b[3g\x1b]11;#ff0000\x07");
        let snapshot = screen.snapshot().unwrap();

        // When
        let mut next = Screen::new(SIZE, Some(&snapshot)).unwrap();
        next.resize(GridSize { cols: 33, rows: 7 }).unwrap();
        let (replies, _) = next.feed(b"\x1b]11;?\x07a\tb");

        // Then
        assert_eq!(String::from_utf8_lossy(&replies), "");
        assert!(!next.terminal.is_mouse_tracking().unwrap());
        assert_eq!(next.text().unwrap().trim(), "a       b");
    }

    #[test]
    fn given_damaged_snapshot_when_reusing_it_then_terminal_still_opens() {
        // Given
        let damaged = b"not a snapshot";

        // When
        let screen = Screen::new(SIZE, Some(damaged));

        // Then
        assert!(screen.is_ok());
    }
}
