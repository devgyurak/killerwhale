//! Worktrees that would conflict, and the order to merge them, as the window shows it.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Failure, Reply, Request};
use kw_core::id::WorkspaceId;
use kw_core::radar::{MergeOrder, RadarMode};
use kw_gui::merges::conflicts;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk_with, selected, state};
use support::shot;

/// Two worktrees of the project conflict, and one of them with the base, too.
fn clashing(count: u32) -> Value {
    let mut value = busy();
    let conflict = json!({"files": ["packages/web/login.ts"], "count": count});
    value["conflicts"] = json!([{
        "project": "pr_1", "base": "refs/remotes/origin/main", "looked_at": ["ws_2", "ws_3"], "blind": [],
        "clashes": [
            {"one": "ws_2", "other": "ws_3", "conflict": conflict, "since": 0},
            {"one": "ws_2", "other": null, "conflict": conflict, "since": 0},
        ],
    }]);
    value
}

fn order() -> MergeOrder {
    serde_json::from_value(json!({
        "base": "refs/remotes/origin/main",
        "steps": [
            {"workspace": "ws_3", "missing": [], "files": 1, "conflict": null, "with": [], "with_base": false},
            {"workspace": "ws_2", "missing": ["rest", "commit"], "files": 12, "with": ["ws_3"], "with_base": true,
             "conflict": {"files": ["packages/web/login.ts", "packages/web/session.ts"], "count": 7}},
        ],
        "blind": [{"workspace": "ws_1", "why": "its branch has no commit"}],
    }))
    .unwrap()
}

fn answer(request: &Request) -> Option<Result<Reply, Failure>> {
    matches!(request, Request::OrderMerges { .. }).then(|| Ok(Reply::MergeOrder(order())))
}

fn times_asked(desk: &Desk) -> usize {
    desk.daemon.count(|request| matches!(request, Request::OrderMerges { project } if project.as_str() == "pr_1"))
}

#[test]
fn given_tab_with_the_order_when_the_conflicts_change_then_the_daemon_is_asked_again_and_only_then() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), answer);
    let before = times_asked(&desk);

    // When
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    let opened = times_asked(&desk);
    desk.learns(clashing(1));
    let same = times_asked(&desk);
    desk.learns(clashing(2));
    desk.settle();
    let changed = times_asked(&desk);

    // Then
    shot(&mut desk.cx, desk.window.into(), "merges");
    assert_eq!([before, opened, same, changed], [0, 1, 1, 2]);
    assert!(desk.tabs().contains(&"merges".to_owned()));
}

#[test]
fn given_tab_with_the_order_when_it_is_closed_then_nobody_asks_any_more() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), answer);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    desk.learns(clashing(2));
    desk.settle();

    // Then
    assert_eq!(times_asked(&desk), 1);
    assert!(!desk.tabs().contains(&"merges".to_owned()));
}

#[test]
fn given_worktrees_that_clash_when_describing_one_then_all_it_clashes_with_are_named() {
    // Given
    let state = state(clashing(3));
    let name = |id: &WorkspaceId| format!("<{id}>");

    // When
    let own = conflicts(&state.conflicts[0], &WorkspaceId::new("ws_2"), name);
    let other = conflicts(&state.conflicts[0], &WorkspaceId::new("ws_3"), name);

    // Then
    let words = ["Would conflict with <ws_3> in 3 files", "Would conflict with origin/main in 3 files"];
    assert_eq!(own, Some(("conflicts with 2".to_owned(), words.map(str::to_owned).to_vec())));
    assert_eq!(other.map(|(short, _)| short), Some("conflicts with <ws_2>".to_owned()));
    assert_eq!(state.radar, RadarMode::Tell);
}
