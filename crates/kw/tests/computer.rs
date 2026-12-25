//! `kw computer` with the real process for windows. Nothing here reads a window or asks the user for anything.

mod support;

use std::os::unix::fs::PermissionsExt as _;

use rstest::rstest;
use serde_json::Value;
use support::World;

/// Ends an application.
const QUITS: &str = if cfg!(target_os = "macos") { "cmd+q" } else { "ctrl+q" };

#[test]
fn given_daemon_when_asking_what_the_desktop_can_do_then_its_own_process_answers() {
    // Given
    let world = World::new();

    // When
    let output = world.run("app/packages/web", &["--json", "computer", "capabilities"]);

    // Then
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(answer["capabilities"]["platform"], std::env::consts::OS);
    let folder = std::fs::metadata(world.path("kw/computer")).unwrap();
    assert_eq!(folder.permissions().mode() & 0o777, 0o700);
}

#[rstest]
#[case::two_places(&["click", "--app", "x", "--element-index", "1", "--x", "2", "--y", "3"])]
#[case::no_place(&["click", "--app", "x"])]
#[case::half_a_point(&["click", "--app", "x", "--x", "2"])]
#[case::nothing_to_wait_for(&["wait", "--app", "x"])]
#[case::two_conditions(&["wait", "--app", "x", "--text", "a", "--enabled", "b"])]
#[case::two_windows(&["get-app-state", "--app", "x", "--window-id", "1", "--window-index", "0"])]
#[case::two_owners(&["list-apps", "--session", "a", "--worktree", "b"])]
#[case::no_pages(&["scroll", "--app", "x", "--element-index", "1", "--direction", "up", "--pages", "0"])]
#[case::too_many_clicks(&["click", "--app", "x", "--element-index", "1", "--click-count", "4"])]
#[case::text_twice(&["type-text", "--app", "x", "--text", "a", "--text-stdin"])]
fn given_options_that_do_not_fit_together_when_running_then_nothing_is_asked(#[case] args: &[&str]) {
    // Given
    let world = World::new();
    let args: Vec<_> = ["computer"].iter().chain(args).copied().collect();

    // When
    let output = world.run("app", &args);

    // Then
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!world.path("kw/daemon.sock").exists());
}

#[test]
fn given_key_that_ends_an_app_when_pressing_it_then_it_is_refused_with_next_steps() {
    // Given
    let world = World::new();

    // When
    let output = world.run("app", &["--json", "computer", "hotkey", "--app", "NoSuchApp-7f3a", "--key", QUITS]);

    // Then
    let refusal: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!((output.status.code(), &refusal["code"]), (Some(1), &Value::from("system_shortcut_blocked")));
    assert_eq!(refusal["may_have_happened"], false);
    assert!(refusal["next_steps"][0].as_str().unwrap().contains("Do not retry"), "{refusal}");
}

/// The process has no other way to tell what is wrong than in an answer.
#[test]
fn given_link_in_the_place_of_the_pictures_when_asking_then_the_answer_says_so_until_it_is_gone() {
    // Given
    let world = World::new();
    std::fs::create_dir_all(world.path("elsewhere")).unwrap();
    std::fs::create_dir_all(world.path("kw")).unwrap();
    std::os::unix::fs::symlink(world.path("elsewhere"), world.path("kw/computer")).unwrap();

    // When
    let output = world.run("app", &["--json", "computer", "capabilities"]);
    std::fs::remove_file(world.path("kw/computer")).unwrap();
    let after = world.run("app", &["--json", "computer", "capabilities"]);

    // Then
    assert!(after.status.success(), "{after:?}");
    let refusal: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!((&refusal["code"], &refusal["may_have_happened"]), (&"not_ready".into(), &false.into()));
    assert!(refusal["message"].as_str().unwrap().contains("it is a link"), "{refusal}");
}

#[test]
fn given_agent_that_does_not_know_the_commands_when_it_asks_for_the_guide_then_it_is_told_not_to_take_the_screen() {
    // Given
    let world = World::new();

    // When
    let output = world.run("app", &["computer", "guide"]);

    // Then
    let guide = String::from_utf8(output.stdout).unwrap();
    assert!(guide.contains("get-app-state") && guide.contains("Never add `--restore-window` on your own"), "{guide}");
}
