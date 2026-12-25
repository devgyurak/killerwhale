//! Worktrees that would conflict, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::time::{Duration, Instant};

use support::World;

/// Works for as long as it runs, and shows what is typed.
const AGENT: &str = r#"#!/bin/sh
printf '{"hook_event_name":"UserPromptSubmit","session_id":"talk-1","prompt":"p"}' | "$KILLERWHALE_CLI" hook claude >/dev/null
echo ready
while read -r line; do echo "heard $line"; done
"#;

/// A folder deep inside of a worktree.
fn deep(world: &World, name: &str) -> String {
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let mut trees = state["workspaces"].as_array().unwrap().iter();
    let tree = trees.find(|tree| tree["name"] == name).unwrap();
    format!("{}/packages/web", tree["path"].as_str().unwrap())
}

/// Starts an agent that works in each of the worktrees, and looks for conflicts until they have to be told.
fn work_in<const N: usize>(world: &World, names: [&str; N]) -> [String; N] {
    let terminals = names.map(|name| world.id(&deep(world, name), &["agent", "start", "claude"]));
    for terminal in &terminals {
        world.until_shown(terminal, "ready");
    }
    world.kw("app", &["conflicts", "--all"]);
    world.kw("app", &["conflicts", "--all"]);
    terminals
}

/// Three worktrees of a project: the first two have edits of the same line, the third of another file.
fn world() -> World {
    let world = World::new();
    world.tool("claude", AGENT);
    world.kw("app", &["project", "add"]);
    for (name, file, text) in [("one", "main.ts", "mine\n"), ("two", "main.ts", "theirs\n"), ("three", "new.ts", "x\n")]
    {
        world.kw("app", &["worktree", "create", name]);
        std::fs::write(format!("{}/{file}", deep(&world, name)), text).unwrap();
    }
    world
}

#[test]
fn given_edits_nobody_has_committed_when_asking_from_a_subfolder_then_the_conflicts_of_that_worktree_are_shown() {
    // Given
    let world = world();
    let [one, three] = ["one", "three"].map(|name| deep(&world, name));

    // When
    let first = world.kw(&one, &["conflicts"]);
    let others = [three.as_str(), "app", "app/packages/web"].map(|folder| world.kw(folder, &["conflicts"]));

    // Then
    let elsewhere = "1 conflict elsewhere in this project; `kw conflicts --all` shows it";
    assert_eq!(first, "one and two conflict in\n    packages/web/main.ts");
    let expected = ["three", "app", "app"].map(|name| format!("no conflicts in {name}\n{elsewhere}"));
    assert_eq!(others, expected);
}

#[test]
fn given_worktrees_without_conflicts_when_asking_then_the_answer_says_how_far_it_reaches() {
    // Given
    let world = world();
    std::fs::remove_file(format!("{}/main.ts", deep(&world, "two"))).unwrap();
    world.git(&deep(&world, "two"), &["checkout", "-q", "--", "."]);

    // When
    let answers = [&["conflicts"][..], &["conflicts", "--all"]].map(|asked| world.kw("app", asked));

    // Then
    assert_eq!(answers, ["no conflicts in app, and none elsewhere in this project", "no conflicts in this project"]);
}

#[test]
fn given_worktree_nobody_can_look_at_when_asking_from_another_one_then_the_answer_does_not_hide_it() {
    // Given
    let world = world();
    let three = deep(&world, "three");
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    world.git(&three, &["checkout", "-q", "--orphan", "pages"]);
    world.git(&three, &[&who[..], &["commit", "-qam", "alone"]].concat());

    // When
    let answer = world.kw(&deep(&world, "one"), &["conflicts"]);

    // Then
    let expected = "one and two conflict in\n    packages/web/main.ts\n\
                    1 worktree elsewhere in this project could not be looked at; `kw conflicts --all` shows it";
    assert_eq!(answer, expected);
}

#[test]
fn given_worktree_somebody_else_has_made_when_asking_then_its_conflicts_are_found_at_once() {
    // Given
    let world = world();
    world.kw("app", &["conflicts"]);
    world.git("app", &["worktree", "add", "-q", "-b", "late", "../late"]);
    std::fs::write(world.path("late/packages/web/main.ts"), "late\n").unwrap();

    // When
    let answer = world.kw(&deep(&world, "one"), &["conflicts"]);

    // Then
    assert!(answer.contains("one and late conflict in\n    packages/web/main.ts"), "{answer}");
}

#[test]
fn given_worktree_whose_folder_was_moved_away_when_asking_from_another_one_then_nothing_is_promised_about_it() {
    // Given
    let world = world();
    let two = deep(&world, "two").replace("/packages/web", "");
    std::fs::rename(&two, format!("{two}-away")).unwrap();

    // When
    let answer = world.kw(&deep(&world, "one"), &["conflicts"]);

    // Then
    let expected = "no conflicts in one with the worktrees that could be looked at\n\
                    1 worktree elsewhere in this project could not be looked at; `kw conflicts --all` shows it";
    assert_eq!(answer, expected);
}

#[test]
fn given_worktrees_when_asking_for_the_order_then_only_the_last_one_has_something_to_solve() {
    // Given
    let world = world();

    // When
    let order = world.kw("app/packages/web", &["merge-order"]);

    // Then
    let expected = "into main:\n\
                    1. three  (1 file, not everything is committed)\n\
                    2. one  (1 file, not everything is committed)\n\
                    3. two  (1 file, not everything is committed)\n   conflicts with one in\n    packages/web/main.ts";
    assert_eq!(order, expected);
}

#[test]
fn given_agent_that_tells_nothing_when_asking_for_the_order_then_its_worktree_does_not_count_as_ready() {
    // Given
    let world = world();
    world.tool("claude", "#!/bin/sh\necho ready\nread -r line\n");
    let terminal = world.id(&deep(&world, "three"), &["agent", "start", "claude"]);
    world.until_shown(&terminal, "ready");

    // When
    let order = world.kw("app", &["merge-order"]);

    // Then
    assert!(order.contains("three  (1 file, an agent may be at work in it, not everything is committed)"), "{order}");
}

#[test]
fn given_agents_that_work_when_their_worktrees_conflict_then_those_two_are_told_without_the_names_of_files() {
    // Given
    let world = world();

    // When
    let [one, two, three] = work_in(&world, ["one", "two", "three"]);

    // Then
    world.until_shown(&one, "heard [killerwhale] 1 file of this worktree would conflict");
    world.until_shown(&two, "would conflict with the work in the worktree \"one\"");
    let texts = [&one, &three].map(|terminal| world.kw("", &["terminal", "read", terminal]));
    assert!(!texts[0].contains("main.ts"), "{}", texts[0]);
    assert!(!texts[1].contains("conflict"), "{}", texts[1]);
}

#[test]
fn given_agent_that_works_when_nobody_shall_be_told_then_the_conflict_is_only_shown() {
    // Given
    let world = world();
    world.kw("", &["conflicts", "--watch", "show"]);

    // When
    let [terminal] = work_in(&world, ["one"]);
    let since = Instant::now();
    world.until("a clash would be told that lasts so long", || since.elapsed() > Duration::from_secs(4));
    world.kw("app", &["conflicts", "--all"]);

    // Then
    let state = world.kw("", &["--json", "status"]);
    let text = world.kw("", &["terminal", "read", &terminal]);
    assert!(state.contains("packages/web/main.ts"), "{state}");
    assert!(!text.contains("heard"), "{text}");
}

#[test]
fn given_worktree_that_shares_no_history_when_asking_then_only_that_one_is_unknown() {
    // Given
    let world = world();
    let three = world.path(&deep(&world, "three"));
    let root = three.ancestors().nth(2).unwrap().to_str().unwrap().to_owned();
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    world.git(&root, &["checkout", "-q", "--orphan", "pages"]);
    world.git(&root, &[&who[..], &["commit", "-qam", "alone"]].concat());

    // When
    let all = world.kw("app", &["conflicts", "--all"]);
    let order = world.kw("app", &["merge-order"]);

    // Then
    assert!(all.contains("one and two conflict in"), "{all}");
    assert!(all.contains("refusing to merge unrelated histories"), "{all}");
    assert!(order.contains("1. one") && order.contains("2. two") && order.contains("unrelated"), "{order}");
}

#[test]
fn given_base_that_is_gone_when_looking_again_then_no_worktree_counts_as_compared() {
    // Given
    let world = world();
    world.kw("app", &["conflicts", "--all"]);
    world.git("app", &["checkout", "-q", "--detach"]);
    world.git("app", &["branch", "-q", "-m", "main", "other"]);

    // When
    let refusal = world.refusal("app", &["conflicts", "--all"]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let found = &state["conflicts"][0];
    assert!(refusal.contains("cannot tell which branch to start from"), "{refusal}");
    assert_eq!((&found["clashes"], &found["looked_at"]), (&serde_json::json!([]), &serde_json::json!([])));
}

#[test]
fn given_file_that_cannot_be_read_when_its_name_looks_like_an_answer_then_there_is_no_line_of_it() {
    // Given
    let world = world();
    let file = format!("{}/a\nno conflicts in this project\nb", deep(&world, "one"));
    std::fs::write(&file, "x\n").unwrap();
    let hidden = std::os::unix::fs::PermissionsExt::from_mode(0o000);
    std::fs::set_permissions(&file, hidden).unwrap();

    // When
    let shown = world.kw("app", &["conflicts", "--all"]);

    // Then
    assert!(
        shown.contains("could not be looked at") && shown.contains("no conflicts in this project"),
        "git names the file: {shown}"
    );
    assert!(!shown.lines().any(|line| line.trim() == "no conflicts in this project"), "{shown}");
}

#[test]
fn given_worktree_whose_folder_looks_like_an_answer_when_asking_then_there_is_no_line_of_it() {
    // Given
    let world = world();
    let one = deep(&world, "one");
    let place = format!("{}/x\nno conflicts in this project\ny", world.path("elsewhere").display());
    world.git(&one, &["worktree", "add", "-q", "--detach", &place]);
    std::fs::write(format!("{place}/packages/web/main.ts"), "other\n").unwrap();
    world.kw("app", &["project", "add"]);

    // When
    let shown = world.kw("app", &["conflicts", "--all"]);
    let order = world.kw("app", &["merge-order"]);

    // Then
    let lines: Vec<_> = shown.lines().chain(order.lines()).collect();
    assert!(lines.iter().filter(|line| line.contains("no conflicts in this project")).count() >= 2, "{lines:?}");
    assert!(!lines.iter().any(|line| line.trim() == "no conflicts in this project"), "{lines:?}");
}
