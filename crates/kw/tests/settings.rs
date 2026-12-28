//! What the user has chosen, through a real daemon and the file they may edit.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::io::{Read as _, Write as _};
use std::path::Path;

use kw_app::api::{Reply, Request, SettingsView};
use kw_app::ports::{Change, Store};
use kw_core::agent::HookWord;
use kw_core::radar::RadarMode;
use kw_core::settings::Settings;
use kw_store::SqliteStore;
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

fn hook_word(world: &World) -> HookWord {
    match world.client().request(&Request::State).unwrap() {
        Reply::State(state) => state.hook_word,
        other => panic!("{other:?}"),
    }
}

fn answer_hooks(world: &World, wanted: bool) {
    world.client().request(&Request::AnswerHooks { wanted }).unwrap();
}

#[test]
fn given_new_user_when_they_have_heard_of_hooks_then_installed_agents_get_them_and_not_before() {
    // Given
    let world = world_with_usual_folder("");
    world.kw("", &["status"]);
    // A daemon that started later has given them to somebody who knows, so this one has had its turn, too.
    let other = world_with_usual_folder("");
    other.kw("", &["status"]);
    answer_hooks(&other, true);
    other.until("somebody else has hooks", || other.path(".codex/hooks.json").exists());
    let before = (hook_word(&world), world.path(".claude/settings.json").exists());

    // When
    answer_hooks(&world, true);

    // Then
    world.until("Claude Code has hooks", || world.path(".claude/settings.json").exists());
    world.until("Codex has hooks", || world.path(".codex/hooks.json").exists());
    assert_eq!((before, hook_word(&world)), ((HookWord::Waits, false), HookWord::Told));
}

#[test]
fn given_new_user_when_they_leave_hooks_off_then_the_ones_they_added_themselves_stay() {
    // Given
    let world = world_with_usual_folder("");
    world.kw("", &["hooks", "install", "codex"]);
    world.kw("", &["status"]);

    // When
    // As with "Back" in the first questions.
    answer_hooks(&world, false);
    answer_hooks(&world, false);

    // Then
    assert_eq!((hook_word(&world), adds_hooks(&world)), (HookWord::Told, false));
    assert!(world.path(".codex/hooks.json").exists());
    assert!(
        std::fs::read_to_string(world.path("kw/settings.toml")).unwrap().ends_with("[agents]\nadd_hooks = false\n")
    );
}

/// What `kw status` prints where somebody reads its errors in a terminal.
fn read_in_a_terminal(world: &World) -> String {
    let outer = rustix::pty::openpt(rustix::pty::OpenptFlags::RDWR | rustix::pty::OpenptFlags::NOCTTY).unwrap();
    // A program that keeps it would never hear that this test has ended.
    rustix::io::fcntl_setfd(&outer, rustix::io::FdFlags::CLOEXEC).unwrap();
    rustix::pty::grantpt(&outer).unwrap();
    rustix::pty::unlockpt(&outer).unwrap();
    let name = rustix::pty::ptsname(&outer, Vec::new()).unwrap();
    let inner = std::fs::File::options().read(true).write(true).open(Path::new(name.to_str().unwrap())).unwrap();
    let mut command = world.command(&world.path(""), &["status"]);
    let out = command.stdin(inner.try_clone().unwrap()).stderr(inner.try_clone().unwrap()).output().unwrap();
    assert!(out.status.success());
    (&inner).write_all(b"the end").unwrap();
    let (mut outer, mut seen, mut buffer) = (std::fs::File::from(outer), String::new(), [0; 1024]);
    while !seen.contains("the end") {
        let size = outer.read(&mut buffer).unwrap();
        seen.push_str(&String::from_utf8_lossy(&buffer[..size]));
    }
    seen
}

#[test]
fn given_user_without_the_window_when_they_first_read_a_command_in_a_terminal_then_it_tells_them_once() {
    // Given
    let world = world_with_usual_folder("");
    world.kw("", &["status"]);
    let unread = hook_word(&world);

    // When
    let first = read_in_a_terminal(&world);
    let second = read_in_a_terminal(&world);

    // Then
    assert!(first.contains("adds hooks") && first.contains("kw hooks off"), "{first}");
    assert_eq!((unread, second.as_str(), hook_word(&world)), (HookWord::Waits, "the end", HookWord::Told));
}

/// As versions did that said nothing about it: somebody who has used one has a project, and their agents have hooks.
fn world_of_an_earlier_version() -> World {
    let world = world_with_usual_folder("");
    std::fs::create_dir_all(world.path(".claude")).unwrap();
    std::fs::write(world.path(".claude/settings.json"), OF_THE_USER).unwrap();
    world.kw("", &["project", "add", "app"]);
    answer_hooks(&world, true);
    world.until("Codex has hooks", || world.path(".codex/hooks.json").exists());
    world.kw("", &["daemon", "stop"]);
    let store = SqliteStore::open(&world.path("kw/state.db")).unwrap();
    store.commit(&[Change::Delete { kind: "word", id: "hooks".into() }]).unwrap();
    world
}

const OF_THE_USER: &str = "{\"model\":   \"opus\"}\n";

#[test]
fn given_user_of_an_earlier_version_when_they_do_not_want_hooks_then_the_settings_are_as_they_were_before_us() {
    // Given
    let world = world_of_an_earlier_version();
    world.kw("", &["status"]);
    let before = hook_word(&world);

    // When
    world.kw("", &["hooks", "off"]);

    // Then
    assert_eq!((before, hook_word(&world), adds_hooks(&world)), (HookWord::Owed, HookWord::Told, false));
    assert_eq!(std::fs::read_to_string(world.path(".claude/settings.json")).unwrap(), OF_THE_USER);
    assert!(!world.path(".codex/hooks.json").exists());
}

#[test]
fn given_earlier_version_that_left_nothing_but_hooks_when_the_user_does_not_want_them_then_they_are_gone() {
    // Given
    let world = world_of_an_earlier_version();
    let store = SqliteStore::open(&world.path("kw/state.db")).unwrap();
    let traces = ["ui", "project", "session", "agent"].map(|kind| (kind, store.load(kind).unwrap()));
    let traces =
        traces.into_iter().flat_map(|(kind, all)| all.into_iter().map(move |(id, _)| Change::Delete { kind, id }));
    store.commit(&traces.collect::<Vec<_>>()).unwrap();
    drop(store);
    world.kw("", &["status"]);
    let before = hook_word(&world);

    // When
    world.kw("", &["hooks", "off"]);

    // Then
    assert_eq!((before, world.path(".codex/hooks.json").exists()), (HookWord::Owed, false));
}

#[test]
fn given_hooks_that_were_left_off_when_turning_them_on_at_once_then_agents_get_them() {
    // Given
    let world = world_of_an_earlier_version();
    world.kw("", &["hooks", "off"]);

    // When
    std::fs::write(world.path("kw/settings.toml"), "").unwrap();

    // Then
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
