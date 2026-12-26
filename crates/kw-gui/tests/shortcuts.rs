//! Keys the user chooses, in the dialog and in the file.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::MouseButton;
use kw_app::api::{Failure, FailureKind, Reply, Request, SettingsView};
use kw_core::settings::Settings;
use kw_core::ui::EditStyle;
use kw_gui::shell::{ShowKeys, TogglePanel};
use serde_json::json;
use support::desk::{Desk, busy, chosen, desk, selected};
use support::shot;

/// What Cmd or Ctrl with Alt and Y is in the file.
const PRESSED: &str = if cfg!(target_os = "macos") { "side_panel=cmd+alt+y" } else { "side_panel=ctrl+alt+y" };

fn with_dialog(search: &str) -> Desk {
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.does(ShowKeys);
    desk.write(search);
    desk.settle();
    desk
}

/// What the user has chosen, as it is in the file.
fn own(desk: &Desk) -> String {
    desk.store.read_with(&desk.cx, |store, _| {
        let entries = store.settings.keys.iter().map(|(id, own)| format!("{id}={}", own.join(" ")));
        entries.collect::<Vec<_>>().join(",")
    })
}

fn has_panel(desk: &Desk) -> bool {
    desk.store.read_with(&desk.cx, |store, _| store.ui.side.is_some())
}

/// Places in the title bar: the arrow beside the agents, and a line of its menu.
const MORE: (f32, f32) = (848.0, 18.0);
const ANYTHING: (f32, f32) = (760.0, 148.0);

fn is_asking(desk: &Desk) -> bool {
    desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking())
}

fn wraps(desk: &mut Desk, wraps: bool) {
    desk.store.update(&mut desk.cx, |store, cx| store.change_settings(|settings| settings.edit.wraps = wraps, cx));
    desk.cx.run_until_parked();
}

/// Takes every change but that one.
fn refuses_to_wrap(request: &Request) -> Option<Result<Reply, Failure>> {
    let Request::ChangeSettings { from, to } = request else { return None };
    if from.edit.wraps != to.edit.wraps {
        return Some(Err(Failure::new(FailureKind::Unavailable, "it is read-only")));
    }
    let view = SettingsView { settings: (**to).clone(), is_readable: true, revision: 1, ..SettingsView::default() };
    Some(Ok(Reply::Settings(Box::new(view))))
}

fn is_wrapped_again(request: &Request) -> bool {
    matches!(request, Request::ChangeSettings { from, to } if !from.edit.wraps && to.edit.wraps)
}

fn trouble(desk: &Desk) -> Option<String> {
    desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string))
}

#[test]
fn given_dialog_when_pressing_other_keys_for_a_command_then_these_do_it_and_the_old_ones_do_not() {
    // Given
    let mut desk = with_dialog("side_panel");
    let before = has_panel(&desk);

    // When
    desk.press("enter", "enter");
    shot(&mut desk.cx, desk.window.into(), "keys-listening");
    desk.press("cmd-alt-y", "ctrl-alt-y");
    shot(&mut desk.cx, desk.window.into(), "keys-changed");
    desk.press("escape", "escape");
    desk.press("cmd-l", "ctrl-shift-l");
    let after_old = has_panel(&desk);
    desk.press("cmd-alt-y", "ctrl-alt-y");
    let after_new = has_panel(&desk);

    // Then
    assert_eq!(own(&desk), PRESSED);
    assert_eq!((before, after_old, after_new), (false, false, true));
}

#[test]
fn given_keys_that_cannot_be_when_pressing_them_then_nothing_happens_and_the_next_ones_count() {
    // Given
    let mut desk = with_dialog("side_panel");
    desk.press("enter", "enter");

    // When
    // It would close the tab, and a letter alone could not be typed any more.
    desk.press("cmd-w", "ctrl-shift-w");
    shot(&mut desk.cx, desk.window.into(), "keys-taken");
    desk.press("y", "y");
    // Fields for text need it.
    desk.press("cmd-z", "ctrl-z");
    let refused = own(&desk);
    desk.press("cmd-alt-y", "ctrl-alt-y");

    // Then
    let requests = desk.daemon.requests.lock().unwrap();
    assert!(!requests.iter().any(|request| matches!(request, Request::CloseSession { .. })));
    drop(requests);
    assert_eq!((refused.as_str(), own(&desk).is_empty()), ("", false));
}

#[test]
fn given_command_that_waits_for_keys_when_pressing_escape_then_it_keeps_its_own_and_the_dialog_stays() {
    // Given
    let mut desk = with_dialog("side_panel");
    desk.press("enter", "enter");

    // When
    desk.press("escape", "escape");
    desk.press("cmd-alt-y", "ctrl-alt-y");
    let after_cancel = own(&desk);
    desk.press("enter", "enter");
    desk.press("cmd-alt-y", "ctrl-alt-y");

    // Then
    assert_eq!((after_cancel.as_str(), own(&desk).is_empty()), ("", false));
}

#[test]
fn given_keys_in_the_file_when_the_daemon_tells_them_then_they_count_and_what_cannot_be_is_said() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let mut value = chosen(Settings::default(), busy());
    value["settings"]["settings"]["keys"] = json!({"side_panel": ["cmd+alt+y"], "zoom": [], "fly": ["cmd+f1"]});

    // When
    desk.learns(value);
    desk.press("cmd-alt-y", "cmd-alt-y");
    let after_new = has_panel(&desk);
    desk.does(TogglePanel);

    // Then
    assert_eq!((after_new, has_panel(&desk)), (true, false));
    assert_eq!(trouble(&desk).as_deref(), Some("settings.toml: there is no command fly"));
}

#[test]
fn given_no_keys_for_the_palette_when_using_the_menu_beside_the_agents_then_it_opens_all_the_same() {
    // Given
    let settings = Settings { keys: [("go_to_anything".to_owned(), Vec::new())].into(), ..Settings::default() };
    let mut desk = desk(selected("ws_2"), chosen(settings, busy()));
    desk.settle();

    // When
    desk.press("cmd-k", "ctrl-shift-k");
    let with_keys = is_asking(&desk);
    desk.click(MouseButton::Left, MORE.0, MORE.1);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "more-menu");
    desk.click(MouseButton::Left, ANYTHING.0, ANYTHING.1);
    desk.settle();

    // Then
    shot(&mut desk.cx, desk.window.into(), "more-palette");
    assert_eq!([with_keys, is_asking(&desk)], [false, true]);
}

#[test]
fn given_change_that_is_refused_when_another_was_made_meanwhile_then_only_the_refused_one_goes_back() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.settle();
    desk.answers(refuses_to_wrap);

    // When
    desk.store.update(&mut desk.cx, |store, cx| {
        store.change_settings(|settings| settings.edit.wraps = false, cx);
        store.change_settings(|settings| settings.text = Some(130), cx);
    });
    desk.settle();
    desk.settle();

    // Then
    let now = desk.store.read_with(&desk.cx, |store, _| (store.settings.edit.wraps, store.settings.text));
    assert_eq!((now, trouble(&desk).as_deref()), ((true, Some(130)), Some("it is read-only")));
}

#[test]
fn given_switch_put_back_before_the_daemon_has_answered_when_it_tells_its_state_first_then_the_last_choice_counts() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.settle();
    let (go_on, waits) = std::sync::mpsc::channel::<()>();
    let waits = std::sync::Mutex::new(waits);
    desk.answers(move |request| {
        let Request::ChangeSettings { to, .. } = request else { return None };
        // An error means that it need not wait any more.
        let _ = waits.lock().unwrap().recv();
        let view = SettingsView { settings: (**to).clone(), is_readable: true, revision: 1, ..SettingsView::default() };
        Some(Ok(Reply::Settings(Box::new(view))))
    });
    wraps(&mut desk, false);
    wraps(&mut desk, true);
    let off = Settings { edit: EditStyle { wraps: false, ..EditStyle::default() }, ..Settings::default() };

    // When
    desk.learns(chosen(off, busy()));
    drop(go_on);
    desk.settle();
    desk.settle();

    // Then
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.edit.wraps));
    desk.asked("to have it back", is_wrapped_again);
}
