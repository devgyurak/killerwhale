//! The screen for everything in the file with the settings.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Mutex, mpsc};

use gpui::MouseButton;
#[cfg(target_os = "macos")]
use gpui::{KeyDownEvent, Keystroke, PlatformInput};
use kw_app::api::{Failure, FailureKind, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::awake::AwakeMode;
use kw_core::settings::Settings;
use kw_core::ui::{StartsWith, TerminalLook};
use kw_gui::ghostty::Places;
use kw_gui::news::{Herald, Notice};
use kw_gui::shell::{ChangeLook, ReviewChanges, ShowKeys, ShowSettings};
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, chosen, desk, desk_of, selected};
use support::shot;

fn with_screen(value: Value) -> Desk {
    with_agents(value, &[AgentKind::Claude, AgentKind::Codex])
}

fn with_agents(value: Value, agents: &'static [AgentKind]) -> Desk {
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");
    desk.answers(|request| {
        matches!(request, Request::InstalledAgents | Request::InstalledAgentsIn { .. })
            .then(|| Ok(Reply::Installed(agents.to_vec())))
    });
    desk.does(ShowSettings);
    desk.settle();
    desk
}

/// Presses these keys one after the other. They are the same everywhere.
fn keys(desk: &mut Desk, keys: &[&'static str]) {
    for key in keys {
        desk.press(key, key);
    }
    desk.settle();
}

/// A key as the system sends it. An Enter from [`keys`] also writes a line break into the search field.
#[cfg(target_os = "macos")]
fn real_key(desk: &mut Desk, key: &'static str) {
    let keystroke = Keystroke { key_char: None, ..Keystroke::parse(key).unwrap() };
    let event = PlatformInput::KeyDown(KeyDownEvent { keystroke, is_held: false, prefer_character_input: false });
    desk.cx.update_window(desk.window.into(), |_, window, cx| window.dispatch_event(event, cx)).unwrap();
    desk.settle();
}

fn settings(desk: &Desk) -> Settings {
    desk.store.read_with(&desk.cx, |store, _| store.settings.clone())
}

fn is_open(desk: &Desk) -> bool {
    desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking())
}

/// What the file would get.
fn written(desk: &Desk) -> String {
    let text = kw_core::settings::edited("", &Settings::default(), &settings(desk)).unwrap();
    text.lines().skip(2).collect::<Vec<_>>().join("|")
}

#[rstest]
#[case::switch_with_enter("notifications.done", &["enter"], "[notifications]|done = false")]
#[case::switch_to_the_side("notifications.done", &["down", "up", "left", "left"], "[notifications]|done = false")]
#[case::choice("stay_awake", &["down", "right"], "[agents]|stay_awake = \"always\"")]
#[case::choice_from_the_last_to_the_first("stay_awake", &["enter", "enter"], "[agents]|stay_awake = \"off\"")]
#[case::first_agent("start_with", &["enter", "enter"], "start_with = \"codex\"")]
#[case::size_of_the_text("text_size", &["down", "right", "right", "left"], "text_size = 115")]
#[case::usual_size("text_size", &["down", "right", "enter"], "")]
#[case::letters_of_terminals("terminal.larger", &["down", "left"], "[terminal]|larger = -1")]
#[case::letters_as_in_ghostty("terminal.larger", &["down", "left", "enter"], "")]
#[case::ground("terminal.background", &["down", "right", "right"], "[terminal]|background = \"#121316\"")]
#[case::ground_as_in_ghostty("terminal.background", &["down", "right", "left"], "")]
#[case::typed_ground("terminal.background", &["enter", "#", "a", "b", "c", "enter"], "[terminal]|background = \"#aabbcc\"")]
fn given_search_for_a_setting_when_using_only_the_keyboard_then_it_changes(
    #[case] search: &str,
    #[case] pressed: &[&'static str],
    #[case] expected: &str,
) {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    desk.write(search);

    // When
    keys(&mut desk, pressed);

    // Then
    assert_eq!((written(&desk).as_str(), is_open(&desk)), (expected, true));
}

#[rstest]
#[case::nothing_looked_for("", &["enter", "right", "left"])]
#[case::only_a_space(" ", &["enter"])]
#[case::up_from_nothing("", &["up", "enter"])]
#[case::first_agent_that_counts_already("start_with", &["down", "up", "left"])]
#[case::no_color("terminal.background", &["enter", "enter"])]
#[case::no_theme("terminal.theme", &["enter", "enter"])]
fn given_chosen_look_when_pressing_enter_without_a_choice_then_it_stays(
    #[case] search: &str,
    #[case] pressed: &[&'static str],
) {
    // Given
    let terminal = TerminalLook { background: Some([1, 2, 3]), theme: Some("Mine".into()), larger: 2 };
    let before = Settings { text: Some(150), terminal, ..Settings::default() };
    let mut desk = with_screen(chosen(before.clone(), busy()));
    desk.write(search);

    // When
    keys(&mut desk, pressed);

    // Then
    assert_eq!((settings(&desk), is_open(&desk)), (before, true));
}

#[rstest]
#[case::whole_name("material", "Material")]
#[case::beginning("mat", "Material")]
#[case::anywhere("ruv", "Gruvbox Material")]
fn given_themes_with_similar_names_when_pressing_enter_then_the_one_that_fits_best_is_taken(
    #[case] typed: &str,
    #[case] expected: &str,
) {
    // Given
    let themes = tempfile::tempdir().unwrap();
    let write = |name: &str| std::fs::write(themes.path().join(name), "background = 102030\n").unwrap();
    ["Gruvbox Material", "Material", "Material Dark"].iter().for_each(|name| write(name));
    let mut desk = desk(selected("ws_2"), chosen(Settings::default(), busy()));
    let places = Places { themes: vec![themes.path().to_path_buf()], ..Places::default() };
    let shell = desk.shell();
    shell.update(&mut desk.cx, |shell, cx| shell.follow_ghostty(places, cx));
    desk.does(ShowSettings);
    desk.settle();
    desk.write("terminal.theme");
    keys(&mut desk, &["enter"]);

    // When
    desk.write(typed);
    keys(&mut desk, &["enter"]);

    // Then
    assert_eq!(settings(&desk).terminal.theme.as_deref(), Some(expected));
}

#[rstest]
#[case::tab("tab")]
#[case::tab_back("shift-tab")]
#[case::down("down")]
#[case::up("up")]
fn given_text_in_the_field_of_the_theme_when_tab_goes_to_another_setting_then_enter_is_for_that_one(
    #[case] key: &'static str,
) {
    // Given
    let themes = tempfile::tempdir().unwrap();
    std::fs::write(themes.path().join("Material"), "background = 102030\n").unwrap();
    let mut desk = desk(selected("ws_2"), chosen(Settings::default(), busy()));
    let places = Places { themes: vec![themes.path().to_path_buf()], ..Places::default() };
    let shell = desk.shell();
    shell.update(&mut desk.cx, |shell, cx| shell.follow_ghostty(places, cx));
    desk.does(ShowSettings);
    desk.settle();
    desk.write("terminal.");
    keys(&mut desk, &["down", "down", "down", "enter"]);
    desk.write("Material");

    // When
    keys(&mut desk, &[key, "enter"]);

    // Then
    assert_eq!(settings(&desk).terminal.theme, None);
}

#[test]
fn given_open_screen_when_going_down_then_the_first_setting_is_chosen() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));

    // When
    keys(&mut desk, &["down", "right"]);

    // Then
    assert_eq!(written(&desk), "language = \"en\"");
}

#[test]
fn given_field_for_a_color_when_pressing_escape_then_only_the_field_is_left_and_then_the_screen() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    desk.write("terminal.background");
    keys(&mut desk, &["enter"]);

    // When
    keys(&mut desk, &["escape"]);
    let after_first = is_open(&desk);
    keys(&mut desk, &["escape"]);

    // Then
    assert_eq!((after_first, is_open(&desk)), (true, false));
}

#[test]
fn given_text_in_the_search_when_moving_in_it_then_no_setting_changes() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    desk.write("one");

    // When
    keys(&mut desk, &["left", "left"]);
    desk.write("d");
    keys(&mut desk, &["backspace", "backspace", "delete", "delete"]);
    desk.write("stay_awake");
    keys(&mut desk, &["enter"]);

    // Then
    let settings = settings(&desk);
    assert_eq!(settings.agents.awake, AwakeMode::Always);
    assert_eq!(Settings { agents: Settings::default().agents, ..settings }, Settings::default());
}

#[test]
fn given_open_screen_when_the_file_changes_then_the_screen_goes_on_from_there() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    desk.write("start_with");
    let in_file = Settings { starts_with: Some(StartsWith::Agent(AgentKind::Claude)), ..Settings::default() };

    // When
    desk.learns(chosen(in_file, busy()));
    shot(&mut desk.cx, desk.window.into(), "settings-first-agent");
    keys(&mut desk, &["enter"]);

    // Then
    assert_eq!(settings(&desk).starts_with, Some(StartsWith::Agent(AgentKind::Codex)));
}

#[rstest]
#[case::other_keys(&["enter", "cmd-alt-y"], "[keys]|split_right = \"cmd+alt+y\"")]
#[case::one_more(&["down", "right", "right", "enter", "cmd-alt-y"], "[keys]|split_right = [\"cmd+d\", \"cmd+alt+y\"]")]
#[case::instead_of_one(&["down", "right", "enter", "cmd-alt-y"], "[keys]|split_right = \"cmd+alt+y\"")]
#[case::none(&["enter", "backspace"], "[keys]|split_right = []")]
#[case::without_one(&["down", "right", "enter", "backspace"], "[keys]|split_right = []")]
#[case::nothing_after_all(&["enter", "escape"], "")]
#[case::usual_ones_again(&["enter", "backspace", "right", "right", "enter"], "")]
#[cfg(target_os = "macos")]
fn given_command_when_using_only_the_keyboard_then_its_shortcuts_change(
    #[case] pressed: &[&'static str],
    #[case] expected: &str,
) {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    desk.write("split_right");

    // When
    keys(&mut desk, pressed);

    // Then
    assert_eq!(written(&desk), expected);
}

/// Its usual one was free when somebody chose it for something else, in a version before it had one.
#[test]
#[cfg(target_os = "macos")]
fn given_command_whose_usual_shortcut_another_one_has_when_resetting_it_then_it_goes_without() {
    // Given
    let mut before = Settings::default();
    before.keys.insert("split_right".into(), vec!["cmd+,".into()]);
    before.keys.insert("settings".into(), vec!["cmd+alt+y".into()]);
    let mut desk = with_screen(chosen(before, busy()));
    desk.write("cmd+alt+y");

    // When
    keys(&mut desk, &["down", "right", "right", "right", "enter"]);

    // Then
    assert_eq!(written(&desk), "[keys]|split_right = \"cmd+,\"");
}

const GROUND: [u8; 3] = [0x12, 0x34, 0x56];

#[rstest]
#[case::to_the_left(&["down", "left"])]
#[case::to_the_right_without_themes(&["down", "right"])]
#[case::empty_field(&["enter", "enter"])]
fn given_background_of_ones_own_when_no_theme_is_chosen_then_it_stays(#[case] pressed: &[&'static str]) {
    // Given
    let mut before = Settings::default();
    before.terminal.background = Some(GROUND);
    let mut desk = with_screen(chosen(before, busy()));
    desk.write("terminal.theme");

    // When
    keys(&mut desk, pressed);

    // Then
    assert_eq!(settings(&desk).terminal.background, Some(GROUND));
}

/// A part at the left, while the screen has all of its rows.
const PART_NOTIFICATIONS: (f32, f32) = (265.0, 328.0);

#[test]
fn given_shortcut_that_waits_for_keys_when_going_to_another_part_then_it_waits_no_more() {
    // Given
    let mut desk = desk(selected("ws_2"), chosen(Settings::default(), busy()));
    desk.opened("se_1");
    desk.does(ShowKeys);
    keys(&mut desk, &["enter"]);

    // When
    desk.click(MouseButton::Left, PART_NOTIFICATIONS.0, PART_NOTIFICATIONS.1);
    desk.settle();
    desk.press("cmd-alt-y", "ctrl-alt-y");
    keys(&mut desk, &["enter"]);

    // Then
    assert_eq!(written(&desk), "[notifications]|permission = false");
}

#[test]
fn given_file_that_cannot_be_read_when_changing_something_then_the_line_is_told_and_nothing_is_asked_for() {
    // Given
    let mut value = chosen(Settings::default(), busy());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut desk = with_screen(value);

    // When
    keys(
        &mut desk,
        &["down", "enter", "right", "down", "enter", "right", "down", "right", "down", "right", "down", "enter"],
    );

    desk.write("split_right");
    keys(&mut desk, &["enter", "cmd-alt-y", "ctrl-alt-y"]);
    desk.write("terminal.background");
    keys(&mut desk, &["enter", "#", "a", "b", "c", "enter"]);

    // Then
    shot(&mut desk.cx, desk.window.into(), "settings-broken");
    assert_eq!(settings(&desk), Settings::default());
    assert!(!desk.daemon.asked(|request| matches!(request, Request::ChangeSettings { .. })));
    let told = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string));
    assert!(told.is_some_and(|told| told.ends_with("line 2: invalid table header")));
}

#[test]
fn given_file_that_cannot_be_read_when_changing_how_changes_look_then_it_is_not_written_later() {
    // Given
    let mut value = chosen(Settings::default(), busy());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");
    desk.does(ReviewChanges);
    desk.settle();
    let shell = desk.shell();
    let review = shell.update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    review.update(&mut desk.cx, |review, cx| review.style(|style| style.is_split = true, cx));
    desk.settle();

    // When
    desk.learns(chosen(Settings::default(), busy()));
    review.update(&mut desk.cx, |review, cx| review.style(|style| style.shows_whitespace = true, cx));
    desk.settle();

    // Then
    assert_eq!(written(&desk), "[changes]|show_whitespace = true");
}

#[rstest]
#[case::theme_that_is_not_here("terminal.theme", &["down", "left", "right"])]
#[case::color_to_the_left("terminal.background", &["down", "left"])]
#[case::question_that_was_not_asked("go_on_after_limit", &["down", "up", "left"])]
fn given_look_of_ones_own_when_an_arrow_leads_nowhere_then_nothing_changes(
    #[case] search: &str,
    #[case] pressed: &[&'static str],
) {
    // Given
    let mut before = Settings::default();
    (before.terminal.background, before.terminal.theme) = (Some(GROUND), Some("Mine".into()));
    let mut desk = with_screen(chosen(before.clone(), busy()));
    desk.write(search);

    // When
    keys(&mut desk, pressed);

    // Then
    assert_eq!(settings(&desk), before);
}

#[rstest]
#[case::theme("terminal.theme", "[terminal]|background = \"#123456\"")]
#[case::background("terminal.background", "[terminal]|theme = \"Mine\"")]
fn given_look_of_ones_own_when_typing_as_in_ghostty_then_it_is_gone(#[case] search: &str, #[case] expected: &str) {
    // Given
    let mut before = Settings::default();
    (before.terminal.background, before.terminal.theme) = (Some(GROUND), Some("Mine".into()));
    let mut desk = with_screen(chosen(before, busy()));
    desk.write(search);
    keys(&mut desk, &["enter"]);

    // When
    desk.write("As in Ghostty");
    keys(&mut desk, &["enter"]);

    // Then
    assert_eq!(written(&desk), expected);
}

#[rstest]
#[case::enter(&["enter"], "[agents]|go_on_after_limit = false")]
#[case::right(&["down", "up", "right"], "[agents]|go_on_after_limit = false")]
#[case::twice(&["enter", "enter"], "[agents]|go_on_after_limit = true")]
#[case::all_around(&["enter", "enter", "enter"], "")]
fn given_question_about_usage_that_was_not_asked_when_choosing_then_no_comes_before_yes(
    #[case] pressed: &[&'static str],
    #[case] expected: &str,
) {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    desk.write("go_on_after_limit");

    // When
    keys(&mut desk, pressed);

    // Then
    assert_eq!(written(&desk), expected);
}

#[rstest]
#[case::theme(&["tab", "tab"], &["enter"], "[terminal]|background = \"#123456\"")]
#[case::background(&["tab"], &["enter"], "[terminal]|theme = \"Mine\"")]
#[case::background_and_on_to_the_next_field(&["tab"], &["tab", "enter"], "[terminal]|theme = \"Mine\"")]
fn given_dialog_for_the_look_when_typing_as_in_ghostty_then_it_is_gone(
    #[case] first: &[&'static str],
    #[case] last: &[&'static str],
    #[case] expected: &str,
) {
    // Given
    let mut before = Settings::default();
    (before.terminal.background, before.terminal.theme) = (Some(GROUND), Some("Mine".into()));
    let mut desk = desk(selected("ws_2"), chosen(before, busy()));
    desk.opened("se_1");
    desk.does(ChangeLook);
    keys(&mut desk, first);

    // When
    desk.write("as in Ghostty");
    shot(&mut desk.cx, desk.window.into(), "look-plain");
    keys(&mut desk, last);

    // Then
    assert_eq!((written(&desk).as_str(), is_open(&desk)), (expected, false));
}

#[test]
fn given_no_agent_here_when_pressing_enter_on_what_starts_first_then_nothing_is_written() {
    // Given
    let mut desk = with_agents(chosen(Settings::default(), busy()), &[]);
    desk.write("start_with");

    // When
    keys(&mut desk, &["enter", "enter"]);

    // Then
    assert_eq!(written(&desk), "");
}

#[rstest]
#[case::taking_it_away("backspace")]
#[case::pressing_others("cmd-alt-y")]
#[cfg(target_os = "macos")]
fn given_shortcut_that_waits_for_keys_when_the_file_has_others_meanwhile_then_none_of_them_is_changed(
    #[case] pressed: &'static str,
) {
    // Given
    let with = |keys: [&str; 2]| {
        let mut settings = Settings::default();
        settings.keys.insert("split_right".to_owned(), keys.map(str::to_owned).to_vec());
        chosen(settings, busy())
    };
    let mut desk = with_screen(with(["cmd+d", "cmd+alt+x"]));
    desk.write("split_right");
    keys(&mut desk, &["down", "right", "enter"]);

    // When
    desk.learns(with(["cmd+alt+x", "cmd+d"]));
    keys(&mut desk, &[pressed]);

    // Then
    assert_eq!(written(&desk), "[keys]|split_right = [\"cmd+alt+x\", \"cmd+d\"]");
}

#[rstest]
#[case::moved(["cmd+alt+x", "cmd+d"], r#""cmd+alt+x""#)]
#[case::gone(["cmd+alt+x", "cmd+alt+y"], r#"["cmd+alt+x", "cmd+alt+y"]"#)]
#[cfg(target_os = "macos")]
fn given_shortcut_that_the_arrows_have_chosen_when_the_file_has_others_then_only_that_one_can_be_taken_away(
    #[case] later: [&str; 2],
    #[case] expected: &str,
) {
    // Given
    let with = |keys: [&str; 2]| {
        let mut settings = Settings::default();
        settings.keys.insert("split_right".to_owned(), keys.map(str::to_owned).to_vec());
        chosen(settings, busy())
    };
    let mut desk = with_screen(with(["cmd+d", "cmd+alt+x"]));
    desk.write("split_right");
    keys(&mut desk, &["down", "right"]);

    // When
    desk.learns(with(later));
    keys(&mut desk, &["enter", "backspace"]);

    // Then
    assert_eq!(written(&desk), format!("[keys]|split_right = {expected}"));
}

#[rstest]
#[case::new_one("cmd-alt-z", "[\"cmd+alt+y\", \"cmd+alt+x\"]")]
#[case::one_that_it_has_already("cmd-alt-x", "\"cmd+alt+y\"")]
#[cfg(target_os = "macos")]
fn given_shortcut_that_was_pressed_wrong_when_pressing_it_anew_at_once_then_the_wrong_one_does_not_stay(
    #[case] wrong: &'static str,
    #[case] expected: &str,
) {
    // Given
    let mut chosen_before = Settings::default();
    chosen_before.keys.insert("split_right".to_owned(), vec!["cmd+d".to_owned(), "cmd+alt+x".to_owned()]);
    let mut desk = with_screen(chosen(chosen_before, busy()));
    desk.write("split_right");
    ["down", "right", "enter", wrong].iter().for_each(|key| real_key(&mut desk, key));

    // When
    ["enter", "cmd-alt-y"].iter().for_each(|key| real_key(&mut desk, key));

    // Then
    assert_eq!(written(&desk), format!("[keys]|split_right = {expected}"));
}

#[rstest]
#[case::new_one(&["cmd-alt-z"])]
#[case::one_that_it_has_already(&["cmd-alt-x"])]
#[case::two_after_each_other(&["cmd-alt-z", "enter", "cmd-alt-w"])]
#[cfg(target_os = "macos")]
fn given_shortcut_that_the_file_does_not_take_when_pressing_another_one_then_it_replaces_the_same_one(
    #[case] refused_keys: &[&'static str],
) {
    // Given
    let mut chosen_before = Settings::default();
    chosen_before.keys.insert("split_right".to_owned(), vec!["cmd+d".to_owned(), "cmd+alt+x".to_owned()]);
    let mut desk = with_screen(chosen(chosen_before, busy()));
    desk.write("split_right");
    let go = refuses_when_let_go(&desk);
    ["down", "right", "enter"].iter().chain(refused_keys).for_each(|key| real_key(&mut desk, key));
    (0..2).for_each(|_| go.send(()).unwrap());
    desk.pass(1_000);
    desk.answers(|_| None);
    let refused = written(&desk);

    // When
    ["enter", "cmd-alt-y"].iter().for_each(|key| real_key(&mut desk, key));

    // Then
    assert_eq!(refused, "[keys]|split_right = [\"cmd+d\", \"cmd+alt+x\"]");
    assert_eq!(written(&desk), "[keys]|split_right = [\"cmd+alt+y\", \"cmd+alt+x\"]");
}

#[test]
#[cfg(target_os = "macos")]
fn given_shortcut_that_took_the_place_of_another_when_the_file_has_that_one_again_later_then_it_is_not_chosen() {
    // Given
    let with = |keys: &[&str]| {
        let mut settings = Settings::default();
        settings.keys.insert("split_right".to_owned(), keys.iter().map(|key| (*key).to_owned()).collect());
        chosen(settings, busy())
    };
    let mut desk = with_screen(with(&["cmd+d", "cmd+alt+x"]));
    desk.write("split_right");
    ["down", "right", "enter", "cmd-alt-y"].iter().for_each(|key| real_key(&mut desk, key));
    desk.pass(1_000);

    // When
    desk.learns(with(&["cmd+d", "cmd+alt+x"]));
    keys(&mut desk, &["enter", "backspace"]);

    // Then
    assert_eq!(written(&desk), "[keys]|split_right = [\"cmd+d\", \"cmd+alt+x\"]");
}

#[test]
#[cfg(target_os = "macos")]
fn given_saved_shortcut_when_the_file_gets_the_old_one_back_while_another_change_is_saved_then_the_new_one_stays_chosen()
 {
    // Given
    let with = |keys: &[&str]| {
        let mut settings = Settings::default();
        settings.keys.insert("split_right".to_owned(), keys.iter().map(|key| (*key).to_owned()).collect());
        chosen(settings, busy())
    };
    let mut desk = with_screen(with(&["cmd+d", "cmd+alt+x"]));
    desk.write("split_right");
    let go = saves_when_let_go(&desk);
    ["down", "right", "enter", "cmd-alt-y"].iter().for_each(|key| real_key(&mut desk, key));
    desk.store
        .update(&mut desk.cx, |store, cx| store.change_settings(|settings| settings.notifications.done = false, cx));
    go.send(()).unwrap();
    has_in_the_file(&mut desk, "split_right", "cmd+alt+y");

    // When
    desk.learns(with(&["cmd+d", "cmd+alt+y", "cmd+alt+x"]));
    keys(&mut desk, &["enter", "backspace"]);

    // Then
    assert_eq!(written(&desk), "[notifications]|done = false||[keys]|split_right = [\"cmd+d\", \"cmd+alt+x\"]");
}

#[test]
#[cfg(target_os = "macos")]
fn given_command_that_the_search_finds_by_its_keys_when_taking_them_away_then_no_other_one_is_chosen() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    desk.write("split cmd+");

    // When
    keys(&mut desk, &["enter", "backspace", "enter", "backspace"]);

    // Then
    assert_eq!(written(&desk), "[keys]|split_right = []");
}

#[test]
#[cfg(target_os = "macos")]
fn given_chosen_command_that_is_not_found_any_more_when_going_down_then_the_first_one_is_chosen() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    desk.write("split cmd+");
    keys(&mut desk, &["enter", "backspace"]);

    // When
    keys(&mut desk, &["down", "enter", "backspace"]);

    // Then
    assert_eq!(written(&desk), "[keys]|split_down = []|split_right = []");
}

#[test]
fn given_screen_when_using_the_mouse_then_a_part_and_its_switches_can_be_reached() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    shot(&mut desk.cx, desk.window.into(), "settings");

    // When
    desk.click(MouseButton::Left, PART_NOTIFICATIONS.0, PART_NOTIFICATIONS.1);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "settings-notifications");
    keys(&mut desk, &["enter"]);

    // Then
    assert_eq!(written(&desk), "[notifications]|permission = false");
}

/// The switch for the menu bar, which only macOS has.
#[cfg(target_os = "macos")]
const MENU_BAR: (f32, f32) = (917.0, 345.0);

#[test]
#[cfg(target_os = "macos")]
fn given_click_on_a_switch_when_pressing_enter_then_it_is_for_the_same_setting() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));

    // When
    desk.click(MouseButton::Left, MENU_BAR.0, MENU_BAR.1);
    desk.settle();
    let after_click = settings(&desk).window.menu_bar;
    keys(&mut desk, &["enter"]);

    // Then
    assert!(!after_click);
    assert_eq!(settings(&desk), Settings::default());
}

/// Right of what is typed in the search.
const SEARCH: (f32, f32) = (900.0, 160.0);

#[test]
fn given_chosen_row_when_going_back_into_the_search_then_the_arrows_move_there() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    desk.write("notifications");
    keys(&mut desk, &["down", "up"]);

    // When
    desk.click(MouseButton::Left, SEARCH.0, SEARCH.1);
    keys(&mut desk, &["left"]);

    // Then
    assert_eq!(written(&desk), "");
}

#[test]
fn given_command_for_shortcuts_when_opening_it_then_the_screen_begins_with_them() {
    // Given
    let mut desk = desk(selected("ws_2"), chosen(Settings::default(), busy()));
    desk.opened("se_1");

    // When
    desk.does(ShowKeys);
    shot(&mut desk.cx, desk.window.into(), "settings-shortcuts");
    // The first command of all, for the whole of the application.
    keys(&mut desk, &["enter"]);
    desk.press("cmd-alt-y", "ctrl-alt-y");

    // Then
    assert_eq!(settings(&desk).keys.into_keys().collect::<Vec<_>>(), ["set_up"]);
}

/// The button for larger letters in the smallest window.
const LARGER: (f32, f32) = (538.0, 200.0);

#[test]
fn given_small_window_with_large_text_when_opening_the_screen_then_the_chosen_row_is_in_sight() {
    // Given
    let value = chosen(Settings { text: Some(175), ..Settings::default() }, busy());
    let mut desk = desk_of((640.0, 400.0), selected("ws_2"), value, |_| None);
    desk.settle();

    // When
    desk.does(ShowSettings);
    desk.write("terminal.larger");
    keys(&mut desk, &["down"]);
    shot(&mut desk.cx, desk.window.into(), "settings-small");
    desk.click(MouseButton::Left, LARGER.0, LARGER.1);
    desk.settle();

    // Then
    assert_eq!(settings(&desk).terminal.larger, 1);
}

type Tags = Rc<RefCell<Vec<String>>>;

/// The tags of what the system was told, and of what was taken back, instead of the real one.
fn listen_to_all(desk: &mut Desk) -> [Tags; 2] {
    let all: [Tags; 2] = Default::default();
    let [shown, gone] = all.clone();
    let tell = move |notice: Notice, _: &mut gpui::App| match notice {
        Notice::Show(notification) => shown.borrow_mut().push(notification.tag.to_string()),
        Notice::TakeBack(tag) => gone.borrow_mut().push(tag.to_string()),
    };
    desk.cx.update(|cx| cx.set_global(Herald(Rc::new(tell))));
    all
}

fn listen(desk: &mut Desk) -> Tags {
    let [heard, _] = listen_to_all(desk);
    heard
}

/// The first agent has just come to this.
fn comes_to(value: &mut Value, activity: Value) {
    value["agents"][0]["status"]["activity"] = activity;
    value["agents"][0]["status"]["since"] = kw_gui::store::now().into();
}

fn asks_for_a_decision(value: &mut Value) {
    value["teams"] = json!({"runs": [], "tasks": [], "workers": [], "unread": [], "decisions": [{
        "id": "dec_1", "run": "run_1", "task": "task_1", "question": "Which?", "options": [], "answer": null,
        "asked_at": kw_gui::store::now(), "answered_at": null,
    }]});
}

/// The first agent waits for all of this since then.
fn waits_for(value: &mut Value, open: Value) {
    let shown = open[0][0].clone();
    comes_to(value, json!({"needs_you": shown}));
    value["agents"][0]["status"]["open"] = open;
}

/// Settings in which this kind of notifications is the only one that is on, or the only one that is off.
fn only(kind: &str, is_on: bool) -> Settings {
    let kinds = ["permission", "question", "done", "failed", "decision"].map(|one| (one, (one == kind) == is_on));
    serde_json::from_value(json!({"notifications": BTreeMap::from(kinds)})).unwrap()
}

#[rstest]
#[case::permission("permission", |value: &mut Value| comes_to(value, json!({"needs_you": "permission"})))]
#[case::question("question", |value: &mut Value| comes_to(value, json!({"needs_you": "question"})))]
#[case::done("done", |value: &mut Value| comes_to(value, json!({"done": "completed"})))]
#[case::failed("failed", |value: &mut Value| comes_to(value, json!({"done": "failed"})))]
#[case::decision("decision", asks_for_a_decision)]
fn given_kind_that_is_off_when_it_happens_then_it_is_not_sent_and_with_the_others_off_it_is(
    #[case] kind: &str,
    #[case] happens: fn(&mut Value),
) {
    // Given
    let before = busy();
    let mut later = before.clone();
    happens(&mut later);
    let mut without = desk(selected("ws_2"), chosen(only(kind, false), before.clone()));
    let mut with = desk(selected("ws_2"), chosen(only(kind, true), before));
    let heard = [listen(&mut without), listen(&mut with)];

    // When
    without.learns(chosen(only(kind, false), later.clone()));
    with.learns(chosen(only(kind, true), later));
    without.pass(2_000);
    with.pass(2_000);

    // Then
    assert_eq!(heard.map(|heard| heard.borrow().len()), [0, 1]);
}

#[rstest]
#[case::it_was_off(only("done", false))]
#[case::off_and_on(only("none", false))]
fn given_kind_that_is_turned_on_right_after_it_happened_when_time_goes_on_then_it_is_not_sent(
    #[case] settings: Settings,
) {
    // Given
    let before = busy();
    let mut later = before.clone();
    comes_to(&mut later, json!({"done": "completed"}));
    let mut desk = desk(selected("ws_2"), chosen(settings.clone(), before));
    let heard = listen(&mut desk);
    desk.learns(chosen(settings, later));

    // When
    desk.chooses(|settings| settings.notifications = only("done", false).notifications);
    desk.chooses(|settings| settings.notifications = only("none", false).notifications);
    desk.pass(2_000);

    // Then
    assert_eq!(heard.borrow().len(), 0);
}

#[test]
fn given_kind_that_is_turned_off_and_on_again_when_only_the_first_is_not_saved_yet_then_nothing_is_told() {
    // Given
    let before = busy();
    let mut later = before.clone();
    comes_to(&mut later, json!({"done": "completed"}));
    let mut desk = desk(selected("ws_2"), chosen(Settings::default(), before));
    let heard = listen(&mut desk);
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    desk.answers(move |request| {
        // Nothing is ever sent: it goes on when the other end is gone, and the answer is as usual.
        matches!(request, Request::ChangeSettings { .. }).then(|| wait.lock().unwrap().recv());
        None
    });
    let off = only("done", false).notifications;
    let on = Settings::default().notifications;
    desk.store.update(&mut desk.cx, |store, cx| {
        store.change_settings(|settings| settings.notifications = off, cx);
        store.change_settings(|settings| settings.notifications = on, cx);
    });

    // When
    desk.learns(chosen(Settings::default(), later));
    desk.pass(2_000);
    let early = heard.borrow().len();
    drop(go);
    desk.pass(2_000);

    // Then
    assert_eq!((early, heard.borrow().len()), (0, 0));
}

#[test]
fn given_notification_that_was_sent_when_its_kind_is_turned_off_in_the_file_then_it_is_taken_back() {
    // Given
    let before = busy();
    let mut later = before.clone();
    comes_to(&mut later, json!({"done": "completed"}));
    let mut desk = desk(selected("ws_2"), chosen(Settings::default(), before));
    let [heard, gone] = listen_to_all(&mut desk);
    desk.learns(chosen(Settings::default(), later.clone()));
    desk.pass(2_000);

    // When
    desk.learns(chosen(only("done", false), later));
    desk.settle();

    // Then
    assert_eq!(*gone.borrow(), *heard.borrow());
    assert_eq!(heard.borrow().len(), 1);
}

#[test]
fn given_open_permission_when_the_agent_also_asks_something_then_both_are_told_and_each_goes_when_it_is_answered() {
    // Given
    let before = busy();
    let [mut permission, mut both, mut question] = [before.clone(), before.clone(), before.clone()];
    waits_for(&mut permission, json!([["permission", 3]]));
    waits_for(&mut both, json!([["permission", 3], ["question", 4]]));
    waits_for(&mut question, json!([["question", 4]]));
    let settings = Settings::default();
    let mut desk = desk(selected("ws_2"), chosen(settings.clone(), before));
    let [heard, gone] = listen_to_all(&mut desk);

    // When
    desk.learns(chosen(settings.clone(), permission));
    desk.pass(2_000);
    desk.learns(chosen(settings.clone(), both));
    desk.pass(2_000);
    desk.learns(chosen(settings, question));
    desk.pass(2_000);

    // Then
    assert_eq!(*heard.borrow(), ["ag_1", "ag_1?"]);
    assert_eq!(*gone.borrow(), ["ag_1"]);
}

#[test]
fn given_only_questions_are_told_when_one_comes_while_a_permission_is_open_then_it_is_told() {
    // Given
    let settings = only("question", true);
    let mut permission = busy();
    waits_for(&mut permission, json!([["permission", 3]]));
    let mut both = permission.clone();
    waits_for(&mut both, json!([["permission", 3], ["question", 4]]));
    let mut desk = desk(selected("ws_2"), chosen(settings.clone(), permission));
    let heard = listen(&mut desk);

    // When
    desk.learns(chosen(settings, both));
    desk.pass(2_000);

    // Then
    assert_eq!(*heard.borrow(), ["ag_1?"]);
}

/// Waits until the first shortcut of the command is this one in the file.
#[cfg(target_os = "macos")]
fn has_in_the_file(desk: &mut Desk, command: &str, key: &str) {
    let store = desk.store.clone();
    support::wait_for(&mut desk.cx, "the shortcut in the file", |cx| {
        store.read_with(cx, |store, _| {
            store
                .state
                .settings
                .settings
                .keys
                .get(command)
                .is_some_and(|keys| keys.first().is_some_and(|own| own == key))
        })
    });
    desk.cx.run_until_parked();
}

/// The daemon takes the changes one by one, each when it is let go.
#[cfg(target_os = "macos")]
fn saves_when_let_go(desk: &Desk) -> mpsc::Sender<()> {
    let (go, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    desk.answers(move |request| {
        if matches!(request, Request::ChangeSettings { .. }) {
            // It ends with the test at the latest.
            let _ = wait.lock().unwrap().recv();
        }
        None
    });
    go
}

/// The answer to a change of the settings is a failure, and comes when this is let go.
fn refuses_when_let_go(desk: &Desk) -> mpsc::Sender<()> {
    let (go, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    desk.answers(move |request| {
        matches!(request, Request::ChangeSettings { .. }).then(|| {
            // It ends with the test at the latest.
            let _ = wait.lock().unwrap().recv();
            Err(Failure::new(FailureKind::Unavailable, "the file is read-only"))
        })
    });
    go
}

#[rstest]
#[case::before_it_is_time(0)]
#[case::after_it_was_time(2_000)]
fn given_kind_that_cannot_be_turned_off_when_the_daemon_says_so_then_what_has_happened_is_told(#[case] passes: u64) {
    // Given
    let before = busy();
    let mut later = before.clone();
    comes_to(&mut later, json!({"done": "completed"}));
    let mut desk = desk(selected("ws_2"), chosen(Settings::default(), before));
    let heard = listen(&mut desk);
    desk.learns(chosen(Settings::default(), later));
    let go = refuses_when_let_go(&desk);
    let off = only("done", false).notifications;
    desk.store.update(&mut desk.cx, |store, cx| store.change_settings(|settings| settings.notifications = off, cx));
    desk.pass(passes);
    let early = heard.borrow().len();

    // When
    go.send(()).unwrap();
    desk.pass(2_000);

    // Then
    assert_eq!((early, heard.borrow().len()), (0, 1));
}

#[test]
fn given_kind_that_cannot_be_turned_off_when_something_happens_before_the_daemon_says_so_then_it_is_told() {
    // Given
    let before = busy();
    let mut later = before.clone();
    comes_to(&mut later, json!({"done": "completed"}));
    let mut desk = desk(selected("ws_2"), chosen(Settings::default(), before));
    let heard = listen(&mut desk);
    let go = refuses_when_let_go(&desk);
    let off = only("done", false).notifications;
    desk.store.update(&mut desk.cx, |store, cx| store.change_settings(|settings| settings.notifications = off, cx));
    desk.learns(chosen(Settings::default(), later));
    desk.pass(2_000);
    let early = heard.borrow().len();

    // When
    go.send(()).unwrap();
    desk.pass(2_000);

    // Then
    assert_eq!((early, heard.borrow().len()), (0, 1));
}

#[test]
fn given_kind_that_cannot_be_turned_on_when_something_happens_meanwhile_then_it_is_never_told() {
    // Given
    let before = busy();
    let mut later = before.clone();
    comes_to(&mut later, json!({"done": "completed"}));
    let was = only("done", false);
    let mut desk = desk(selected("ws_2"), chosen(was.clone(), before));
    let heard = listen(&mut desk);
    let go = refuses_when_let_go(&desk);
    let on = Settings::default().notifications;
    desk.store.update(&mut desk.cx, |store, cx| store.change_settings(|settings| settings.notifications = on, cx));
    desk.learns(chosen(was, later));
    desk.pass(2_000);
    let early = heard.borrow().len();

    // When
    go.send(()).unwrap();
    desk.pass(2_000);

    // Then
    assert_eq!((early, heard.borrow().len()), (0, 0));
}

#[test]
fn given_background_over_a_theme_when_choosing_the_same_theme_again_then_the_background_goes() {
    // Given
    let themes = tempfile::tempdir().unwrap();
    std::fs::write(themes.path().join("Material"), "background = 102030\n").unwrap();
    let mut before = Settings::default();
    (before.terminal.background, before.terminal.theme) = (Some(GROUND), Some("Material".into()));
    let mut desk = desk(selected("ws_2"), chosen(before, busy()));
    let places = Places { themes: vec![themes.path().to_path_buf()], ..Places::default() };
    let shell = desk.shell();
    shell.update(&mut desk.cx, |shell, cx| shell.follow_ghostty(places, cx));
    desk.does(ShowSettings);
    desk.settle();
    desk.write("terminal.theme");
    keys(&mut desk, &["enter"]);

    // When
    desk.write("Material");
    keys(&mut desk, &["enter"]);

    // Then
    let terminal = settings(&desk).terminal;
    assert_eq!((terminal.background, terminal.theme.as_deref()), (None, Some("Material")));
}
