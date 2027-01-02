//! A terminal in a window: what is drawn, and where keys go.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AppContext, Entity, ExternalPaths, HeadlessAppContext, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, WindowHandle, point, px, size,
};
use kw_gui::ghostty::{Color, CopyOnSelect, CursorShape, Settings};
use kw_gui::keys::{Shortcut, shortcut};
use kw_gui::links::Target;
use kw_gui::terminal::{Find, TerminalSignal, TerminalView};
use rstest::rstest;
use support::{Sent, application, emulator, shot};

fn open(cx: &mut HeadlessAppContext, output: &str, settings: &Settings, sent: &Sent) -> WindowHandle<TerminalView> {
    let (emulator, settings, sent) = (emulator(output, settings), settings.clone(), sent.clone());
    let window = cx.open_window(size(px(520.0), px(240.0)), move |window, cx| {
        let view: Entity<TerminalView> = cx.new(|cx| TerminalView::new(emulator, &settings, sent, cx));
        window.focus(&gpui::Focusable::focus_handle(view.read(cx), cx), cx);
        view
    });
    let window = window.unwrap();
    cx.run_until_parked();
    window
}

fn type_keys(cx: &mut HeadlessAppContext, window: WindowHandle<TerminalView>, keys: &[(&'static str, Option<&str>)]) {
    for (key, typed) in keys {
        let keystroke = Keystroke { key_char: typed.map(str::to_owned), ..Keystroke::parse(key).unwrap() };
        cx.update_window(window.into(), |_, window, cx| window.dispatch_keystroke(keystroke, cx)).unwrap();
        cx.run_until_parked();
    }
}

#[test]
fn given_output_with_colors_when_drawing_then_the_picture_has_them() {
    // Given
    let mut cx = application();
    let settings = Settings {
        background: Some(Color(16, 16, 24)),
        cursor_shape: Some(CursorShape::Block),
        cursor: Some(Color(255, 120, 0)),
        ..Settings::default()
    };
    let output = "\x1b[1mbold\x1b[0m \x1b[3mitalic\x1b[0m \x1b[4munder\x1b[0m \x1b[4:3mcurly\x1b[0m \x1b[9mstruck\x1b[0m \
                  \x1b[2mfaint\x1b[0m\r\n\x1b[31mred \x1b[42;30m on green \x1b[0m \x1b[7minverse\x1b[0m\r\n\
                  \u{d55c}\u{ae00} \u{4e2d}\u{6587} e\u{301} -> == \u{1f433}|\r\n\
                  \u{250c}\u{2500}\u{2500}\u{2510}\u{2588}\u{2584}\u{2591}\r\n\u{2502}ab\u{2502}\r\n\u{2514}\u{2500}\u{2500}\u{2518}\r\n$ ";

    // When
    let window = open(&mut cx, output, &settings, &Sent::default());
    let picture = shot(&mut cx, window.into(), "terminal");

    // Then
    let last = picture.get_pixel(picture.width() - 1, picture.height() - 1);
    let has = |wanted: [u8; 3]| picture.pixels().any(|pixel| pixel.0[..3] == wanted);
    assert_eq!(last.0, [16, 16, 24, 255]);
    assert!(has([255, 120, 0]), "no cursor");
}

/// Columns of pixels with something in them, next to each other.
fn drawn(picture: &image::RgbaImage) -> Vec<Range<u32>> {
    let ground = *picture.get_pixel(picture.width() - 1, picture.height() - 1);
    let mut found: Vec<Range<u32>> = Vec::new();
    for x in (0..picture.width()).filter(|x| (0..picture.height()).any(|y| *picture.get_pixel(*x, y) != ground)) {
        match found.last_mut() {
            Some(last) if last.end == x => last.end = x + 1,
            _ => found.push(x..x + 1),
        }
    }
    found
}

/// With a font that calls every letter one cell wide, as "Nerd Font Mono" ones do.
fn draw_narrow(output: &str, composing: Option<&'static str>) -> Vec<Range<u32>> {
    let mut cx = application();
    let font = include_bytes!("fixtures/narrow.ttf");
    cx.update(|cx| cx.text_system().add_fonts(vec![font.as_slice().into()])).unwrap();
    let settings = Settings { font_families: vec!["Killerwhale Narrow Test".to_owned()], ..Settings::default() };
    let window = open(&mut cx, output, &settings, &Sent::default());
    if let Some(text) = composing {
        compose(&mut cx, window, text, false);
    }
    drawn(&shot(&mut cx, window.into(), "terminal-narrow"))
}

#[test]
fn given_font_that_calls_korean_letters_narrow_when_drawing_them_then_each_one_has_two_cells() {
    // Given
    let korean = "\x1b[?25l\u{ac00}\u{b098}\u{ac00}";

    // When
    let letters = draw_narrow(korean, None);

    // Then
    let starts = |found: &[Range<u32>]| found.iter().map(|range| range.start).collect::<Vec<_>>();
    assert_eq!(letters.len(), 3, "{letters:?}");
    // Each color is drawn by itself, at its own cell.
    let alone = draw_narrow("\x1b[?25l\x1b[31mM\x1b[3GM\x1b[32m\x1b[3GM\x1b[33m\x1b[5GM", None);
    assert_eq!(starts(&letters), starts(&alone));
}

#[rstest]
#[case::underlined("\x1b[?25l\x1b[4m\u{ac00}\u{b098}", "\x1b[?25l\x1b[4mMMMM", None, None)]
#[case::struck("\x1b[?25l\x1b[9m\u{ac00}\u{b098}", "\x1b[?25l\x1b[9mMMMM", None, None)]
#[case::composing("", "", Some("\u{ac00}\u{b098}"), Some("MMMM"))]
fn given_font_that_calls_korean_letters_narrow_when_they_have_a_line_then_it_is_as_long_as_their_cells(
    #[case] korean: &str,
    #[case] latin: &str,
    #[case] composing_korean: Option<&'static str>,
    #[case] composing_latin: Option<&'static str>,
) {
    // Given
    let expected = draw_narrow(latin, composing_latin);

    // When
    let line = draw_narrow(korean, composing_korean);

    // Then
    assert_eq!(expected.len(), 1, "{expected:?}");
    assert_eq!(line, expected);
}

/// Nobody puts the letters of files into cells, so they would be drawn on top of each other.
#[test]
fn given_font_that_calls_korean_letters_narrow_when_choosing_one_for_files_then_it_is_another() {
    // Given
    let mut cx = application();
    let narrow = include_bytes!("fixtures/narrow.ttf");
    cx.update(|cx| cx.text_system().add_fonts(vec![narrow.as_slice().into()])).unwrap();
    let settings = Settings { font_families: vec!["Killerwhale Narrow Test".to_owned()], ..Settings::default() };

    // When
    let font = cx.update(|cx| kw_gui::terminal::font(&settings, cx));

    // Then
    let fallbacks = font.fallbacks.unwrap();
    assert_ne!(font.family, "Killerwhale Narrow Test");
    assert!(!fallbacks.fallback_list().contains(&"Killerwhale Narrow Test".to_owned()), "{fallbacks:?}");
}

#[test]
fn given_window_when_it_opens_then_the_size_that_fits_is_asked_for_once() {
    // Given
    let mut cx = application();
    let sent = Sent::default();

    // When
    let window = open(&mut cx, "", &Settings::default(), &sent);
    cx.update_window(window.into(), |_, window, _| window.refresh()).unwrap();
    cx.run_until_parked();

    // Then
    let sizes = sent.sizes.borrow().clone();
    assert_eq!(sizes.len(), 1, "{sizes:?}");
    assert!((40..80).contains(&sizes[0].cols) && (10..20).contains(&sizes[0].rows), "{sizes:?}");
}

#[rstest]
#[case::text(&[("l", Some("l")), ("s", Some("s")), ("enter", Some("\n"))], "ls\r")]
#[case::keys_of_a_program(&[("ctrl-c", None), ("escape", None), ("up", None), ("tab", None)], "\x03\x1b\x1b[A\t")]
#[case::other_alphabet(&[("a", Some("\u{444}"))], "\u{444}")]
fn given_focused_terminal_when_typing_then_the_program_gets_it_once(
    #[case] keys: &[(&'static str, Option<&str>)],
    #[case] expected: &str,
) {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "", &Settings::default(), &sent);

    // When
    type_keys(&mut cx, window, keys);

    // Then
    assert_eq!(sent.text(), expected);
}

/// What an input method does while somebody writes a word, and when it is done.
fn compose(cx: &mut HeadlessAppContext, window: WindowHandle<TerminalView>, text: &'static str, is_done: bool) {
    let change = |view: &mut TerminalView, window: &mut gpui::Window, cx: &mut gpui::Context<TerminalView>| {
        if is_done {
            gpui::EntityInputHandler::replace_text_in_range(view, None, text, window, cx);
        } else {
            gpui::EntityInputHandler::replace_and_mark_text_in_range(view, None, text, None, window, cx);
        }
    };
    cx.update_window(window.into(), |view, window, cx| {
        view.downcast::<TerminalView>().unwrap().update(cx, |view, cx| change(view, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
}

/// Text, and what it replaces, as the input method hands them over.
type Written = (&'static str, Option<(usize, usize)>);

fn insert(cx: &mut HeadlessAppContext, window: WindowHandle<TerminalView>, written: &[Written]) {
    for (text, range) in written {
        let range = range.map(|(start, end)| start..end);
        cx.update_window(window.into(), |view, window, cx| {
            view.downcast::<TerminalView>().unwrap().update(cx, |view, cx| {
                gpui::EntityInputHandler::replace_text_in_range(view, range, text, window, cx);
            });
        })
        .unwrap();
    }
    cx.run_until_parked();
}

/// The one of macOS does not always mark a syllable, for example after the user has switched from English.
#[rstest]
#[case::replaced(&[("a", None), ("ㄱ", None), ("가", Some((1, 2))), ("각", Some((1, 2)))], "a각")]
#[case::next_syllable(&[("ㄱ", None), ("각", Some((0, 1))), ("가", Some((0, 1))), ("가", None)], "가가")]
#[case::letter_by_letter(&[("a", None), ("ㄱ", None), ("ㅏ", None), ("ㄱ", None), ("ㅅ", None), ("ㅏ", None)], "a각사")]
#[case::then_a_space(&[("ㄱ", None), ("ㅏ", None), (" ", None), ("b", None)], "가 b")]
#[case::accent_of_a_sent_letter(&[("e", None), ("\u{e9}", Some((0, 1)))], "e\u{7f}\u{e9}")]
fn given_input_method_that_marks_nothing_when_writing_then_whole_syllables_are_sent(
    #[case] written: &[Written],
    #[case] expected: &str,
) {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "$ ", &Settings::default(), &sent);

    // When
    insert(&mut cx, window, written);
    type_keys(&mut cx, window, &[("enter", None)]);

    // Then
    assert_eq!(sent.text(), format!("{expected}\r"));
}

#[test]
fn given_long_text_without_other_keys_when_replacing_a_letter_then_its_place_is_still_known() {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "$ ", &Settings::default(), &sent);
    let long: &'static str = "x".repeat(5000).leak();

    // When
    insert(&mut cx, window, &[(long, None), ("\u{ac00}", None), ("\u{ac04}", Some((5000, 5001)))]);
    type_keys(&mut cx, window, &[("enter", None)]);
    insert(&mut cx, window, &[("\u{b098}", None), ("\u{b09c}", Some((5001, 5002)))]);
    type_keys(&mut cx, window, &[("enter", None)]);

    // Then
    assert_eq!(sent.text()[5000..], *"\u{ac04}\r\u{b09c}\r");
}

#[test]
fn given_sent_text_when_a_letter_in_the_middle_is_written_anew_then_what_follows_it_stays() {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "$ ", &Settings::default(), &sent);
    insert(&mut cx, window, &[("abc", None)]);
    let mark = |view: &mut TerminalView, window: &mut gpui::Window, cx: &mut gpui::Context<TerminalView>| {
        gpui::EntityInputHandler::replace_and_mark_text_in_range(view, Some(0..1), "X", None, window, cx);
        gpui::EntityInputHandler::marked_text_range(view, window, cx)
    };

    // When
    let marked = cx
        .update_window(window.into(), |view, window, cx| {
            view.downcast::<TerminalView>().unwrap().update(cx, |view, cx| mark(view, window, cx))
        })
        .unwrap();
    compose(&mut cx, window, "Y", true);

    // Then
    assert_eq!((marked, sent.text()), (Some(0..1), "abc\u{7f}\u{7f}\u{7f}Ybc".to_owned()));
}

fn leaves(_: &mut TerminalView, window: &mut gpui::Window, cx: &mut gpui::Context<TerminalView>) {
    window.blur(cx);
}

fn pastes(view: &mut TerminalView, _: &mut gpui::Window, cx: &mut gpui::Context<TerminalView>) {
    view.paste("x", false, cx);
}

fn goes_up(_: &mut TerminalView, window: &mut gpui::Window, cx: &mut gpui::Context<TerminalView>) {
    window.defer(cx, |window, cx| {
        window.dispatch_keystroke(Keystroke::parse("up").unwrap(), cx);
    });
}

type Does = fn(&mut TerminalView, &mut gpui::Window, &mut gpui::Context<TerminalView>);

#[rstest]
#[case::keyboard_goes_away(leaves, "\u{ac00}")]
#[case::pasting(pastes, "\u{ac00}x")]
#[case::key_of_a_program(goes_up, "\u{ac00}\u{1b}[A")]
fn given_open_syllable_when_doing_something_else_then_it_is_sent_before(#[case] does: Does, #[case] expected: &str) {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "$ ", &Settings::default(), &sent);
    // It exists only in this test. The toolkit tells about the keyboard only in the one in front.
    cx.update_window(window.into(), |_, window, _| window.activate_window()).unwrap();
    cx.run_until_parked();
    insert(&mut cx, window, &[("\u{3131}", None), ("\u{314f}", None)]);
    let before = sent.text();

    // When
    cx.update_window(window.into(), |view, window, cx| {
        view.downcast::<TerminalView>().unwrap().update(cx, |view, cx| does(view, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, _| window.refresh()).unwrap();
    cx.run_until_parked();

    // Then
    assert_eq!((before, sent.text()), (String::new(), expected.to_owned()));
}

#[test]
fn given_program_that_wants_every_key_when_writing_korean_then_syllables_are_sent() {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "\x1b[>8u", &Settings::default(), &sent);

    // When
    type_keys(&mut cx, window, &[("r", Some("ㄱ")), ("k", Some("ㅏ")), ("r", Some("ㄱ")), ("left", None)]);

    // Then
    assert_eq!(sent.text(), "각\x1b[D");
}

#[test]
fn given_open_syllable_when_erasing_then_only_its_last_letter_goes() {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "$ ", &Settings::default(), &sent);
    insert(&mut cx, window, &[("ㄱ", None), ("ㅏ", None), ("ㄱ", None)]);

    // When
    type_keys(&mut cx, window, &[("backspace", None), ("enter", None)]);

    // Then
    assert_eq!(sent.text(), "가\r");
}

/// The program must not see syllables that are not finished.
#[test]
fn given_syllable_that_is_being_composed_when_it_is_finished_then_only_the_whole_one_is_sent() {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "$ ", &Settings::default(), &sent);

    // When
    compose(&mut cx, window, "\u{3147}", false);
    compose(&mut cx, window, "\u{c544}", false);
    // The input method uses this one to move inside the word.
    type_keys(&mut cx, window, &[("left", None)]);
    let during = sent.text();
    shot(&mut cx, window.into(), "composing");
    compose(&mut cx, window, "\u{c548}", true);

    // Then
    assert_eq!((during.as_str(), sent.text().as_str()), ("", "\u{c548}"));
}

/// Rows of pixels in the first cell and what is beside it.
fn ink(picture: &image::RgbaImage, columns: Range<u32>, rows: Range<u32>) -> usize {
    let ground = *picture.get_pixel(picture.width() - 1, picture.height() - 1);
    rows.flat_map(|y| columns.clone().map(move |x| (x, y)))
        .filter(|(x, y)| *picture.get_pixel(*x, *y) != ground)
        .count()
}

/// Without room around the text, and in black on white.
fn sharp() -> Settings {
    Settings {
        background: Some(Color(255, 255, 255)),
        foreground: Some(Color(0, 0, 0)),
        padding_x: Some(0.0),
        padding_y: Some(0.0),
        ..Settings::default()
    }
}

#[test]
fn given_lines_and_blocks_when_drawing_them_then_nothing_is_open_between_the_cells() {
    // Given
    let mut cx = application();
    let output = "\x1b[?25l\u{2588}\u{2588}\r\n\u{2588}\u{2588}\r\n\u{2588}\u{2588}";

    // When
    let window = open(&mut cx, output, &sharp(), &Sent::default());
    let picture = shot(&mut cx, window.into(), "terminal-blocks");

    // Then
    let (columns, rows) = (drawn(&picture), drawn(&image::imageops::rotate90(&picture)));
    assert_eq!((columns.len(), rows.len()), (1, 1), "{columns:?} {rows:?}");
    let (width, height) = (columns[0].end, rows[0].end - rows[0].start);
    assert_eq!(ink(&picture, 0..width, 0..height), (width * height) as usize);
}

#[test]
fn given_every_kind_of_drawn_character_when_drawing_then_the_picture_has_them() {
    // Given
    let mut cx = application();
    let output = "\u{250c}\u{2500}\u{252c}\u{2500}\u{2510} \u{256d}\u{2500}\u{2500}\u{256e} \u{2554}\u{2550}\u{2566}\u{2557} \u{250f}\u{2501}\u{2533}\u{2513}\r\n\
                  \u{2502} \u{2502} \u{2502} \u{2502}  \u{2502} \u{2551} \u{2551}\u{2551} \u{2503} \u{2503}\u{2503}\r\n\
                  \u{251c}\u{2500}\u{253c}\u{2500}\u{2524} \u{2570}\u{2500}\u{2500}\u{256f} \u{255a}\u{2550}\u{2569}\u{255d} \u{2517}\u{2501}\u{253b}\u{251b}\r\n\
                  \u{2581}\u{2582}\u{2583}\u{2584}\u{2585}\u{2586}\u{2587}\u{2588} \u{258f}\u{258e}\u{258d}\u{258c}\u{258b}\u{258a}\u{2589} \u{2591}\u{2592}\u{2593} \u{2596}\u{2597}\u{2598}\u{259a}\r\n\
                  \u{2801}\u{2807}\u{283f}\u{28ff} \u{2571}\u{2572}\u{2573} \u{e0b0}\u{e0b1}\u{e0b2}\u{e0b3} \u{e0b4}\u{e0b6} \u{2504}\u{2508}\u{254c}\r\n\
                  \x1b[4mone\x1b[0m \x1b[4:2mtwo\x1b[0m \x1b[4:3mcurly\x1b[0m \x1b[4:4mdotted\x1b[0m \x1b[4:5mdashed\x1b[0m \x1b[53mover\x1b[0m \x1b[9mstruck\x1b[0m";

    // When
    let window = open(&mut cx, output, &sharp(), &Sent::default());
    let picture = shot(&mut cx, window.into(), "terminal-drawn");

    // Then
    assert!(ink(&picture, 0..picture.width(), 0..picture.height()) > 2_000);
}

/// How many pixels a blinking cursor has now, and after each of two more waits of 600 ms.
fn blinks(output: &str) -> [usize; 3] {
    let mut cx = application();
    let window = open(&mut cx, output, &sharp(), &Sent::default());
    cx.update_window(window.into(), |_, window, _| window.activate_window()).unwrap();
    cx.run_until_parked();
    let mut look = |wait: u64| {
        cx.advance_clock(std::time::Duration::from_millis(wait));
        cx.run_until_parked();
        let picture = shot(&mut cx, window.into(), "terminal-blink");
        ink(&picture, 0..picture.width(), 0..picture.height())
    };
    [look(0), look(601), look(600)]
}

#[test]
fn given_cursor_that_blinks_when_time_goes_by_then_it_comes_and_goes() {
    // Given
    let block = "\x1b[1 q";

    // When
    let [first, second, third] = blinks(block);

    // Then
    assert!(first > 50, "{first}");
    assert_eq!((second, third), (0, first));
}

#[test]
fn given_steady_cursor_when_time_goes_by_then_it_stays() {
    // Given
    let block = "\x1b[2 q";

    // When
    let [first, second, third] = blinks(block);

    // Then
    assert!(first > 50, "{first}");
    assert_eq!((second, third), (first, first));
}

fn mouse(cx: &mut HeadlessAppContext, window: WindowHandle<TerminalView>, event: PlatformInput) {
    cx.update_window(window.into(), |_, window, cx| window.dispatch_event(event, cx)).unwrap();
    cx.run_until_parked();
}

fn moves(x: f32, y: f32, modifiers: Modifiers, pressed_button: Option<MouseButton>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent { position: point(px(x), px(y)), pressed_button, modifiers })
}

fn down(x: f32, y: f32, modifiers: Modifiers) -> PlatformInput {
    let (button, position) = (MouseButton::Left, point(px(x), px(y)));
    PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false })
}

fn up(x: f32, y: f32) -> PlatformInput {
    let (button, position) = (MouseButton::Left, point(px(x), px(y)));
    PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers: Modifiers::default(), click_count: 1 })
}

fn held(mac: &'static str, other: &'static str) -> Modifiers {
    Keystroke::parse(if cfg!(target_os = "macos") { mac } else { other }).unwrap().modifiers
}

fn address(signal: &TerminalSignal) -> Option<String> {
    match signal {
        TerminalSignal::Open(Target::Web(address)) => Some(address.clone()),
        _ => None,
    }
}

fn unsafe_paste(signal: &TerminalSignal) -> Option<String> {
    match signal {
        TerminalSignal::UnsafePaste(text) => Some(text.clone()),
        _ => None,
    }
}

#[rstest]
#[case::with_the_key("cmd-a", "ctrl-a", &["https://example.com/a"])]
#[case::without("a", "a", &[])]
fn given_address_in_the_output_when_clicking_it_then_it_opens_only_with_the_key(
    #[case] mac: &'static str,
    #[case] other: &'static str,
    #[case] expected: &[&str],
) {
    // Given
    let mut cx = application();
    let window = open(&mut cx, "go to https://example.com/a now", &sharp(), &Sent::default());
    let opened = Rc::new(RefCell::new(Vec::new()));
    let (view, heard) = (window.entity(&cx).unwrap(), opened.clone());
    let _listens = cx.update(|cx| {
        cx.subscribe(&view, move |_, signal, _| {
            heard.borrow_mut().extend(address(signal));
        })
    });

    let held = held(mac, other);

    // When
    mouse(&mut cx, window, moves(90.0, 8.0, held, None));
    mouse(&mut cx, window, down(90.0, 8.0, held));
    mouse(&mut cx, window, up(90.0, 8.0));

    // Then
    assert_eq!(*opened.borrow(), expected);
}

#[test]
fn given_link_that_the_program_replaces_when_clicking_it_then_the_new_one_is_shown_before_it_opens() {
    // Given
    let mut cx = application();
    let link = |to: &str| format!("\x1b[H\x1b]8;;https://{to}.example\x07click here now\x1b]8;;\x07");
    let window = open(&mut cx, &link("good"), &sharp(), &Sent::default());
    let opened = Rc::new(RefCell::new(Vec::new()));
    let (view, heard) = (window.entity(&cx).unwrap(), opened.clone());
    let _listens = cx.update(|cx| {
        cx.subscribe(&view, move |_, signal, _| {
            heard.borrow_mut().extend(address(signal));
        })
    });
    let held = held("cmd-a", "ctrl-a");
    mouse(&mut cx, window, moves(40.0, 8.0, held, None));
    let before = shot(&mut cx, window.into(), "terminal-link-before");

    // When
    window.update(&mut cx, |view, _, cx| view.feed(link("evil").as_bytes(), cx)).unwrap();
    let after = shot(&mut cx, window.into(), "terminal-link-after");
    let at_once = |window: &mut gpui::Window, cx: &mut gpui::App| {
        view.update(cx, |view, cx| view.feed(link("worse").as_bytes(), cx));
        window.dispatch_event(down(40.0, 8.0, held), cx);
    };
    cx.update_window(window.into(), |_, window, cx| at_once(window, cx)).unwrap();
    cx.run_until_parked();
    shot(&mut cx, window.into(), "terminal-link-shown");
    let first = opened.borrow().len();
    mouse(&mut cx, window, down(40.0, 8.0, held));

    // Then
    assert!(before != after);
    assert_eq!((first, opened.borrow().as_slice()), (0, ["https://worse.example".to_owned()].as_slice()));
}

fn numbers(count: usize) -> String {
    (0..count).map(|number| format!("line {number}\r\n")).collect()
}

fn offset(cx: &mut HeadlessAppContext, window: WindowHandle<TerminalView>) -> u64 {
    window.update(cx, |view, _, _| view.emulator().position().unwrap().offset).unwrap()
}

#[test]
fn given_older_output_when_pulling_the_bar_to_the_top_then_the_oldest_is_shown() {
    // Given
    let mut cx = application();
    let window = open(&mut cx, &numbers(100), &sharp(), &Sent::default());
    let before = offset(&mut cx, window);

    // When
    mouse(&mut cx, window, moves(516.0, 230.0, Modifiers::default(), None));
    mouse(&mut cx, window, down(516.0, 230.0, Modifiers::default()));
    mouse(&mut cx, window, moves(500.0, 100.0, Modifiers::default(), Some(MouseButton::Left)));
    shot(&mut cx, window.into(), "terminal-bar");
    let between = offset(&mut cx, window);
    mouse(&mut cx, window, moves(500.0, -50.0, Modifiers::default(), Some(MouseButton::Left)));
    mouse(&mut cx, window, up(500.0, -50.0));

    // Then
    assert!(before > 80 && (20..70).contains(&between), "{before} {between}");
    assert_eq!(offset(&mut cx, window), 0);
}

#[test]
fn given_selection_when_the_pointer_is_held_above_then_older_lines_go_by_until_it_is_released() {
    // Given
    let mut cx = application();
    let window = open(&mut cx, &numbers(100), &sharp(), &Sent::default());
    let before = offset(&mut cx, window);
    mouse(&mut cx, window, down(60.0, 100.0, Modifiers::default()));
    mouse(&mut cx, window, moves(60.0, -5.0, Modifiers::default(), Some(MouseButton::Left)));

    // When
    cx.advance_clock(std::time::Duration::from_millis(41));
    cx.run_until_parked();
    let passed = offset(&mut cx, window);
    mouse(&mut cx, window, up(60.0, -5.0));
    cx.advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();

    // Then
    assert!(passed < before, "{passed} {before}");
    assert_eq!(offset(&mut cx, window), passed);
}

/// Behind it is no terminal that could be meant.
#[test]
fn given_view_that_only_shows_when_typing_pasting_and_dropping_then_nothing_is_sent() {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let (settings, wire) = (Settings::default(), sent.clone());
    let shown = emulator("one", &settings);
    let window = cx.open_window(size(px(520.0), px(240.0)), move |window, cx| {
        let view: Entity<TerminalView> = cx.new(|cx| TerminalView::new(shown, &settings, wire, cx).read_only());
        window.focus(&gpui::Focusable::focus_handle(view.read(cx), cx), cx);
        view
    });
    let window = window.unwrap();
    cx.run_until_parked();

    // When
    type_keys(&mut cx, window, &[("x", Some("x")), ("enter", None), ("up", None), ("ctrl-c", None)]);
    compose(&mut cx, window, "\u{ac00}", true);
    let files = ExternalPaths(["/a".into()].into_iter().collect());
    window.update(&mut cx, |view, _, cx| view.paste("y", true, cx)).unwrap();
    window.update(&mut cx, |view, window, cx| view.drop_files(&files, window, cx)).unwrap();
    cx.run_until_parked();

    // Then
    assert_eq!(sent.text(), "");
}

#[test]
fn given_names_with_blanks_and_signs_when_files_are_dropped_then_a_shell_reads_each_as_one_word() {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "", &Settings::default(), &sent);
    let files = ["/a b/it's.txt", "/$(ls)", "/plain-1.rs", "/\u{ac00}"].map(std::path::PathBuf::from);

    // When
    let files = ExternalPaths(files.into_iter().collect());
    window.update(&mut cx, |view, window, cx| view.drop_files(&files, window, cx)).unwrap();

    // Then
    assert_eq!(sent.text(), "/a\\ b/it\\'s.txt /\\$\\(ls\\) /plain-1.rs /\u{ac00}");
}

#[test]
fn given_name_with_a_line_break_when_it_is_dropped_then_the_user_is_asked_before_a_shell_gets_it() {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, "\x1b[?2004h", &Settings::default(), &sent);
    let asked = Rc::new(RefCell::new(Vec::new()));
    let (view, heard) = (window.entity(&cx).unwrap(), asked.clone());
    let _listens = cx.update(|cx| {
        cx.subscribe(&view, move |_, signal, _| {
            heard.borrow_mut().extend(unsafe_paste(signal));
        })
    });

    // When
    let files = ExternalPaths(["/a.txt", "/x\nrm\t-rf'"].map(std::path::PathBuf::from).into_iter().collect());
    window.update(&mut cx, |view, window, cx| view.drop_files(&files, window, cx)).unwrap();
    cx.run_until_parked();

    // Then
    assert_eq!(
        (sent.text(), asked.borrow().as_slice()),
        (String::new(), ["/a.txt $'/x\\012rm\\011-rf\\''".to_owned()].as_slice())
    );
}

#[rstest]
#[case::start_of_line("cmd-left", "\x01")]
#[case::end_of_line("cmd-right", "\x05")]
#[case::erase_line("cmd-backspace", "\x15")]
#[case::word_back("alt-left", "\x1bb")]
#[case::word_forward("alt-right", "\x1bf")]
#[case::only_scrolls("cmd-home", "")]
#[case::with_more_keys("cmd-shift-left", "")]
fn given_keys_of_text_fields_on_macos_when_pressing_them_then_a_shell_gets_its_own(
    #[case] key: &'static str,
    #[case] expected: &str,
) {
    // Given
    let keystroke = Keystroke::parse(key).unwrap();

    // When
    let shortcut = shortcut(&keystroke, true);

    // Then
    let sent = match_sent(shortcut);
    assert_eq!(sent, expected.as_bytes());
}

fn match_sent(shortcut: Option<Shortcut>) -> &'static [u8] {
    match shortcut {
        Some(Shortcut::Send(bytes)) => bytes,
        _ => b"",
    }
}

#[test]
fn given_address_below_the_pointer_when_holding_the_key_then_it_has_a_line_until_the_key_is_released() {
    // Given
    let mut cx = application();
    let window = open(&mut cx, "\x1b[?25lgo to https://example.com/a now", &sharp(), &Sent::default());
    let held = held("cmd-a", "ctrl-a");
    let look = |cx: &mut HeadlessAppContext, held: Modifiers, name: &str| {
        mouse(cx, window, moves(90.0, 8.0, held, None));
        let picture = shot(cx, window.into(), name);
        ink(&picture, 0..picture.width() - 20, 0..60)
    };

    // When
    let before = look(&mut cx, Modifiers::default(), "terminal-no-link");
    let with_key = look(&mut cx, held, "terminal-link");
    let after = look(&mut cx, Modifiers::default(), "terminal-no-link");

    // Then
    assert!(with_key > before + 200, "{before} {with_key}");
    assert_eq!(after, before);
}

/// Selects the first word, and tells what the clipboard of this test holds then.
fn copied(copy_on_select: CopyOnSelect) -> Option<String> {
    let mut cx = application();
    let settings = Settings { copy_on_select, ..sharp() };
    let window = open(&mut cx, "first second", &settings, &Sent::default());
    mouse(&mut cx, window, down(1.0, 10.0, Modifiers::default()));
    mouse(&mut cx, window, moves(44.0, 10.0, Modifiers::default(), Some(MouseButton::Left)));
    mouse(&mut cx, window, up(44.0, 10.0));
    let is_selected = window.update(&mut cx, |view, _, _| view.emulator().has_selection()).unwrap();
    assert!(is_selected);
    cx.update(|cx| cx.read_from_clipboard()).and_then(|item| item.text())
}

#[rstest]
#[case::never(CopyOnSelect::Never, None)]
#[case::only_for_the_middle_button(CopyOnSelect::Selection, None)]
#[case::clipboard(CopyOnSelect::Clipboard, Some("first"))]
fn given_setting_for_selected_text_when_selecting_then_only_that_one_changes_the_clipboard(
    #[case] setting: CopyOnSelect,
    #[case] expected: Option<&str>,
) {
    // Given

    // When
    let text = copied(setting);

    // Then
    assert_eq!(text.as_deref(), expected);
}

#[cfg(target_os = "macos")]
#[test]
fn given_older_output_when_going_to_the_begin_of_the_line_then_the_newest_is_shown_again() {
    // Given
    let mut cx = application();
    let sent = Sent::default();
    let window = open(&mut cx, &numbers(100), &sharp(), &sent);
    let newest = offset(&mut cx, window);
    type_keys(&mut cx, window, &[("cmd-home", None)]);
    let oldest = offset(&mut cx, window);

    // When
    type_keys(&mut cx, window, &[("cmd-left", None)]);

    // Then
    assert_eq!((oldest, offset(&mut cx, window)), (0, newest));
    assert_eq!(sent.text(), "\u{1}");
}

#[test]
fn given_program_that_copies_when_its_output_arrives_then_the_clipboard_has_the_text() {
    // Given
    let mut cx = application();
    let window = open(&mut cx, "", &sharp(), &Sent::default());

    // When
    window.update(&mut cx, |view, _, cx| view.feed(b"\x1b]52;c;aGk=\x07", cx)).unwrap();

    // Then
    let text = cx.update(|cx| cx.read_from_clipboard()).and_then(|item| item.text());
    assert_eq!(text.as_deref(), Some("hi"));
}

#[test]
fn given_text_that_was_looked_for_when_several_lines_are_selected_then_the_bar_keeps_it() {
    // Given
    let mut cx = application();
    cx.update(gpui_component::init);
    let window = open(&mut cx, "one\r\ntwo\r\none", &Settings::default(), &Sent::default());
    let does = |cx: &mut HeadlessAppContext, action: Box<dyn gpui::Action>| {
        cx.update_window(window.into(), |_, window, cx| window.dispatch_action(action, cx)).unwrap();
        cx.run_until_parked();
    };
    does(&mut cx, Box::new(Find));
    type_keys(&mut cx, window, &[("o", Some("o")), ("n", Some("n")), ("e", Some("e"))]);

    // When
    let all = window.update(&mut cx, |view, _, _| {
        view.emulator().select_all().unwrap();
        view.emulator().selected_text().unwrap()
    });
    does(&mut cx, Box::new(Find));

    // Then
    let found = window.update(&mut cx, |view, _, _| view.emulator().matches().count).unwrap();
    assert_eq!((all.unwrap().as_deref(), found), (Some("one\ntwo\none"), 2));
}
