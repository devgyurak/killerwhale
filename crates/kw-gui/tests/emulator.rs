//! What the window reads from a terminal, and what keys, pastes, and the mouse send to it.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::sync::Arc;
use std::time::Duration;

use kw_core::session::GridSize;
use kw_gui::emulator::{CellSize, Emulator, Press, Spot, UnsafePaste};
use kw_gui::ghostty::{Color, OptionAsAlt, Settings};
use libghostty_vt::Terminal;
use libghostty_vt::key::{Key, Mods};
use rstest::rstest;

const SIZE: GridSize = GridSize { cols: 20, rows: 4 };

/// A terminal that has shown this.
fn emulator_with(output: &str, settings: &Settings) -> Emulator {
    let blank = Terminal::new(SIZE.cols, SIZE.rows).unwrap().encode_snapshot_alloc(None).unwrap().unwrap().to_vec();
    let mut emulator = Emulator::new(&blank, SIZE, settings).unwrap();
    emulator.set_cell(CellSize { width: 10.0, height: 20.0 }).unwrap();
    emulator.feed(output.as_bytes());
    emulator
}

fn emulator(output: &str) -> Emulator {
    emulator_with(output, &Settings::default())
}

fn cell(column: u8, row: u8) -> Spot {
    Spot { x: f32::from(column).mul_add(10.0, 2.0), y: f32::from(row).mul_add(20.0, 5.0) }
}

fn press(key: Key, mods: Mods, text: Option<&str>, unshifted: Option<char>) -> Press {
    Press { key, mods, text: text.map(str::to_owned), unshifted, is_repeat: false }
}

#[test]
fn given_wide_and_narrow_characters_when_reading_then_each_run_begins_at_its_column() {
    // Given
    let mut emulator = emulator("ab \u{ac00}\u{b098} c");

    // When
    let row = emulator.frame().unwrap().rows[0].clone();

    // Then
    let runs: Vec<_> = row.runs.iter().map(|run| (run.column, run.width, run.text.as_str())).collect();
    assert_eq!(runs, [(0, 1, "ab"), (3, 2, "\u{ac00}\u{b098}"), (8, 1, "c")]);
}

/// A letter and its accent are one cell. What follows must not be moved by them.
#[test]
fn given_letter_with_an_accent_when_reading_then_the_characters_after_it_keep_their_columns() {
    // Given
    let mut emulator = emulator("e\u{301} b");

    // When
    let row = emulator.frame().unwrap().rows[0].clone();

    // Then
    let runs: Vec<_> = row.runs.iter().map(|run| (run.column, run.cells, run.text.as_str())).collect();
    assert_eq!(runs, [(0, 1, "e\u{301}"), (2, 1, "b")]);
}

#[test]
fn given_drawn_frame_when_one_row_changes_then_the_others_are_the_same_rows() {
    // Given
    let mut emulator = emulator("one\r\ntwo\r\nthree");
    let before = emulator.frame().unwrap().rows.clone();

    // When
    emulator.feed(b"\x1b[2;1HTWO");
    let after = emulator.frame().unwrap().rows.clone();

    // Then
    let same: Vec<_> = before.iter().zip(&after).map(|(old, new)| Arc::ptr_eq(old, new)).collect();
    assert_eq!((same, after[1].runs[0].text.as_str()), (vec![true, false, true, true], "TWO"));
}

#[test]
fn given_colors_of_the_user_when_reading_then_text_and_cells_have_them() {
    // Given
    let (red, dark) = (Color(200, 1, 2), Color(10, 10, 10));
    let palette = [(1, red)].into();
    let settings = Settings { background: Some(dark), palette, ..Settings::default() };
    let mut emulator = emulator_with("\x1b[31mred\x1b[0m \x1b[41mfill\x1b[0m \x1b[31;7mback", &settings);

    // When
    let frame = emulator.frame().unwrap().clone();

    // Then
    let row = &frame.rows[0];
    assert_eq!((frame.background, row.runs[0].ink.color, row.runs.last().unwrap().ink.color), (dark, red, dark));
    assert_eq!(row.fills, [(4..8, red), (9..13, red)]);
}

#[rstest]
#[case::plain_arrow("", press(Key::ArrowUp, Mods::empty(), None, None), "\x1b[A")]
#[case::arrow_in_an_editor("\x1b[?1h", press(Key::ArrowUp, Mods::empty(), None, None), "\x1bOA")]
#[case::control("", press(Key::C, Mods::CTRL, None, Some('c')), "\x03")]
#[case::shifted("", press(Key::A, Mods::SHIFT, Some("A"), Some('a')), "A")]
#[case::enter("", press(Key::Enter, Mods::empty(), None, None), "\r")]
#[case::new_line_for_agents("\x1b[>1u", press(Key::Enter, Mods::SHIFT, None, None), "\x1b[13;2u")]
fn given_mode_of_the_program_when_pressing_a_key_then_it_gets_the_bytes_of_that_mode(
    #[case] output: &str,
    #[case] press: Press,
    #[case] expected: &str,
) {
    // Given
    let mut emulator = emulator(output);

    // When
    let sent = emulator.press(&press).unwrap();

    // Then
    assert_eq!(String::from_utf8(sent).unwrap(), expected);
}

#[rstest]
#[case::left_as_alt(OptionAsAlt::Left, Mods::ALT, true)]
#[case::right_types(OptionAsAlt::Left, Mods::ALT | Mods::ALT_SIDE, false)]
#[case::both(OptionAsAlt::Both, Mods::ALT | Mods::ALT_SIDE, true)]
#[case::not_pressed(OptionAsAlt::Both, Mods::SHIFT, false)]
fn given_setting_for_option_when_it_is_held_then_only_the_chosen_side_is_alt(
    #[case] option_as_alt: OptionAsAlt,
    #[case] mods: Mods,
    #[case] expected: bool,
) {
    // Given
    let emulator = emulator_with("", &Settings { option_as_alt, ..Settings::default() });

    // When
    let is_alt = emulator.is_alt(mods);

    // Then
    assert_eq!(is_alt, expected);
}

#[rstest]
#[case::one_line("", "ls", false, Ok("ls"))]
#[case::several_lines("", "ls\nrm x\n", false, Err(UnsafePaste))]
#[case::confirmed("", "ls\nrm x\n", true, Ok("ls\rrm x\r"))]
#[case::in_brackets("\x1b[?2004h", "ls\nrm x", false, Ok("\x1b[200~ls\nrm x\x1b[201~"))]
#[case::leaves_the_brackets("\x1b[?2004h", "x\x1b[201~rm y\n", false, Err(UnsafePaste))]
fn given_program_when_pasting_then_text_that_could_run_commands_has_to_be_confirmed(
    #[case] output: &str,
    #[case] text: &str,
    #[case] is_confirmed: bool,
    #[case] expected: Result<&str, UnsafePaste>,
) {
    // Given
    let mut emulator = emulator(output);

    // When
    let sent = emulator.paste(text, is_confirmed).unwrap();

    // Then
    assert_eq!(sent.map(|bytes| String::from_utf8(bytes).unwrap()), expected.map(str::to_owned));
}

/// The end mark must not reach the program as one, also when the user insists.
#[test]
fn given_text_with_an_end_mark_when_pasting_it_confirmed_then_the_program_sees_only_one() {
    // Given
    let mut emulator = emulator("\x1b[?2004h");

    // When
    let sent = emulator.paste("x\x1b[201~rm y", true).unwrap().unwrap();

    // Then
    assert_eq!(String::from_utf8(sent).unwrap().matches("\x1b[201~").count(), 1);
}

#[rstest]
#[case::history("", "", 2)]
#[case::pager("\x1b[?1049h", "\x1b[A\x1b[A", 0)]
#[case::program_that_follows_the_mouse("\x1b[?1000h\x1b[?1006h", "\x1b[<64;1;1M\x1b[<64;1;1M", 4)]
fn given_history_when_the_wheel_turns_up_then_it_scrolls_or_the_program_gets_it(
    #[case] mode: &str,
    #[case] expected: &str,
    #[case] offset: u64,
) {
    // Given
    let mut emulator = emulator(&format!("{}{mode}", "line\r\n".repeat(7)));

    // When
    let sent = emulator.wheel(-2, Mods::empty(), cell(0, 0)).unwrap();

    // Then
    assert_eq!((String::from_utf8(sent).unwrap().as_str(), emulator.position().unwrap().offset), (expected, offset));
}

#[test]
fn given_history_that_was_scrolled_when_typing_then_the_newest_output_is_shown() {
    // Given
    let mut emulator = emulator(&"line\r\n".repeat(9));
    emulator.wheel(-3, Mods::empty(), cell(0, 0)).unwrap();
    let scrolled = emulator.position().unwrap();

    // When
    emulator.text("x").unwrap();

    // Then
    let now = emulator.position().unwrap();
    assert_eq!((scrolled.offset + 3, now.offset + now.shown), (now.offset, now.total));
}

#[test]
fn given_words_when_pressing_twice_and_dragging_then_whole_words_are_selected_and_drawn() {
    // Given
    let mut emulator = emulator("one two three");
    let plain = emulator.frame().unwrap().rows[0].clone();

    // When
    emulator.select_from(cell(5, 0), Duration::from_millis(1000)).unwrap();
    emulator.end_selecting().unwrap();
    emulator.select_from(cell(5, 0), Duration::from_millis(1100)).unwrap();
    let word = emulator.selected_text().unwrap();
    emulator.select_to(cell(10, 0), false).unwrap();
    let words = emulator.selected_text().unwrap();

    // Then
    assert_eq!((word.as_deref(), words.as_deref()), (Some("two"), Some("two three")));
    let drawn = emulator.frame().unwrap().rows[0].clone();
    assert_eq!((plain.fills.len(), drawn.fills[0].0.clone()), (0, 4..13));
}

/// Lines that only the width of the window has broken belong together.
#[test]
fn given_line_longer_than_the_window_when_copying_then_it_is_one_line() {
    // Given
    let line = "0123456789".repeat(3);
    let mut emulator = emulator(&line);

    // When
    emulator.select_all().unwrap();

    // Then
    assert_eq!(emulator.selected_text().unwrap(), Some(line));
}
