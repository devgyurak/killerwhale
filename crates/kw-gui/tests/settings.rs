//! The screen for everything in the file with the settings.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::MouseButton;
use kw_app::api::{Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::awake::AwakeMode;
use kw_core::settings::Settings;
use kw_core::ui::StartsWith;
use kw_gui::news::{Herald, Notice};
use kw_gui::shell::{ShowKeys, ShowSettings};
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, chosen, desk, desk_of, selected};
use support::shot;

fn with_screen(value: Value) -> Desk {
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");
    desk.answers(|request| {
        let found = vec![AgentKind::Claude, AgentKind::Codex];
        matches!(request, Request::InstalledAgents).then(|| Ok(Reply::Installed(found)))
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

    // Then
    shot(&mut desk.cx, desk.window.into(), "settings-broken");
    assert_eq!(settings(&desk), Settings::default());
    assert!(!desk.daemon.asked(|request| matches!(request, Request::ChangeSettings { .. })));
}

/// The switch of the first notification, after a click on their part at the left.
const NOTIFICATIONS: (f32, f32) = (265.0, 328.0);

#[test]
fn given_screen_when_using_the_mouse_then_a_part_and_its_switches_can_be_reached() {
    // Given
    let mut desk = with_screen(chosen(Settings::default(), busy()));
    shot(&mut desk.cx, desk.window.into(), "settings");

    // When
    desk.click(MouseButton::Left, NOTIFICATIONS.0, NOTIFICATIONS.1);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "settings-notifications");
    keys(&mut desk, &["enter"]);

    // Then
    assert_eq!(written(&desk), "[notifications]|permission = false");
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

#[test]
fn given_small_window_with_large_text_when_opening_the_screen_then_it_fits() {
    // Given
    let value = chosen(Settings { text: Some(175), ..Settings::default() }, busy());
    let mut desk = desk_of((640.0, 400.0), selected("ws_2"), value, |_| None);
    desk.settle();

    // When
    desk.does(ShowSettings);
    keys(&mut desk, &["down", "down", "down"]);

    // Then
    shot(&mut desk.cx, desk.window.into(), "settings-small");
    assert!(is_open(&desk));
}

/// The tags of what the system was told, instead of the real one.
fn listen(desk: &mut Desk) -> Rc<RefCell<Vec<String>>> {
    let heard = Rc::new(RefCell::new(Vec::new()));
    let ear = heard.clone();
    let tell = move |notice: Notice, _: &mut gpui::App| {
        if let Notice::Show(notification) = notice {
            ear.borrow_mut().push(notification.tag.to_string());
        }
    };
    desk.cx.update(|cx| cx.set_global(Herald(Rc::new(tell))));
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
