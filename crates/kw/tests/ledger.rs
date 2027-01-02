//! What the work of agents has cost and how it went, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use serde_json::Value;
use support::World;

const WEB: &str = "kw/worktrees/app/fix/packages/web";
/// Changes a file at every prompt once it may, and writes down what that took. The conversation is older than the agent.
const CLAUDE: &str = r#"#!/bin/sh
# The daemon asks it for its limits, too.
case "$*" in *--settings*) ;; *) exit 1 ;; esac
printf '\033[?2004h'
tell() { printf '{"hook_event_name":"%s","session_id":"talk-1","prompt":"p"}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
notes="$HOME/.claude/projects/web/talk-1.jsonl"
spend() {
  printf '{"type":"assistant","timestamp":"%s","message":{"id":"%s","model":"claude-opus-5-6","usage":{"output_tokens":%s}}}\n' \
    "$1" "$2" "$3" >> "$notes"
}
mkdir -p "$HOME/.claude/projects/web"
spend 2026-01-01T00:00:00.000Z old 1000000
turn=1
while :; do
  tell UserPromptSubmit
  until [ -e "$HOME/go-$turn" ]; do sleep 0.1; done
  cat "$HOME/go-$turn" >> made.txt
  until [ "$(wc -l < made.txt)" -ge "$(cat "$HOME/least" 2>/dev/null || echo 0)" ]; do sleep 0.1; done
  spend "$(date -u +%Y-%m-%dT%H:%M:%S.999Z)" "$turn" 1000
  tell Stop
  echo "finished $turn"
  read -r line
  turn=$((turn + 1))
done
"#;

fn world() -> World {
    let world = World::new();
    world.tool("claude", CLAUDE);
    world.kw("app", &["project", "add"]);
    world
}

fn until_kept(world: &World, checkpoints: usize) {
    until_kept_in(world, WEB, checkpoints);
}

fn until_kept_in(world: &World, place: &str, checkpoints: usize) {
    world.until("the files are kept", || {
        let history: Value = serde_json::from_str(&world.kw(place, &["--json", "rewind"])).unwrap();
        history["checkpoints"].as_array().unwrap().len() >= checkpoints
    });
}

fn until_told(world: &World, command: &str, wanted: &str) {
    world.until(wanted, || world.kw("app", &[command]).lines().any(|line| line == wanted));
}

#[test]
fn given_agent_in_a_subfolder_when_its_work_fails_the_check_and_is_reviewed_then_that_is_known_after_it_is_gone() {
    // Given
    let world = world();
    world.kw("app", &["check", "set", "false"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let terminal = world.id(WEB, &["agent", "start", "claude", "mend it"]);
    until_kept(&world, 1);
    std::fs::write(world.path("go-1"), "1\n2\n3\n4\n").unwrap();
    world.until_shown(&terminal, "finished 1");
    until_kept(&world, 2);

    // When
    world.run(WEB, &["check", "run"]);
    // What the user does in between is not the work of the agent.
    std::fs::write(world.path(WEB).join("mine.txt"), "a\nb\nc\n").unwrap();
    world.kw("", &["agent", "send", &terminal, "again", "--review"]);
    until_kept(&world, 3);
    std::fs::write(world.path("go-2"), "5\n").unwrap();
    world.until_shown(&terminal, "finished 2");
    until_told(&world, "score", "Claude Code  1 work  0 of 1 passed (0%)  25% changed again, 1 review");
    until_told(&world, "cost", "$0.04  fix  Claude Code $0.04");
    world.kw("", &["terminal", "close", &terminal, "--force"]);
    world.kw("app", &["worktree", "rm", "fix", "--lose", "uncommitted"]);

    // Then
    until_told(&world, "cost", "$0.04  fix  (removed)  Claude Code $0.04");
    until_told(&world, "score", "Claude Code  1 work  0 of 1 passed (0%)  25% changed again, 1 review");
}

#[test]
fn given_failed_check_after_an_edit_of_the_user_when_asking_then_it_does_not_count_for_the_agent() {
    // Given
    let world = world();
    world.kw("app", &["check", "set", "false"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let terminal = world.id(WEB, &["agent", "start", "claude", "mend it"]);
    until_kept(&world, 1);
    std::fs::write(world.path("go-1"), "1\n").unwrap();
    world.until_shown(&terminal, "finished 1");
    until_kept(&world, 2);
    until_told(&world, "score", "Claude Code  1 work  never checked  never reviewed");

    // When
    std::fs::write(world.path(WEB).join("mine.txt"), "mine\n").unwrap();
    world.run(WEB, &["check", "run"]);

    // Then
    let score = world.kw("app", &["score"]);
    assert!(score.starts_with("Claude Code  1 work  never checked  never reviewed\n"), "{score}");
}

#[test]
fn given_files_that_git_stores_in_another_form_when_checking_the_work_then_it_counts_for_the_agent() {
    // Given
    let world = world();
    std::fs::write(world.path("app/.gitattributes"), "*.txt filter=lfs\n").unwrap();
    world.git("app", &["add", ".gitattributes"]);
    world.git("app", &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "large files"]);
    world.git("app", &["config", "filter.lfs.clean", "tr a-z A-Z"]);
    world.kw("app", &["check", "set", "true"]);
    let terminal = world.id("app", &["agent", "start", "claude", "mend it"]);
    until_kept_in(&world, "app", 1);
    std::fs::write(world.path("go-1"), "large\n").unwrap();
    world.until_shown(&terminal, "finished 1");
    until_kept_in(&world, "app", 2);
    until_told(&world, "score", "Claude Code  1 work  never checked  never reviewed");

    // When
    world.run("app", &["check", "run"]);

    // Then
    until_told(&world, "score", "Claude Code  1 work  1 of 1 passed (100%)  never reviewed");
}

#[test]
fn given_two_agents_in_a_worktree_when_their_turns_end_with_the_same_files_then_the_work_counts_for_both() {
    // Given
    let world = world();
    std::fs::write(world.path("least"), "2\n").unwrap();
    world.id("app", &["agent", "start", "claude", "mend it"]);
    until_kept_in(&world, "app", 1);
    std::fs::write(world.path("app/mine.txt"), "so that the next one has a checkpoint\n").unwrap();
    world.id("app", &["agent", "start", "claude", "mend it, too"]);
    until_kept_in(&world, "app", 2);

    // When
    std::fs::write(world.path("go-1"), "1\n").unwrap();

    // Then
    until_told(&world, "score", "Claude Code  2 works  never checked  never reviewed");
}

#[test]
fn given_worker_when_it_works_on_its_task_then_the_task_has_a_price() {
    // Given
    let world = world();
    std::fs::write(world.path("go-1"), "1\n").unwrap();
    world.kw("app", &["run", "create", "Ship it"]);
    let task = world.id("app", &["task", "add", "everything about it", "--title", "Mend the login"]);

    // When
    world.kw("app", &["worker", "start", &task, "--agent", "claude"]);

    // Then
    until_told(&world, "cost", "$0.02  Mend the login");
}
