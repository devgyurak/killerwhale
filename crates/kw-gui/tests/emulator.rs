//! What the window reads from a terminal, and what keys, pastes, and the mouse send to it.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::sync::Arc;
use std::time::Duration;

use kw_core::session::GridSize;
use kw_gui::emulator::{CellSize, Copied, Deeds, Emulator, Mark, Matches, Press, Scroll, Spot, UnsafePaste};
use kw_gui::ghostty::{BoldColor, Color, OptionAsAlt, Settings};
use kw_gui::links::Target;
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

#[rstest]
#[case::bright(BoldColor::Bright, "\x1b[1;31mx", Color(255, 0, 0))]
#[case::already_bright(BoldColor::Bright, "\x1b[1;91mx", Color(255, 0, 0))]
#[case::not_bold(BoldColor::Bright, "\x1b[31mx", Color(100, 0, 0))]
#[case::own_color(BoldColor::Color(Color(1, 2, 3)), "\x1b[1mx", Color(1, 2, 3))]
#[case::color_of_the_program(BoldColor::Color(Color(1, 2, 3)), "\x1b[1;31mx", Color(100, 0, 0))]
fn given_setting_for_bold_text_when_reading_then_only_that_has_the_color(
    #[case] bold: BoldColor,
    #[case] output: &str,
    #[case] expected: Color,
) {
    // Given
    let palette = [(1, Color(100, 0, 0)), (9, Color(255, 0, 0))].into();
    let settings = Settings { bold_color: Some(bold), palette, ..Settings::default() };
    let mut emulator = emulator_with(output, &settings);

    // When
    let frame = emulator.frame().unwrap().clone();

    // Then
    assert_eq!(frame.rows[0].runs[0].ink.color, expected);
}

#[rstest]
#[case::without_a_wish(None, Color(40, 40, 40))]
#[case::hard_to_read(Some(3.0), Color(255, 255, 255))]
#[case::easy_enough(Some(1.1), Color(40, 40, 40))]
fn given_least_contrast_when_reading_then_text_nobody_could_read_is_black_or_white(
    #[case] contrast: Option<f32>,
    #[case] expected: Color,
) {
    // Given
    let settings = Settings { background: Some(Color(0, 0, 0)), contrast, ..Settings::default() };
    let mut emulator = emulator_with("\x1b[38;2;40;40;40mx", &settings);

    // When
    let frame = emulator.frame().unwrap().clone();

    // Then
    assert_eq!(frame.rows[0].runs[0].ink.color, expected);
}

/// Looks through everything. The time is far more than it needs.
fn found(emulator: &mut Emulator, text: &str) -> Matches {
    emulator.seek(text).unwrap();
    assert!(emulator.look(Duration::from_secs(20)).unwrap());
    emulator.matches()
}

/// A full history loses many lines at once, how many depends on the system, and then grows again.
fn fill(emulator: &mut Emulator, rows: u64) {
    let is_filled = (0..50_000).any(|_| {
        emulator.feed(b"no\r\n");
        emulator.position().unwrap().total >= rows
    });
    assert!(is_filled, "the history never had {rows} rows again");
}

fn mark(row: u16, columns: std::ops::Range<u16>, is_chosen: bool) -> Mark {
    Mark { cells: (row, columns), is_chosen }
}

#[test]
fn given_text_that_was_scrolled_away_when_stepping_to_older_matches_then_each_one_is_shown() {
    // Given
    let mut emulator = emulator("a fox\r\n1\r\n2\r\n3\r\n4\r\n5\r\nthe Fox\r\n6");

    // When
    let all = found(&mut emulator, "fox");
    let unchosen = emulator.marks().unwrap();
    emulator.step(true).unwrap();
    let newest = (emulator.matches().chosen, emulator.marks().unwrap());
    emulator.step(true).unwrap();
    let oldest = (emulator.matches().chosen, emulator.marks().unwrap());

    // Then
    assert_eq!((all.count, unchosen), (2, vec![mark(2, 4..7, false)]));
    assert_eq!(newest, (Some(0), vec![mark(2, 4..7, true)]));
    assert_eq!((oldest.0, oldest.1.len(), oldest.1[0].cells.1.clone()), (Some(1), 1, 2..5));
}

#[rstest]
#[case::at_the_end_of_a_match("\u{ac00}\u{b098} fox", "\u{b098}", 2..4)]
#[case::between_others("ab\u{ac00}\u{b098}cd", "\u{ac00}\u{b098}", 2..6)]
#[case::only_at_the_beginning("\u{ac00}b c", "\u{ac00}b", 0..3)]
fn given_wide_letters_when_looking_for_them_then_the_mark_covers_all_of_them(
    #[case] output: &str,
    #[case] text: &str,
    #[case] columns: std::ops::Range<u16>,
) {
    // Given
    let mut emulator = emulator(output);

    // When
    found(&mut emulator, text);

    // Then
    assert_eq!(emulator.marks().unwrap(), [mark(0, columns, false)]);
}

#[test]
fn given_letter_that_is_everywhere_when_looking_for_it_then_the_search_gives_up_until_the_text_is_another_one() {
    // Given
    let mut emulator = emulator(&format!("{}fox", "e".repeat(60_000)));

    // When
    let all = found(&mut emulator, "e");
    let marks = emulator.marks().unwrap();
    let longer = found(&mut emulator, "fox");
    found(&mut emulator, "e");
    emulator.feed(b"\x1b[2J\x1b[3J\x1b[Hone more");
    let is_through = emulator.look(Duration::from_secs(20)).unwrap();

    // Then
    assert_eq!((all, marks), (Matches { count: 50_000, chosen: None }, Vec::new()));
    assert_eq!((longer.count, is_through, emulator.matches().count), (1, true, 2));
}

#[test]
fn given_search_that_gave_up_when_what_it_found_has_left_the_full_history_then_it_looks_again() {
    // Given
    let mut emulator = emulator(&"e".repeat(2_000_000));
    let many = found(&mut emulator, "e").count;
    let rows = emulator.position().unwrap().total;

    // When
    emulator.feed("no\r\n".repeat(55_000).as_bytes());
    fill(&mut emulator, rows);
    emulator.feed(b"one");
    let is_shorter = emulator.position().unwrap().total < rows;
    emulator.look(Duration::from_secs(20)).unwrap();

    // Then
    assert_eq!((many, is_shorter, emulator.matches().count), (50_000, false, 1));
}

#[test]
fn given_open_search_when_more_output_comes_then_it_is_found_too_and_closing_forgets_all() {
    // Given
    let mut emulator = emulator("one\r\n");
    let before = found(&mut emulator, "one").count;

    // When
    emulator.feed(b"one more\r\n");
    emulator.look(Duration::from_secs(20)).unwrap();
    let after = emulator.matches().count;
    emulator.stop_seeking();

    // Then
    assert_eq!((before, after), (1, 2));
    assert_eq!((emulator.matches(), emulator.marks().unwrap()), (Matches::default(), Vec::new()));
}

#[test]
fn given_address_over_two_rows_when_pointing_at_its_end_then_the_whole_is_the_link() {
    // Given
    let emulator = emulator("see https://example.com/a/long/way ok");

    // When
    let link = emulator.link_at(cell(3, 1)).unwrap().unwrap();

    // Then
    assert_eq!(link.target, Target::Web("https://example.com/a/long/way".to_owned()));
    assert_eq!(link.places, [(0, 4..20), (1, 0..14)]);
}

#[test]
fn given_text_the_program_has_linked_when_pointing_at_it_then_its_address_counts_and_not_the_text() {
    // Given
    let emulator = emulator("\x1b]8;;https://example.com/real\x1b\\click here\x1b]8;;\x1b\\ now");

    // When
    let (inside, beside) = (emulator.link_at(cell(2, 0)).unwrap().unwrap(), emulator.link_at(cell(12, 0)).unwrap());

    // Then
    assert_eq!((inside.target, inside.places), (Target::Web("https://example.com/real".to_owned()), vec![(0, 0..10)]));
    assert_eq!(beside, None);
}

#[rstest]
#[case::script("javascript:alert(1)")]
#[case::program("x-apple.systempreferences:com.apple.preference")]
fn given_linked_text_with_an_address_that_starts_programs_when_pointing_at_it_then_there_is_no_link(
    #[case] address: &str,
) {
    // Given
    let emulator = emulator(&format!("\x1b]8;;{address}\x1b\\click\x1b]8;;\x1b\\"));

    // When
    let link = emulator.link_at(cell(2, 0)).unwrap();

    // Then
    assert_eq!(link, None);
}

#[test]
fn given_older_output_when_going_by_screens_then_one_row_stays_and_the_ends_are_ends() {
    // Given
    let mut emulator = emulator("0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9");
    let mut goes = |to: Scroll| {
        emulator.scroll(to).unwrap();
        emulator.position().unwrap().offset
    };

    // When
    let places = [goes(Scroll::Pages(-1)), goes(Scroll::Top), goes(Scroll::Pages(1)), goes(Scroll::Bottom)];

    // Then
    assert_eq!(places, [3, 0, 3, 6]);
}

#[test]
fn given_shell_that_tells_its_prompts_when_jumping_then_the_command_before_is_on_top() {
    // Given
    let prompt = "\x1b]133;A\x07$ ";
    let mut emulator = emulator(&format!("{prompt}one\r\na\r\nb\r\nc\r\n{prompt}two\r\nd\r\ne\r\nf\r\ng\r\nh"));

    // When
    emulator.scroll(Scroll::Prompts(-1)).unwrap();
    let first = emulator.frame().unwrap().rows[0].runs.last().unwrap().text.clone();

    // Then
    assert!(first.ends_with("two"), "{first}");
}

fn copied(text: &str, is_primary: bool) -> Deeds {
    Deeds { rang: false, copied: Some(Copied { text: text.to_owned(), is_primary }) }
}

#[rstest]
#[case::clipboard("\x1b]52;c;aGkg7JWI\x07", copied("hi \u{c548}", false))]
#[case::middle_button("\x1b]52;p;aGk=\x1b\\", copied("hi", true))]
#[case::question_what_it_holds("\x1b]52;c;?\x07", Deeds::default())]
#[case::nothing("\x1b]52;c;\x07", Deeds::default())]
#[case::not_text("\x1b]52;c;//79\x07", Deeds::default())]
#[case::bell("a\x07b", Deeds { rang: true, copied: None })]
#[case::copy_with_hidden_signs("\x1b]52;c;YQAbWzIwMX4IYgpj\x07", copied("a[201~b\nc", false))]
#[case::copy_of_nothing_that_shows("\x1b]52;c;AAgb\x07", Deeds::default())]
#[case::end_of_a_title("\x1b]2;name\x07", Deeds::default())]
fn given_program_when_it_rings_or_copies_then_it_is_told_once(#[case] output: &str, #[case] expected: Deeds) {
    // Given
    let mut emulator = emulator("");

    // When
    let told = [emulator.feed(output.as_bytes()), emulator.feed(b"more")];

    // Then
    assert_eq!(told, [expected, Deeds::default()]);
}

#[test]
fn given_program_that_copies_far_too_much_when_it_does_then_nothing_is_told() {
    // Given
    let mut emulator = emulator("");
    let output = format!("\x1b]52;c;{}\x07", "YWFh".repeat(1_400_000));

    // When
    let told = emulator.feed(output.as_bytes());

    // Then
    assert_eq!(told, Deeds::default());
}

#[test]
fn given_user_who_keeps_programs_from_copying_when_one_does_then_nothing_is_told() {
    // Given
    let settings = Settings { keeps_clipboard: Some(true), ..Settings::default() };
    let mut emulator = emulator_with("", &settings);

    // When
    let told = emulator.feed(b"\x1b]52;c;aGk=\x07");

    // Then
    assert_eq!(told, Deeds::default());
}
