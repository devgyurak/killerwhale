//! Agents that go on when their usage limit is over, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::time::{Duration, Instant};

use kw_app::api::{Caller, Request};
use kw_core::id::SessionId;
use kw_core::settings::{AgentCare, Settings};
use kw_ipc::{Client, Endpoint};
use serde_json::Value;
use support::World;

const WEB: &str = "app/packages/web";
/// Is stopped by a limit that ends some seconds later, and may ask what to do about it.
const AGENT: &str = r#"#!/bin/sh
# The daemon asks it for its limits, too.
case "$*" in *--settings*) ;; *) exit 1 ;; esac
tell() { printf '{"hook_event_name":"%s","session_id":"talk-%s","prompt":"p","error":"rate_limit"}' "$1" "$$" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
tell UserPromptSubmit
printf '{"rate_limits":{"five_hour":{"used_percentage":100,"resets_at":%s}}}' "$(($(date +%s) + 8))" | "$KILLERWHALE_CLI" statusline >/dev/null
tell StopFailure
if [ -e asks ]; then echo '1. Stop and wait for limit to reset'; fi
echo ready
read -r line
tell UserPromptSubmit
echo "heard $line"
read -r line
"#;

fn listed(world: &World, list: &str) -> Vec<Value> {
    let state: Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    state[list].as_array().unwrap().clone()
}

fn comebacks(world: &World) -> Vec<Value> {
    listed(world, "comebacks")
}

fn start(world: &World) -> String {
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "ready");
    terminal
}

/// Waits a minute, because a limit has to be over for so long.
#[test]
fn given_agents_that_a_limit_has_stopped_when_it_is_over_then_only_the_one_that_asks_nothing_is_told_to_go_on() {
    // Given
    let world = World::new();
    world.tool("claude", AGENT);
    world.kw("app", &["project", "add"]);
    world.kw("", &["limits", "--resume", "on"]);
    let free = start(&world);
    std::fs::write(world.path(WEB).join("asks"), "").unwrap();
    let asking = start(&world);

    // When
    world.until("both wait", || comebacks(&world).len() == 2);
    let early = world.kw("", &["terminal", "read", &free]);
    let listed = world.kw("", &["limits"]);
    let since = Instant::now();
    world.until("most of the time is over", || since.elapsed() > Duration::from_secs(45));

    // Then
    world.until("the time has come", || comebacks(&world).iter().any(|one| one["trouble"] != Value::Null));
    world.until_shown(&free, "heard [killerwhale] The usage limit has been reset.");
    assert!(!early.contains("heard") && listed.contains("  goes on in "), "{early}\n{listed}");
    let text = world.kw("", &["terminal", "read", &asking]);
    assert!(!text.contains("[killerwhale]"), "{text}");
    assert!(world.kw("", &["limits"]).contains("should go on, but it asks something in its terminal"));
}

#[test]
fn given_user_who_does_not_want_it_when_a_limit_stops_an_agent_then_it_does_not_wait_for_the_end_of_it() {
    // Given
    let world = World::new();
    world.tool("claude", AGENT);
    world.kw("app", &["project", "add"]);
    world.kw("", &["limits", "--resume", "off"]);

    // When
    let terminal = start(&world);

    // Then
    world.until("the limit is known", || world.kw("", &["limits"]).contains("5h 100%"));
    world.until("a look", || {
        let state: Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
        state["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|agent| agent["session"] == *terminal && agent["limited"] != Value::Null)
    });
    assert_eq!(comebacks(&world), Vec::<Value>::new());
}

#[test]
fn given_user_who_was_never_asked_when_a_limit_stops_an_agent_then_it_waits_for_their_answer_in_the_settings() {
    // Given
    let world = World::new();
    world.tool("claude", AGENT);
    world.kw("app", &["project", "add"]);

    // When
    start(&world);
    world.until("somebody could be asked", || listed(&world, "unasked_comebacks").len() == 1);
    let before = (comebacks(&world), world.kw("", &["limits"]));
    std::fs::write(world.path("kw/settings.toml"), "[agents]\ngo_on_after_limit = true\n").unwrap();

    // Then
    world.until("it goes on later", || comebacks(&world).len() == 1);
    assert_eq!(before.0, Vec::<Value>::new());
    assert!(before.1.contains("was stopped by a limit") && before.1.contains("--resume on"), "{}", before.1);
    assert_eq!(listed(&world, "unasked_comebacks"), Vec::<Value>::new());
}

/// It would spend the usage of the user.
#[test]
fn given_agent_when_it_tells_agents_to_go_on_then_it_is_refused() {
    // Given
    let world = World::new();
    let asks = r#"#!/bin/sh
echo ready
"$KILLERWHALE_CLI" limits --resume on 2>&1
echo finished
read -r line
"#;
    world.tool("claude", asks);
    world.kw("app", &["project", "add"]);

    // When
    let terminal = world.id(WEB, &["agent", "start", "claude"]);
    world.until_shown(&terminal, "finished");

    // Then
    let text = world.kw("", &["terminal", "read", &terminal]);
    assert!(text.contains("only the user can choose whether agents go on by themselves"), "{text}");
    assert!(!world.path("kw/settings.toml").exists());
}

/// The way the window goes, which has no command.
#[test]
fn given_terminal_of_an_agent_when_it_changes_the_settings_then_going_on_is_refused_and_the_rest_is_not() {
    // Given
    let world = World::new();
    world.tool("claude", AGENT);
    world.kw("app", &["project", "add"]);
    let terminal = start(&world);
    let caller = Caller { session: Some(SessionId::new(terminal)), cwd: None };
    let mut client = Client::connect(&Endpoint::new(world.path("kw")), caller).unwrap();
    let mut change = |to: Settings| client.request(&Request::ChangeSettings { from: Box::default(), to: Box::new(to) });

    // When
    let agents = AgentCare { goes_on: Some(true), ..AgentCare::default() };
    let refused = change(Settings { agents, ..Settings::default() }).unwrap_err().to_string();
    let allowed = change(Settings { text: Some(115), ..Settings::default() });

    // Then
    assert!(refused.contains("only the user can choose whether agents go on by themselves"), "{refused}");
    assert!(allowed.is_ok(), "{allowed:?}");
    let file = std::fs::read_to_string(world.path("kw/settings.toml")).unwrap();
    assert!(file.ends_with("\n\ntext_size = 115\n"), "{file}");
}
