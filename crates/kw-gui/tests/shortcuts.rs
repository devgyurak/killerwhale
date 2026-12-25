//! Keys the user chooses, in the dialog and in the file.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::Request;
use kw_core::settings::Settings;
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
