//! Checks of worktrees that the daemon runs itself, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use rstest::rstest;
use serde_json::Value;
use support::World;

/// Passes when every line of the tests is in the code.
const CHECK: &str = "cd packages/web && ! grep -vxF -f main.ts sum.test.txt";
const WEB: &str = "kw/worktrees/app/fix/packages/web";
/// Works until somebody types a line, and has finished then.
const AGENT: &str = r#"#!/bin/sh
tell() { printf '{"hook_event_name":"%s","session_id":"talk-1","prompt":"p"}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
tell UserPromptSubmit
echo ready
read -r line
tell Stop
echo finished
read -r line
"#;

/// A project with code and a test that passes, and a worktree of it.
fn world(options: &[&str]) -> World {
    let world = World::new();
    world.tool("claude", AGENT);
    std::fs::write(world.path("app/packages/web/sum.test.txt"), "one\n").unwrap();
    world.git("app", &["add", "-A"]);
    world.git("app", &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "tests"]);
    world.kw("app", &["project", "add"]);
    world.kw("app/packages/web", &[&["check", "set", CHECK], options].concat());
    world.kw("app", &["worktree", "create", "fix"]);
    world
}

fn write(world: &World, name: &str, text: &str) {
    std::fs::write(world.path(WEB).join(name), text).unwrap();
}

fn card(world: &World) -> Value {
    serde_json::from_str(&world.kw(WEB, &["--json", "check", "show"])).unwrap()
}

#[test]
fn given_edit_that_is_not_committed_when_checking_from_a_subfolder_then_it_passes_until_the_next_edit() {
    // Given
    let world = world(&[]);
    write(&world, "main.ts", "one\ntwo\n");

    // When
    let checked = world.kw(WEB, &["check", "run"]);
    world.git("kw/worktrees/app/fix", &["add", "-A"]);
    world.git(
        "kw/worktrees/app/fix",
        &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "x"],
    );
    let committed = world.kw(WEB, &["check", "show"]);
    write(&world, "main.ts", "two\n");
    let edited = world.kw(WEB, &["check", "show"]);

    // Then
    assert!(checked.contains(&format!("{CHECK}: passed in ")) && checked.contains("up to date"), "{checked}");
    assert!(committed.contains("up to date"), "{committed}");
    assert!(edited.contains("passed in ") && edited.contains("out of date: files have changed since then"), "{edited}");
}

#[test]
fn given_code_that_does_not_pass_when_checking_then_the_command_fails_and_the_output_can_be_read() {
    // Given
    let world = world(&[]);
    write(&world, "main.ts", "two\n");

    // When
    let out = world.run(WEB, &["check", "run"]);

    // Then
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text.contains("failed with 1 after") && text.contains("output: kw terminal read ses_"), "{text}");
}

#[rstest]
#[case::the_change_makes_them_pass("one\ntwo\n", "one\ntwo\n", "The new tests fail without the change")]
#[case::they_would_pass_anyway("one\ntwo\n", "one\n\u{6f}ne\n", "The new tests also pass without the change")]
#[case::no_new_test("one\ntwo\n", "one\n", "No test file has changed")]
fn given_change_with_tests_when_trying_these_with_the_old_code_then_it_shows_what_they_are_worth(
    #[case] code: &str,
    #[case] tests: &str,
    #[case] expected: &str,
) {
    // Given
    let world = world(&["--swap", "--setup", "test -f packages/web/main.ts && test ! -e packages/web/new.ts"]);
    write(&world, "main.ts", code);
    write(&world, "new.ts", "x\n");
    write(&world, "sum.test.txt", tests);

    // When
    let checked = world.kw(WEB, &["check", "run"]);

    // Then
    assert!(checked.contains(expected), "{checked}");
    assert!(checked.contains("up to date"), "{checked}");
}

#[test]
fn given_old_code_that_cannot_be_prepared_when_swapping_then_nothing_is_claimed() {
    // Given
    let world = world(&["--swap", "--setup", "exit 3"]);
    write(&world, "main.ts", "one\ntwo\n");
    write(&world, "sum.test.txt", "two\n");

    // When
    let checked = world.kw(WEB, &["check", "run"]);

    // Then
    assert!(checked.contains("Not clear: the command that prepares a copy did not succeed"), "{checked}");
}

#[test]
fn given_project_that_is_checked_by_itself_when_an_agent_has_finished_then_its_worktree_is_checked_once() {
    // Given
    let world = world(&["--auto"]);
    write(&world, "main.ts", "one\ntwo\n");
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "ready");
    let at_work = card(&world);

    // When
    world.kw("", &["terminal", "send", &terminal, "go", "--enter"]);

    // Then
    world.until("the worktree is checked", || card(&world)["evidence"]["ending"] == "passed");
    assert_eq!(at_work["evidence"], Value::Null);
    let state: Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let checks = state["sessions"].as_array().unwrap().iter().filter(|session| session["name"] == "Check");
    assert_eq!(checks.count(), 1);
}

#[test]
fn given_agent_in_a_terminal_when_it_wants_to_change_how_the_project_is_checked_then_it_is_refused() {
    // Given
    let world = world(&[]);
    let tries = "#!/bin/sh\n\"$KILLERWHALE_CLI\" check set 'true' 2>&1; echo tried; read -r line\n";
    world.tool("claude", tries);

    // When
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "tried");

    // Then
    let state: Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    assert_eq!(state["plans"][0]["command"], CHECK);
}

#[test]
fn given_check_that_somebody_stops_when_it_ends_then_that_is_not_taken_for_a_failure() {
    // Given
    let world = world(&[]);
    world.kw("app", &["check", "set", "echo begun; sleep 60"]);
    world.kw(WEB, &["check", "run", "--no-wait"]);
    let session = || {
        let state: Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
        let mut sessions = state["sessions"].as_array().unwrap().clone().into_iter();
        sessions.find(|session| session["name"] == "Check").map(|session| session["id"].as_str().unwrap().to_owned())
    };
    world.until("the check runs", || session().is_some());
    let session = session().unwrap();
    world.until_shown(&session, "begun");

    // When
    world.kw("", &["terminal", "stop", &session]);

    // Then
    world.until("it has ended", || card(&world)["evidence"]["ending"] == "cut_off");
    assert_eq!(card(&world)["stage"], Value::Null);
}
