//! A terminal in a window: what is drawn, and where keys go.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::{AppContext, Entity, HeadlessAppContext, Keystroke, WindowHandle, px, size};
use kw_gui::ghostty::{Color, CursorShape, Settings};
use kw_gui::terminal::TerminalView;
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
#[case::other_alphabet(&[("a", Some("\u{3141}"))], "\u{3141}")]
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

/// The program must not see syllables that are not finished.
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
