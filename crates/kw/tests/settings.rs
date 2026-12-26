//! What the user has chosen, through a real daemon and the file they may edit.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Reply, Request, SettingsView};
use kw_core::radar::RadarMode;
use kw_core::settings::Settings;
use support::World;

fn settings(world: &World) -> SettingsView {
    match world.client().request(&Request::State).unwrap() {
        Reply::State(state) => state.settings,
        other => panic!("{other:?}"),
    }
}

/// As the window does when the user has chosen a size.
fn choose(world: &World, text: u16) -> Result<Reply, String> {
    let from = settings(world).settings;
    let to = Settings { text: Some(text), ..from.clone() };
    let request = Request::ChangeSettings { from: Box::new(from), to: Box::new(to) };
    world.client().request(&request).map_err(|e| e.to_string())
}

#[test]
fn given_file_the_user_has_edited_when_the_window_changes_something_then_the_rest_of_the_file_stays() {
    // Given
    let world = World::new();
    world.kw("", &["status"]);
    let file = world.path("kw/settings.toml");
    std::fs::write(&file, "# mine\ntext_size = 115\n\n[keys]\nsplit_right = \"cmd+shift+r\"\n").unwrap();
    world.until("the file is read", || settings(&world).settings.text == Some(115));

    // When
    choose(&world, 130).unwrap();

    // Then
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(text, "# mine\ntext_size = 130\n\n[keys]\nsplit_right = \"cmd+shift+r\"\n");
    assert_eq!(settings(&world).settings.keys["split_right"], ["cmd+shift+r"]);
}

#[test]
fn given_file_that_is_broken_when_the_window_changes_something_then_the_file_and_the_last_settings_stay() {
    // Given
    let world = World::new();
    world.kw("", &["status"]);
    let file = world.path("kw/settings.toml");
    std::fs::write(&file, "text_size = 115\n").unwrap();
    world.until("the file is read", || settings(&world).settings.text == Some(115));
    std::fs::write(&file, "text_size = = 150\n").unwrap();
    world.until("the file is broken", || !settings(&world).is_readable);

    // When
    let changed = choose(&world, 130);

    // Then
    assert!(changed.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "text_size = = 150\n");
    assert_eq!(settings(&world).settings.text, Some(115));
}

#[test]
fn given_no_file_when_choosing_what_is_so_already_then_none_is_made() {
    // Given
    let world = World::new();
    world.kw("", &["status"]);

    // When
    world.client().request(&Request::WatchConflicts { mode: RadarMode::Tell }).unwrap();

    // Then
    assert!(!world.path("kw/settings.toml").exists());
}
