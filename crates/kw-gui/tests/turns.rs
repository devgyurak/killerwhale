//! The dialog that brings back the files of an earlier turn.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Failure, FailureKind, Reply, Request};
use kw_core::id::WorkspaceId;
use kw_core::path::FileName;
use kw_gui::shell::ShowTurns;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk_with, selected};
use support::shot;

fn turn(number: u32, moment: &str, files: u32) -> Value {
    json!({
        "number": number, "at": kw_gui::store::now() - 600_000 / u64::from(number), "moment": moment, "agent": "claude",
        "files": files, "saved": {"head": "h", "tree": "t"},
    })
}

fn known(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::ShowTurns { workspace } => {
            let turns = [turn(1, "before", 2), turn(2, "after", 5), turn(3, "before", 1), turn(4, "after", 12)];
            let history = json!({"workspace": workspace, "next": 5, "checkpoints": turns});
            Some(Ok(Reply::Turns(serde_json::from_value(history).unwrap())))
        }
        Request::PreviewRewind { to, .. } => {
            let files: Vec<_> =
                (0..13 - to).map(|at| FileName(format!("packages/web/src/file-{at}.ts").into())).collect();
            let gone = Some(files.iter().take(2).cloned().collect());
            Some(Ok(Reply::Rewound { undo: None, files, gone, staying: vec![FileName("data/large.csv".into())] }))
        }
        _ => None,
    }
}

fn unsure(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Rewind { is_sure: false, .. } => {
            Some(Err(Failure::new(FailureKind::Blocked, "nobody can tell whether Codex is at work in this worktree")))
        }
        _ => known(request),
    }
}

fn at_work(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Rewind { .. } => Some(Err(Failure::new(FailureKind::Conflict, "Claude Code works in this worktree"))),
        _ => known(request),
    }
}

fn open(answer: fn(&Request) -> Option<Result<Reply, Failure>>) -> Desk {
    let mut desk = desk_with(selected("ws_2"), busy(), answer);
    desk.does(ShowTurns);
    desk.settle();
    desk
}

fn back(to: u32, is_sure: bool) -> Request {
    Request::Rewind { workspace: WorkspaceId::new("ws_2"), to, is_sure }
}

#[test]
fn given_turns_of_agents_when_going_back_with_enter_then_the_last_turn_is_undone() {
    // Given
    let mut desk = open(known);
    shot(&mut desk.cx, desk.window.into(), "turns");

    // When
    desk.press("enter", "enter");

    // Then
    desk.asked("the files go back", |request| *request == back(3, false));
    desk.settle();
    let shell = desk.shell();
    assert!(!shell.read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_agent_of_which_nobody_knows_what_it_does_when_going_back_then_the_user_is_asked_once_more() {
    // Given
    let mut desk = open(unsure);

    // When
    desk.press("enter", "enter");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "turns-unsure");
    let before = desk.daemon.count(|request| *request == back(3, true));
    desk.press("enter", "enter");

    // Then
    desk.asked("it is sure now", |request| *request == back(3, true));
    assert_eq!(before, 0);
}

#[test]
fn given_agent_at_work_when_going_back_then_the_dialog_stays_and_asking_again_is_not_taken_for_sure() {
    // Given
    let mut desk = open(at_work);

    // When
    desk.press("enter", "enter");
    desk.settle();
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(desk.daemon.count(|request| *request == back(3, false)), 2);
    let shell = desk.shell();
    assert!(shell.read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_turns_of_agents_when_moving_with_the_arrows_then_the_chosen_one_comes_back() {
    // Given
    let mut desk = open(known);

    // When
    desk.press("down", "down");
    desk.press("down", "down");
    desk.press("down", "down");
    desk.settle();
    desk.press("enter", "enter");

    // Then
    desk.asked("the files go back", |request| *request == back(1, false));
}
