//! What has happened while nobody looked, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Caller, Request};
use kw_core::id::{SessionId, WorkspaceId};
use kw_ipc::{Client, Endpoint};
use serde_json::Value;
use support::World;

/// A folder inside of the worktree, as in a monorepo.
const WEB: &str = "app/packages/web";
/// Has done something, and then something else on the next line.
const DONE: &str = r#"#!/bin/sh
tell() { printf '{"hook_event_name":"%s","session_id":"talk-%s","prompt":"secret plan"}' "$1" "$$" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
tell UserPromptSubmit
tell Stop
echo ready
read -r line
tell UserPromptSubmit
tell Stop
echo again
read -r line
"#;

/// Is gone as soon as it has done something.
const HASTY: &str = r#"#!/bin/sh
tell() { printf '{"hook_event_name":"%s","session_id":"talk-%s","prompt":"secret plan"}' "$1" "$$" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
tell UserPromptSubmit
tell Stop
"#;

fn news(world: &World) -> Vec<Value> {
    let state: Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    state["news"]["events"].as_array().unwrap().clone()
}

/// The way the window goes, which has no command.
fn see(world: &World, session: Option<&str>, workspace: &Value, until: u64) -> Result<(), String> {
    let caller = Caller { session: session.map(SessionId::new), cwd: None };
    let mut client = Client::connect(&Endpoint::new(world.path("kw")), caller).unwrap();
    let workspace = workspace.as_str().map(WorkspaceId::new);
    client.request(&Request::SeeNews { workspace, until }).map(drop).map_err(|e| e.to_string())
}

fn with_finished_agent() -> (World, String) {
    let world = World::new();
    world.tool("claude", DONE);
    world.kw("app", &["project", "add"]);
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "ready");
    world.until("it is told", || news(&world).len() == 1);
    (world, terminal)
}

#[test]
fn given_agent_in_a_subfolder_that_is_done_when_the_daemon_starts_again_then_it_is_still_told() {
    // Given
    let (world, _) = with_finished_agent();
    let before = news(&world);

    // When
    world.kw("", &["daemon", "stop", "--force"]);
    let after = news(&world);

    // Then
    assert_eq!(after, before);
    let state: Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    assert_eq!(after[0]["workspace"], state["workspaces"][0]["id"]);
    assert_eq!(after[0]["what"], serde_json::json!({"done": "claude"}));
    assert!(!after[0].to_string().contains("secret"), "{after:?}");
}

#[test]
fn given_agent_in_a_folder_of_a_linked_worktree_when_it_ends_with_its_work_then_that_worktree_has_the_news() {
    // Given
    let world = World::new();
    world.tool("claude", HASTY);
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.kw("", &["project", "refresh", &project]);

    // When
    world.id("app/trees/fix/packages/web", &["agent", "start", "claude"]);

    // Then
    world.until("it is told", || news(&world).len() == 1);
    let state: Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let is_there = |workspace: &&Value| workspace["path"].as_str().unwrap().ends_with("/trees/fix");
    let linked = state["workspaces"].as_array().unwrap().iter().find(is_there).unwrap();
    assert_eq!(news(&world)[0]["workspace"], linked["id"]);
}

#[test]
fn given_agent_that_is_done_when_the_user_has_looked_at_it_then_only_what_comes_later_is_told() {
    // Given
    let (world, terminal) = with_finished_agent();
    let told = news(&world)[0].clone();

    // When
    let seen = see(&world, None, &told["workspace"], told["at"].as_u64().unwrap());
    let after = news(&world);
    world.kw("", &["terminal", "send", &terminal, "more", "--enter"]);
    world.until_shown(&terminal, "again");

    // Then
    assert_eq!((seen, after), (Ok(()), vec![]));
    world.until("it is told again", || news(&world).first().is_some_and(|one| one["at"] != told["at"]));
}

#[test]
fn given_agent_when_it_says_that_all_was_seen_then_it_is_refused() {
    // Given
    let (world, terminal) = with_finished_agent();

    // When
    let refused = see(&world, Some(&terminal), &Value::Null, u64::MAX);

    // Then
    assert!(refused.unwrap_err().contains("only the user can say what they have looked at"));
    assert_eq!(news(&world).len(), 1);
}
