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

fn adds_hooks(world: &World) -> bool {
    match world.client().request(&Request::State).unwrap() {
        Reply::State(state) => state.adds_hooks,
        other => panic!("{other:?}"),
    }
}

/// Agents have our hooks in their own settings once the daemon runs with the usual data folder.
fn world_with_usual_folder(settings: &str) -> World {
    let world = World::new();
    std::fs::create_dir_all(world.path("kw")).unwrap();
    std::fs::write(world.path("kw/settings.toml"), settings).unwrap();
    std::os::unix::fs::symlink("kw", world.path(".killerwhale")).unwrap();
    world
}

#[test]
fn given_usual_data_folder_when_the_daemon_starts_then_installed_agents_get_hooks() {
    // Given
    let world = world_with_usual_folder("");

    // When
    world.kw("", &["status"]);

    // Then
    world.until("Claude Code has hooks", || world.path(".claude/settings.json").exists());
    world.until("Codex has hooks", || world.path(".codex/hooks.json").exists());
}

#[test]
fn given_automatic_hooks_that_are_off_when_turning_them_on_then_agents_get_them_except_where_they_were_removed() {
    // Given
    let world = world_with_usual_folder("[agents]\nadd_hooks = false\n");
    world.kw("", &["hooks", "remove", "claude"]);
    world.kw("", &["status"]);
    let before = (adds_hooks(&world), world.path(".codex/hooks.json").exists());

    // When
    std::fs::write(world.path("kw/settings.toml"), "[agents]\nadd_hooks = true\n").unwrap();
    // Claude Code comes before it.
    world.until("Codex has hooks", || world.path(".codex/hooks.json").exists());

    // Then
    assert_eq!((before, adds_hooks(&world)), ((false, false), true));
    assert!(!world.path(".claude/settings.json").exists());
}
