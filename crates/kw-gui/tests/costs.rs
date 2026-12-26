//! The dialog with the costs and the scores of agents.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Failure, Reply, Request};
use kw_core::id::ProjectId;
use kw_gui::shell::ShowCosts;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk_with, selected};
use support::shot;

fn bill(micros: u64, unpriced: u64) -> Value {
    let tokens = json!({"input": 1, "output": 1, "cached": 0, "written": 0, "written_long": 0});
    json!({"tokens": tokens, "micros": micros, "unpriced": unpriced})
}

fn worktree(id: &str, name: &str, bill: &Value, agents: &Value) -> Value {
    json!({"workspace": id, "project": "pr_1", "name": name, "bill": bill, "agents": agents})
}

fn score(kind: &str, works: u32, passed: u32) -> Value {
    json!({
        "project": "pr_1", "kind": kind, "works": works, "checked": works, "passed": passed, "reviewed": 2,
        "written": 400, "corrected": 60, "bill": bill(1, 0),
    })
}

fn report(request: &Request) -> Option<Result<Reply, Failure>> {
    let Request::ShowLedger { .. } = request else { return None };
    let both = json!([["claude", bill(4_100_000, 0)], ["codex", bill(730_000, 0)]]);
    let report = json!({
        "worktrees": [
            worktree("ws_2", "fix-login", &bill(4_830_000, 0), &both),
            worktree("ws_9", "old-idea", &bill(0, 48_200), &json!([["gemini", bill(0, 48_200)]])),
        ],
        "tasks": [],
        "scores": [score("claude", 14, 11), score("codex", 3, 3)],
    });
    Some(Ok(Reply::Ledger(serde_json::from_value(report).unwrap())))
}

fn open(answer: fn(&Request) -> Option<Result<Reply, Failure>>) -> Desk {
    let mut desk = desk_with(selected("ws_2"), busy(), answer);
    desk.does(ShowCosts);
    desk.settle();
    desk
}

#[test]
fn given_selected_worktree_when_asking_for_costs_then_those_of_its_project_are_shown_until_escape() {
    // Given
    let mut desk = open(report);
    shot(&mut desk.cx, desk.window.into(), "costs");
    let shell = desk.shell();
    let was_open = shell.read_with(&desk.cx, |shell, _| shell.is_asking());

    // When
    desk.press("escape", "escape");

    // Then
    let of_project = Request::ShowLedger { project: Some(ProjectId::new("pr_1")) };
    desk.asked("the costs of the project", move |request| *request == of_project);
    assert!(was_open);
    assert!(!shell.read_with(&desk.cx, |shell, _| shell.is_asking()));
}
