//! Agents that go on for another one, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use serde_json::Value;
use support::World;

const WEB: &str = "app/packages/web";
/// Has answered one request, and writes that down as the real one does.
const CLAUDE: &str = r#"#!/bin/sh
# The daemon asks it for its limits, too.
case "$*" in *--settings*) ;; *) exit 1 ;; esac
tell() { printf '{"hook_event_name":"%s","session_id":"talk-1","prompt":"p"}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
printf '%s\n' "$@" >> "$HOME/claude.txt"
project="$HOME/.claude/projects/$(pwd -P | tr -c 'A-Za-z0-9\n' -)"
mkdir -p "$project"
if [ -e "$HOME/silent" ]; then notes=/dev/null; else notes="$project/talk-1.jsonl"; fi
cat >> "$notes" <<'END'
{"type":"user","message":{"content":"mend the $(login) 'now'"}}
{"type":"assistant","message":{"id":"1","model":"m","content":[{"type":"text","text":"The redirect is wrong."}]}}
END
tell UserPromptSubmit
echo working
if [ -e "$HOME/works" ]; then read -r line; fi
tell Stop
echo finished
read -r line
"#;
const CODEX: &str = r#"#!/bin/sh
pwd > "$HOME/codex.txt"
printf '%s\n' "$@" >> "$HOME/codex.txt"
echo "codex is here"
read -r line
"#;

fn world() -> World {
    let world = World::new();
    world.tool("claude", CLAUDE);
    world.tool("codex", CODEX);
    world.kw("app", &["project", "add"]);
    world
}

fn state(world: &World) -> Value {
    serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap()
}

fn alive_in(world: &World, terminal: &str) -> Vec<String> {
    let state = state(world);
    let own = state["agents"].as_array().unwrap().iter();
    let own = own.filter(|agent| agent["session"] == *terminal && agent["ended_at"].is_null());
    own.map(|agent| agent["kind"].as_str().unwrap().to_owned()).collect()
}

fn told(world: &World, name: &str) -> String {
    std::fs::read_to_string(world.path(name)).unwrap()
}

#[test]
fn given_agent_in_a_subfolder_that_rests_when_another_takes_over_then_it_knows_the_talk_and_is_in_the_same_place() {
    // Given
    let world = world();
    let terminal = world.id(WEB, &["agent", "start", "claude", "mend it"]);
    world.until_shown(&terminal, "finished");

    // When
    let same = world.id("", &["agent", "replace", &terminal, "codex", "Use the new router."]);

    // Then
    world.until_shown(&terminal, "codex is here");
    let told = told(&world, "codex.txt");
    assert_eq!((same, alive_in(&world, &terminal)), (terminal, vec!["codex".to_owned()]));
    assert!(told.starts_with(&world.path(WEB).display().to_string()), "{told}");
    assert!(told.contains("mend the $(login) 'now'") && told.contains("The redirect is wrong."), "{told}");
    assert!(told.contains("## What the user adds now\n\nUse the new router."), "{told}");
}

#[test]
fn given_agent_when_another_model_goes_on_then_it_has_the_same_conversation() {
    // Given
    let world = world();
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "finished");

    // When
    world.kw("", &["agent", "replace", &terminal, "claude", "--model", "small"]);

    // Then
    world.until("the next one runs", || told(&world, "claude.txt").contains("small"));
    let told = told(&world, "claude.txt");
    assert!(told.contains("--resume\ntalk-1\n--model\nsmall\n"), "{told}");
}

#[test]
fn given_agent_that_works_when_another_shall_take_over_then_it_goes_on_unless_the_user_insists() {
    // Given
    let world = world();
    std::fs::write(world.path("works"), "").unwrap();
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "working");
    world.until_listed("working");

    // When
    let refusal = world.refusal("", &["agent", "replace", &terminal, "codex"]);
    let before = alive_in(&world, &terminal);
    world.kw("", &["agent", "replace", &terminal, "codex", "--force"]);

    // Then
    assert!(refusal.contains("Claude Code works, and its turn would be cut off; --force does it"), "{refusal}");
    assert_eq!(before, ["claude"]);
    world.until_shown(&terminal, "codex is here");
}

#[test]
fn given_program_in_the_background_of_the_terminal_when_another_shall_take_over_then_the_user_is_asked() {
    // Given
    let world = world();
    let terminal = world.id(WEB, &["terminal", "create"]);
    world.kw("", &["terminal", "send", &terminal, "sleep 600 & claude --settings x", "--enter"]);
    world.until_shown(&terminal, "finished");
    world.until("the agent is found", || !alive_in(&world, &terminal).is_empty());

    // When
    let refusal = world.refusal("", &["agent", "replace", &terminal, "codex"]);
    let before = alive_in(&world, &terminal);
    world.kw("", &["agent", "replace", &terminal, "codex", "--force"]);

    // Then
    assert!(refusal.contains("sleep runs in its terminal, too, and would be ended"), "{refusal}");
    assert_eq!(before, ["claude"]);
    world.until_shown(&terminal, "codex is here");
}

#[test]
fn given_request_that_the_system_would_not_pass_on_when_another_shall_take_over_then_the_first_one_stays() {
    // Given
    let world = world();
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "finished");

    // When
    let refusal = world.refusal("", &["agent", "replace", &terminal, "codex", &"x".repeat(130_000)]);

    // Then
    assert!(refusal.contains("what the next one would be told is too long"), "{refusal}");
    assert_eq!(alive_in(&world, &terminal), ["claude"]);
}

#[test]
fn given_talk_that_cannot_be_read_when_another_takes_over_then_it_is_told_what_the_terminal_shows() {
    // Given
    let world = world();
    std::fs::write(world.path("silent"), "").unwrap();
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "finished");

    // When
    world.kw("", &["agent", "replace", &terminal, "codex"]);

    // Then
    world.until_shown(&terminal, "codex is here");
    let told = told(&world, "codex.txt");
    assert!(told.contains("Its conversation could not be read") && told.contains("working\nfinished"), "{told}");
}

#[test]
fn given_agent_when_the_next_one_would_be_the_same_then_it_does_not_end() {
    // Given
    let world = world();
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "finished");

    // When
    let same = world.refusal("", &["agent", "replace", &terminal, "claude"]);

    // Then
    assert!(same.contains("choose another agent, or another model"), "{same}");
    assert_eq!(alive_in(&world, &terminal), ["claude"]);
}
