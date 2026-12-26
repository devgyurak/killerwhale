//! The window comes back as it was.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]
#![allow(dead_code, reason = "shared fakes")]

mod support;

use std::collections::BTreeSet;
use std::sync::Arc;

use kw_app::ports::{Change, Store};
use kw_app::ui::Window;
use kw_core::id::{SessionId, WorkspaceId};
use kw_core::ui::Ui;
use support::MemoryStore;

fn ui_of(workspaces: &[&str]) -> Ui {
    let mut ui = Ui { sidebar_width: Some(280), ..Ui::default() };
    for id in workspaces {
        ui.layout(&WorkspaceId::new(*id), &[SessionId::new("ses_1")]);
    }
    ui
}

#[test]
fn given_saved_window_when_the_daemon_starts_again_then_it_is_back_without_forgotten_workspaces() {
    // Given
    let store = Arc::new(MemoryStore::default());
    let known = BTreeSet::from([WorkspaceId::new("ws_1")]);
    Window::open(store.clone()).save(ui_of(&["ws_1", "ws_gone"]), &known).unwrap();

    // When
    let ui = Window::open(store).ui();

    // Then
    assert_eq!(ui, ui_of(&["ws_1"]));
}

#[test]
fn given_unreadable_window_when_the_daemon_starts_then_it_starts_with_an_empty_one() {
    // Given
    let store = Arc::new(MemoryStore::default());
    store.commit(&[Change::Put { kind: "ui", id: "window".into(), json: "{".into() }]).unwrap();

    // When
    let ui = Window::open(store).ui();

    // Then
    assert_eq!(ui, Ui::default());
}

#[test]
fn given_layout_whose_focus_is_nowhere_when_a_window_saves_it_then_new_tabs_have_a_place_all_the_same() {
    // Given
    let (window, id) = (Window::open(Arc::new(MemoryStore::default())), WorkspaceId::new("ws_1"));
    let json = r#"{"layouts":{"ws_1":{"root":{"group":{"id":0,"tabs":[],"active":0}},"focus":9,"next":1}}}"#;
    let ui: Ui = serde_json::from_str(json).unwrap();

    // When
    window.save(ui, &BTreeSet::from([id.clone()])).unwrap();

    // Then
    let mut saved = window.ui();
    assert_eq!(saved.layout(&id, &[SessionId::new("ses_1")]).tabs().count(), 1);
}
