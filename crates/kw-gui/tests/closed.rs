//! Tabs that were closed, and come back.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Failure, FailureKind, NewAgent, NewSession, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::id::WorkspaceId;
use kw_core::layout::{Content, Edge};
use kw_core::session::Session;
use kw_gui::shell::{ReopenTab, ShowAgents};
use serde_json::{Value, json};

use support::desk::{Desk, busy, desk_with, selected, session, state};
use support::wait_for;

/// The terminal that the daemon starts next.
fn next(workspace: &str) -> Session {
    serde_json::from_value(session("se_9", workspace, "/code/shop-fix-login/packages/web", "zsh")).unwrap()
}

/// Closing works, and what is new gets the terminal `se_9`. As the daemon does it, a folder has to be in the worktree.
fn willing(request: &Request) -> Option<Result<Reply, Failure>> {
    let (dir, workspace) = match request {
        Request::CreateSession(new) => (&new.dir, &new.workspace),
        Request::StartAgent(new) => (&new.dir, &new.workspace),
        _ => return None,
    };
    assert_eq!(workspace.as_ref().map(WorkspaceId::as_str), Some("ws_2"), "it could start where nobody sees it");
    let is_inside = dir.as_ref().is_none_or(|dir| dir.starts_with("/code/shop-fix-login"));
    let refused = || Failure::new(FailureKind::Conflict, "it is not in the workspace");
    Some(if is_inside { Ok(Reply::Session(next("ws_2"))) } else { Err(refused()) })
}

fn trouble(desk: &Desk) -> Option<String> {
    desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string))
}

/// The daemon tells that these are left.
fn left(desk: &mut Desk, mut value: Value, gone: &str) {
    value["sessions"].as_array_mut().unwrap().retain(|session| session["id"] != gone);
    value["agents"].as_array_mut().unwrap().retain(|agent| agent["session"] != gone);
    desk.states.send(state(value)).unwrap();
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the terminal to be gone", |cx| {
        store.read_with(cx, |store, _| store.state.sessions.iter().all(|session| session.id.as_str() != gone))
    });
}

fn close(desk: &mut Desk, value: Value, session: &str) {
    desk.press("cmd-w", "ctrl-shift-w");
    desk.settle();
    left(desk, value, session);
}

fn shells(desk: &Desk) -> Vec<NewSession> {
    let new = |request: &Request| match request {
        Request::CreateSession(new) => Some(new.clone()),
        _ => None,
    };
    desk.daemon.requests.lock().unwrap().iter().filter_map(new).collect()
}

fn agents(desk: &Desk) -> Vec<NewAgent> {
    let new = |request: &Request| match request {
        Request::StartAgent(new) => Some(new.clone()),
        _ => None,
    };
    desk.daemon.requests.lock().unwrap().iter().filter_map(new).collect()
}

/// Terminals of each split, from left to right.
fn splits(desk: &Desk) -> Vec<Vec<String>> {
    desk.store.read_with(&desk.cx, |store, _| {
        let name = |content: &Content| match content {
            Content::Terminal(session) => session.to_string(),
            other => format!("{other:?}"),
        };
        let groups = store.layout().unwrap().groups();
        groups.iter().map(|group| group.tabs.iter().map(|tab| name(&tab.content)).collect()).collect()
    })
}

fn quiet() -> Value {
    let mut value = busy();
    value["agents"] = json!([]);
    value
}

#[test]
fn given_closed_shell_when_opening_it_again_then_a_new_one_starts_in_its_folder_and_at_its_place() {
    // Given
    let mut desk = desk_with(selected("ws_2"), quiet(), willing);
    desk.opened("se_1");
    desk.store.update(&mut desk.cx, |store, cx| {
        let content = Content::Terminal(kw_core::id::SessionId::new("se_2"));
        let change = |layout: &mut kw_core::layout::Layout| {
            layout.close(layout.find(&content).unwrap());
            layout.split(Edge::Right, content.clone());
            layout.show(layout.find(&Content::Terminal(kw_core::id::SessionId::new("se_1"))).unwrap());
            layout.open(Content::Agents);
            layout.show(layout.find(&Content::Terminal(kw_core::id::SessionId::new("se_1"))).unwrap());
        };
        store.change_layout(change, cx);
    });
    let before = splits(&desk);
    close(&mut desk, quiet(), "se_1");

    // When
    desk.press("cmd-shift-t", "ctrl-alt-shift-t");
    desk.settle();

    // Then
    let folder = Some("/code/shop-fix-login/packages/web".into());
    let expected =
        NewSession { dir: folder, workspace: Some(WorkspaceId::new("ws_2")), command: vec![], name: None, size: None };
    assert_eq!(shells(&desk), [expected]);
    assert_eq!(before, [vec!["se_1", "Agents"], vec!["se_2"]]);
    assert_eq!(splits(&desk), [vec!["se_9", "Agents"], vec!["se_2"]]);
}

/// An agent works in the first terminal, and has told its conversation.
fn talking() -> Value {
    let mut value = busy();
    value["agents"][0]["conversation"] = "c1".into();
    value["agents"][0]["cwd"] = "/code/shop-fix-login/packages/api".into();
    value
}

#[test]
fn given_closed_agent_when_opening_it_again_then_its_conversation_goes_on_where_it_was_held() {
    // Given
    let mut desk = desk_with(selected("ws_2"), talking(), willing);
    desk.opened("se_1");
    close(&mut desk, talking(), "se_1");

    // When
    desk.does(ReopenTab);
    desk.settle();

    // Then
    let started = agents(&desk).pop().unwrap();
    assert_eq!((started.kind, started.resume.as_deref()), (AgentKind::Claude, Some("c1")));
    assert_eq!(started.dir, Some("/code/shop-fix-login/packages/api".into()));
    assert!(shells(&desk).is_empty());
    assert_eq!(trouble(&desk), None);
}

#[test]
fn given_agent_that_worked_outside_the_worktree_when_opening_it_again_then_a_shell_starts_and_the_user_hears_why() {
    // Given
    let mut value = talking();
    value["agents"][0]["cwd"] = "/tmp".into();
    let mut desk = desk_with(selected("ws_2"), value.clone(), willing);
    desk.opened("se_1");
    close(&mut desk, value, "se_1");

    // When
    desk.does(ReopenTab);
    desk.settle();

    // Then
    assert_eq!((agents(&desk).len(), shells(&desk).len()), (1, 1));
    assert!(desk.tabs().contains(&"se_9".to_owned()));
    assert_eq!(trouble(&desk).as_deref(), Some("The conversation does not go on: it is not in the workspace"));
}

#[test]
fn given_conversation_that_goes_on_elsewhere_when_opening_its_old_terminal_again_then_only_a_shell_starts() {
    // Given
    let mut value = talking();
    let mut other = value["agents"][0].clone();
    (other["id"], other["session"]) = ("ag_9".into(), "se_2".into());
    value["agents"].as_array_mut().unwrap().push(other);
    let mut desk = desk_with(selected("ws_2"), value.clone(), willing);
    desk.opened("se_1");
    close(&mut desk, value, "se_1");

    // When
    desk.does(ReopenTab);
    desk.settle();

    // Then
    assert_eq!((agents(&desk).len(), shells(&desk).len()), (0, 1));
    let expected = "The conversation does not go on: it is open in another terminal";
    assert_eq!(trouble(&desk).as_deref(), Some(expected));
}

#[test]
fn given_shell_that_went_out_of_the_worktree_when_opening_it_again_then_the_new_one_starts_in_the_worktree() {
    // Given
    let mut value = quiet();
    value["sessions"][0]["cwd"] = "/tmp".into();
    let mut desk = desk_with(selected("ws_2"), value.clone(), willing);
    desk.opened("se_1");
    close(&mut desk, value, "se_1");

    // When
    desk.does(ReopenTab);
    desk.settle();

    // Then
    let folders: Vec<_> = shells(&desk).into_iter().map(|new| new.dir).collect();
    assert_eq!(folders, [Some("/tmp".into()), None]);
    assert!(desk.tabs().contains(&"se_9".to_owned()));
    assert_eq!(trouble(&desk), None);
}

#[test]
fn given_agent_the_user_has_ended_when_opening_its_shell_again_then_only_a_shell_starts() {
    // Given
    let mut value = talking();
    value["agents"][0]["ended_at"] = 1.into();
    let mut desk = desk_with(selected("ws_2"), value.clone(), willing);
    desk.opened("se_1");
    close(&mut desk, value, "se_1");

    // When
    desk.does(ReopenTab);
    desk.settle();

    // Then
    assert_eq!((agents(&desk).len(), shells(&desk).len()), (0, 1));
}

/// Every folder is gone.
fn only_in_the_worktree(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::StartAgent(_) | Request::CreateSession(NewSession { dir: Some(_), .. }) => {
            Some(Err(Failure::new(FailureKind::NotFound, "no such folder")))
        }
        other => willing(other),
    }
}

#[test]
fn given_folders_that_are_gone_when_opening_an_agent_again_then_a_shell_of_the_worktree_starts() {
    // Given
    let mut desk = desk_with(selected("ws_2"), talking(), only_in_the_worktree);
    desk.opened("se_1");
    close(&mut desk, talking(), "se_1");

    // When
    desk.does(ReopenTab);
    desk.settle();

    // Then
    let last = shells(&desk).pop().unwrap();
    assert_eq!((last.dir, last.workspace.map(|id| id.to_string())), (None, Some("ws_2".to_owned())));
    assert!(desk.tabs().contains(&"se_9".to_owned()));
}

#[test]
fn given_program_that_the_user_keeps_when_opening_a_closed_tab_then_nothing_starts() {
    // Given
    let refuse = |request: &Request| {
        let is_close = matches!(request, Request::CloseSession { .. });
        is_close.then(|| Err(Failure::new(FailureKind::Conflict, "something runs in it")))
    };
    let mut desk = desk_with(selected("ws_2"), talking(), refuse);
    desk.opened("se_1");
    desk.press("cmd-w", "ctrl-shift-w");
    desk.settle();
    desk.press("escape", "escape");

    // When
    desk.does(ReopenTab);
    desk.settle();

    // Then
    assert_eq!((agents(&desk).len(), shells(&desk).len()), (0, 0));
}

#[test]
fn given_several_closed_tabs_when_opening_again_and_again_then_the_last_comes_first_and_open_ones_are_left_out() {
    // Given
    let mut desk = desk_with(selected("ws_2"), quiet(), willing);
    desk.opened("se_1");
    close(&mut desk, quiet(), "se_1");
    desk.does(ShowAgents);
    desk.press("cmd-w", "ctrl-shift-w");
    let closed = desk.tabs();

    // When
    desk.does(ReopenTab);
    desk.settle();
    let first = desk.tabs();
    desk.does(ReopenTab);
    desk.settle();
    desk.does(ReopenTab);
    desk.settle();

    // Then
    assert_eq!((closed, first), (vec!["se_2".to_owned()], vec!["agents".to_owned(), "se_2".to_owned()]));
    assert_eq!(desk.tabs(), ["agents", "se_2", "se_9"]);
    assert_eq!(shells(&desk).len(), 1);
}

#[test]
fn given_tab_of_a_worktree_that_was_removed_when_opening_it_again_then_nothing_starts() {
    // Given
    let mut desk = desk_with(selected("ws_2"), quiet(), willing);
    desk.opened("se_1");
    let mut value = quiet();
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != "ws_2");
    value["sessions"].as_array_mut().unwrap().retain(|session| session["workspace"] != "ws_2");
    close(&mut desk, value, "se_1");

    // When
    desk.does(ReopenTab);
    desk.settle();

    // Then
    assert_eq!((agents(&desk).len(), shells(&desk).len()), (0, 0));
}
