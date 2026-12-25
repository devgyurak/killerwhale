//! Real windows of GTK on a real X server. `scripts/live_desktop.sh` makes a screen of its own for them.
//!
//! They share one screen with one window in front, so they run one after the other.

#![cfg(all(target_os = "linux", feature = "live-desktop"))]
#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use kw_app::computer::Computer;
use kw_app::ports::{Clock, Ids};
use kw_core::computer::{
    Act, Answer, Ask, Button, Code, Direction, Look, PictureWish, Pictured, Place, Point, Property, Refusal, State,
    Target, Verification, Way, Window,
};
use kw_core::project::Millis;
use kw_desktop::System;
use rstest::rstest;

struct Real;

impl Clock for Real {
    fn now(&self) -> Millis {
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap();
        Millis::try_from(since.as_millis()).unwrap()
    }
}

struct Numbers(AtomicU32);

impl Ids for Numbers {
    fn fresh(&self) -> String {
        self.0.fetch_add(1, Ordering::Relaxed).to_string()
    }
}

/// An application that ends with the test.
struct Sample(Child);

impl Drop for Sample {
    fn drop(&mut self) {
        // It may have ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Bench {
    computer: Computer<System>,
    _folder: tempfile::TempDir,
    sample: Sample,
}

fn start(program: &str, title: &str) -> Sample {
    start_with(program, title, &[])
}

fn start_with(program: &str, title: &str, environment: &[(&str, &str)]) -> Sample {
    let file = format!("{}/tests/samples/{program}.py", env!("CARGO_MANIFEST_DIR"));
    let mut command = Command::new("python3");
    Sample(command.arg(file).arg(title).envs(environment.iter().copied()).stdout(Stdio::null()).spawn().unwrap())
}

fn bench(program: &str) -> Bench {
    bench_of(start(program, "Sample"))
}

fn bench_of(sample: Sample) -> Bench {
    let folder = tempfile::tempdir().unwrap();
    let ids = Arc::new(Numbers(AtomicU32::new(0)));
    let computer = Computer::new(System::default(), Arc::new(Real), ids, folder.path().to_owned());
    let mut bench = Bench { computer, _folder: folder, sample };
    let pid = bench.sample.0.id();
    bench.until(|bench| bench.window_of(pid).is_some_and(|window| window.is_main));
    bench
}

impl Bench {
    /// Until something is so, for at most 20 seconds.
    fn until(&mut self, is_so: impl Fn(&mut Self) -> bool) {
        let is_there = (0..200).any(|_| {
            let now = is_so(self);
            if !now {
                std::thread::sleep(Duration::from_millis(100));
            }
            now
        });
        assert!(is_there, "it did not come to that in time");
    }

    fn window_of(&mut self, pid: u32) -> Option<Window> {
        match self.computer.answer("test", Ask::Windows { app: format!("pid:{pid}") }) {
            Ok(Answer::Windows { windows, .. }) => windows.into_iter().next(),
            _ => None,
        }
    }

    fn target(&self) -> Target {
        Target { app: format!("pid:{}", self.sample.0.id()), window: None }
    }

    fn look(&mut self, look: Look) -> State {
        match self.computer.answer("test", Ask::State { target: self.target(), look }).unwrap() {
            Answer::State(state) => *state,
            other => panic!("{other:?}"),
        }
    }

    fn try_to(&mut self, act: Act, restore: bool) -> Result<State, Refusal> {
        let look = Look { restore, full_tree: true, ..Look::default() };
        match self.computer.answer("test", Ask::Act { target: self.target(), act, look })? {
            Answer::State(state) => Ok(*state),
            other => panic!("{other:?}"),
        }
    }

    /// The index of the first element whose line has this text.
    fn index(&mut self, text: &str) -> usize {
        let tree = self.look(Look::default()).tree;
        let line = tree.lines().find(|line| line.contains(text)).unwrap_or_else(|| panic!("no {text} in\n{tree}"));
        line.trim().split(' ').next().unwrap().parse().unwrap()
    }

    fn minimize(&mut self) {
        let pid = self.sample.0.id();
        let search = ["search", "--onlyvisible", "--pid", &pid.to_string(), "--name", "Sample", "windowminimize"];
        assert!(Command::new("xdotool").args(search).status().unwrap().success());
        self.until(|bench| bench.window_of(pid).is_some_and(|window| window.is_minimized));
    }

    /// Another application comes to the front.
    fn cover(&mut self) -> Sample {
        let other = start("gtk3", "Other");
        let pid = other.0.id();
        self.until(|bench| bench.window_of(pid).is_some_and(|window| window.is_main));
        other
    }
}

fn xdotool(args: &[&str]) -> String {
    String::from_utf8(Command::new("xdotool").args(args).output().unwrap().stdout).unwrap()
}

fn keyboard() -> Vec<u8> {
    Command::new("xmodmap").arg("-pke").output().unwrap().stdout
}

fn click(place: Place, button: Button) -> Act {
    Act::Click { place, button, count: 1, modifiers: None }
}

fn verified(state: &State) -> Option<Property> {
    match state.outcome.as_ref().unwrap().verification {
        Verification::Verified { property } => Some(property),
        Verification::Unverified { .. } => None,
    }
}

#[test]
fn given_window_when_reading_it_then_elements_and_picture_are_there_and_the_password_is_not() {
    // Given
    let mut bench = bench("gtk3");

    // When
    let state = bench.look(Look { picture: Some(PictureWish::default()), ..Look::default() });

    // Then
    let expected = ["Name, Value: hello", "push button Press me", "(disabled) Not now", "check box Agree, Value: 0"];
    assert_eq!(expected.map(|text| state.tree.contains(text)), [true; 4], "{}", state.tree);
    assert!(state.tree.contains("password text") && !state.tree.contains("hunter2"), "{}", state.tree);
    let Pictured::Captured(picture) = state.picture else { panic!("{:?}", state.picture) };
    assert_eq!((picture.width, picture.height), (500, 600));
}

#[rstest]
#[case::in_front(false)]
#[case::minimized(true)]
fn given_window_when_acting_on_elements_then_it_works_wherever_the_window_is(#[case] is_minimized: bool) {
    // Given
    let mut bench = bench("gtk3");
    let [button, name, agree] = ["Press me", "Name, Value", "Agree"].map(|text| bench.index(text));
    is_minimized.then(|| bench.minimize());

    // When
    let pressed = bench.try_to(click(Place::Element(button), Button::Left), false).unwrap();
    let written = bench.try_to(Act::SetValue { element: name, value: "Ada".to_owned() }, false).unwrap();
    let checked = bench.try_to(click(Place::Element(agree), Button::Left), false).unwrap();

    // Then
    assert!(pressed.tree.contains("label pressed"), "{}", pressed.tree);
    assert_eq!((verified(&written), verified(&checked)), (Some(Property::Value), Some(Property::Value)));
    assert!(checked.tree.contains("Name, Value: Ada") && checked.tree.contains("Agree, Value: 1"), "{}", checked.tree);
}

#[test]
fn given_list_when_choosing_a_row_and_scrolling_then_both_are_verified() {
    // Given
    let mut bench = bench("gtk3");
    let [row, list] = ["list item", "scroll pane"].map(|text| bench.index(text));

    // When
    let chosen = bench.try_to(click(Place::Element(row), Button::Left), false).unwrap();
    let place = Place::Element(list);
    let scrolled = bench.try_to(Act::Scroll { place, direction: Direction::Down, pages: 1.0 }, false).unwrap();

    // Then
    assert_eq!((verified(&chosen), verified(&scrolled)), (Some(Property::Selection), Some(Property::ScrollPosition)));
}

#[test]
fn given_canvas_that_only_hears_keys_when_typing_then_every_character_arrives_and_the_keyboard_is_as_before() {
    // Given
    let mut bench = bench("gtk3");
    let canvas = bench.index("drawing area");
    let before = keyboard();
    bench.try_to(click(Place::Element(canvas), Button::Left), true).unwrap();

    // When
    let state = bench.try_to(Act::Type { element: None, text: "Hi, $5 naïve 한글 €".to_owned() }, false).unwrap(); // lang-ok

    // Then
    assert!(state.tree.contains("heard Hi, $5 naïve 한글 €"), "{}", state.tree); // lang-ok
    assert!(keyboard() == before, "the keys mean something else now");
}

/// The keys would go to a menu, or into a question for a password.
#[test]
fn given_program_that_has_taken_the_keyboard_when_typing_then_nothing_is_sent() {
    // Given
    let mut bench = bench("gtk3");
    let canvas = bench.index("drawing area");
    bench.try_to(click(Place::Element(canvas), Button::Left), true).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let sign = folder.path().join("held");
    let _holder = start("holds", sign.to_str().unwrap());
    bench.until(|_| sign.exists());

    // When
    let refusal = bench.try_to(Act::Type { element: None, text: "Hi".to_owned() }, false).unwrap_err();

    // Then
    assert_eq!((refusal.code, refusal.may_have_happened), (Code::WindowNotFocused, false));
    assert!(refusal.message.contains("taken the keyboard"), "{}", refusal.message);
    assert!(!bench.look(Look::default()).tree.contains("heard"));
}

/// Programs of GTK 2 and older hear of the focus in another way than newer ones.
#[rstest]
#[case::new_events(&[])]
#[case::events_of_old_programs(&[("GDK_CORE_DEVICE_EVENTS", "1")])]
fn given_cell_that_is_edited_until_it_loses_the_focus_when_typing_then_the_editing_goes_on(
    #[case] environment: &[(&str, &str)],
) {
    // Given
    let mut bench = bench_of(start_with("cells", "Sample", environment));
    bench.until(|bench| bench.look(Look::default()).tree.contains("label editing"));

    // When
    let typed = bench.try_to(Act::Type { element: None, text: "Ada".to_owned() }, false).unwrap();
    let ended = bench.try_to(Act::Press { key: "Return".to_owned(), allow_system: false }, false).unwrap();

    // Then
    assert!(typed.tree.contains("label editing"), "{}", typed.tree);
    assert!(ended.tree.contains("label wrote Ada"), "{}", ended.tree);
}

/// What is on the clipboard. Empty when nothing is.
fn copied() -> String {
    let read = Command::new("xclip").args(["-selection", "clipboard", "-o"]).output().unwrap();
    String::from_utf8(read.stdout).unwrap()
}

#[test]
fn given_text_on_the_clipboard_when_pasting_another_one_then_the_first_is_there_again() {
    // Given
    let mut bench = bench("gtk3");
    let copy = "printf 'of the user' | xclip -selection clipboard -i >/dev/null 2>&1";
    assert!(Command::new("sh").args(["-c", copy]).status().unwrap().success());
    let before = copied();
    // Nothing else than the clipboard brings text there.
    let canvas = bench.index("drawing area");
    bench.try_to(click(Place::Element(canvas), Button::Left), true).unwrap();

    // When
    let state = bench.try_to(Act::Paste { text: "Ada".to_owned() }, false).unwrap();

    // Then
    assert!(state.tree.contains("pasted Ada"), "{}", state.tree);
    assert_eq!(state.outcome.unwrap().way, Way::Clipboard);
    assert_eq!((before.as_str(), copied().as_str()), ("of the user", "of the user"));
}

#[test]
fn given_place_in_the_window_when_clicking_with_consent_then_it_arrives_there_and_the_pointer_goes_back() {
    // Given
    let mut bench = bench("gtk3");
    let canvas = bench.index("drawing area");
    xdotool(&["mousemove", "7", "9"]);

    // When
    let state = bench.try_to(click(Place::Element(canvas), Button::Middle), true).unwrap();

    // Then
    assert!(state.tree.contains("button 2 at 250,30"), "{}", state.tree);
    assert!(xdotool(&["getmouselocation"]).starts_with("x:7 y:9 "));
}

#[test]
fn given_text_field_when_clicking_it_then_the_form_is_not_sent() {
    // Given
    let mut bench = bench("gtk3");
    let name = bench.index("Name, Value");

    // When
    let refusal = bench.try_to(click(Place::Element(name), Button::Left), false).unwrap_err();

    // Then
    assert_eq!(refusal.code, Code::BackgroundUnavailable);
    assert!(bench.look(Look::default()).tree.contains("label nothing yet"));
}

#[rstest]
#[case::keys(Act::Hotkey { keys: "shift+a".to_owned(), allow_system: false })]
#[case::pointer(click(Place::Point(Point { x: 250.0, y: 20.0 }), Button::Left))]
fn given_window_behind_another_one_when_it_needs_input_then_nothing_is_sent(#[case] act: Act) {
    // Given
    let mut bench = bench("gtk3");
    let _other = bench.cover();
    bench.look(Look::default());

    // When
    let refusal = bench.try_to(act, false).unwrap_err();

    // Then
    assert_eq!((refusal.code, refusal.may_have_happened), (Code::BackgroundUnavailable, false));
}

#[test]
fn given_covered_window_when_taking_a_picture_then_it_does_not_show_the_other_one() {
    // Given
    let mut bench = bench("gtk3");
    let _other = bench.cover();

    // When
    let state = bench.look(Look { picture: Some(PictureWish::default()), ..Look::default() });

    // Then
    let Pictured::Failed(why) = state.picture else { panic!("{:?}", state.picture) };
    assert!(why.to_string().contains("covers"), "{why}");
}

#[test]
fn given_user_who_holds_a_modifier_when_a_key_is_wanted_then_nothing_is_sent() {
    // Given
    let mut bench = bench("gtk3");
    bench.look(Look::default());
    xdotool(&["keydown", "Control_L"]);

    // When
    let refusal = bench.try_to(Act::Press { key: "Tab".to_owned(), allow_system: false }, false);
    xdotool(&["keyup", "Control_L"]);

    // Then
    assert_eq!(refusal.unwrap_err().code, Code::WindowNotFocused);
}

#[test]
fn given_window_of_gtk_4_when_acting_then_elements_are_known_and_the_pointer_finds_them() {
    // Given
    let mut bench = bench("gtk4");
    let [button, entry] = ["Press me", "Value: hello"].map(|text| bench.index(text));

    // When
    let pressed = bench.try_to(click(Place::Element(button), Button::Left), false).unwrap();
    let written = bench.try_to(Act::SetValue { element: entry, value: "Ada".to_owned() }, false).unwrap();
    let pointed = bench.try_to(click(Place::Element(button), Button::Right), true).unwrap();

    // Then
    assert!(pressed.tree.contains("label pressed"), "{}", pressed.tree);
    assert!(written.tree.contains("Value: Ada"), "{}", written.tree);
    assert!(pointed.tree.contains("label right click"), "{}", pointed.tree);
}
