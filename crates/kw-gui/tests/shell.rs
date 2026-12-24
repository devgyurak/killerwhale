//! The main window with a daemon that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::Path;
use std::sync::mpsc;

use kw_app::api::{Failure, Reply, Request, StreamEvent};
use kw_core::project::Workspace;
use kw_core::removal::{Blocker, Known, RemovalFacts, RemovalMode};
use kw_core::session::Session;
use kw_gui::link::Output;
use kw_gui::store::{Connection, now};
use support::desk::{busy, desk, selected, session, state};
use support::{shot, wait_for};

fn facts() -> RemovalFacts {
    let (none, no) = (Known::Yes(0), Known::Yes(false));
    RemovalFacts {
        is_main: false,
        is_folder_project: false,
        locked: false,
        missing: false,
        contains_other_worktree: false,
        live_sessions: Known::Yes(1),
        outside_programs: none,
        uncommitted: Known::Yes(4),
        orphan_commits: none,
        unpushed_commits: none,
        ignored_files: none,
        operation_in_progress: no,
        submodules: no,
        hidden_changes: no,
        unsaved_files: 0,
    }
}

fn creates(request: &Request, wanted: &str, called: &str) -> bool {
    matches!(request, Request::CreateWorktree { name, project, base: None, .. }
        if name == called && project.as_str() == wanted)
}

fn sees(request: &Request, wanted: &str) -> bool {
    matches!(request, Request::SeeAgent { agent } if agent.as_str() == wanted)
}

fn forgets(request: &Request, wanted: &str) -> bool {
    matches!(request, Request::ForgetSession { session } if session.as_str() == wanted)
}

fn made_with(request: &Request, made: &Workspace, new: &Session) -> Option<Result<Reply, Failure>> {
    match request {
        Request::CreateWorktree { .. } => Some(Ok(Reply::Workspace(made.clone()))),
        Request::CreateSession(_) => Some(Ok(Reply::Session(new.clone()))),
        _ => None,
    }
}

/// Deleting would lose more than archiving.
fn plan(request: &Request) -> Option<Result<Reply, Failure>> {
    let Request::PlanRemoval { mode, .. } = request else { return None };
    let mut blockers = vec![Blocker::LiveSessions];
    blockers.extend((*mode == RemovalMode::Delete).then_some(Blocker::Uncommitted));
    Some(Ok(Reply::Plan { facts: Box::new(facts()), blockers }))
}

fn removes(request: &Request, place: &str) -> bool {
    matches!(request, Request::RemoveWorktree { path, .. } if path == Path::new(place))
}

#[test]
fn given_busy_projects_when_the_window_opens_then_it_shows_the_place_that_was_open_last() {
    // Given
    let ui = selected("ws_2");

    // When
    let mut desk = desk(ui, busy());
    desk.opened("se_1");
    shot(&mut desk.cx, desk.window.into(), "shell");

    // Then
    let path = desk.store.read_with(&desk.cx, |store, _| store.selected().unwrap().path.clone());
    assert_eq!(path.as_path(), Path::new("/code/shop-fix-login"));
    assert_eq!(desk.daemon.times_opened("se_3"), 0);
}

#[test]
fn given_agent_with_subagents_when_showing_agents_then_they_are_drawn_below_who_started_them() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("cmd-shift-a", "ctrl-alt-a");
    shot(&mut desk.cx, desk.window.into(), "graph");

    // Then
    let tabs = desk.tabs();
    assert_eq!(tabs, ["agents", "se_1", "se_2"].map(str::to_owned));
}

#[test]
fn given_window_when_splitting_twice_then_each_new_terminal_gets_a_part_of_it() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.starts("se_5");
    desk.press("cmd-d", "ctrl-shift-d");
    desk.opened("se_5");
    desk.starts("se_6");
    desk.press("cmd-shift-d", "ctrl-alt-d");
    desk.opened("se_6");
    desk.write("ls");
    shot(&mut desk.cx, desk.window.into(), "splits");

    // Then
    let groups = desk.store.read_with(&desk.cx, |store, _| store.layout().unwrap().groups().len());
    assert_eq!((groups, desk.daemon.typed("se_6").as_str(), desk.daemon.typed("se_5").as_str()), (3, "ls", ""));
}

#[test]
fn given_name_when_creating_a_worktree_then_it_is_shown_with_a_terminal() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let mut made = busy()["workspaces"][2].clone();
    made["id"] = "ws_9".into();
    let made: Workspace = serde_json::from_value(made).unwrap();
    let new: Session = serde_json::from_value(session("se_9", "ws_9", "/code/new", "zsh")).unwrap();
    desk.answers(move |request| made_with(request, &made, &new));

    // When
    desk.press("cmd-n", "ctrl-shift-n");
    desk.write("tidy up");
    shot(&mut desk.cx, desk.window.into(), "new-worktree");
    desk.press("enter", "enter");
    desk.opened("se_9");

    // Then
    assert!(desk.daemon.asked(|request| creates(request, "pr_1", "tidy up")));
    assert_eq!(desk.selected(), "ws_9");
}

#[test]
fn given_changes_that_would_be_lost_when_removing_then_nothing_happens_before_each_is_confirmed() {
    // Given
    let mut desk = desk(selected("ws_3"), busy());
    desk.opened("se_3");
    desk.answers(plan);

    // When
    desk.press("cmd-shift-backspace", "ctrl-shift-backspace");
    desk.asked("the plan for deleting", |request| {
        matches!(request, Request::PlanRemoval { mode: RemovalMode::Delete, .. })
    });
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "removal");
    desk.press("enter", "enter");

    // Then
    assert!(!desk.daemon.asked(|request| matches!(request, Request::RemoveWorktree { .. })));
}

/// The daemon refuses when the worktree is not where the user has seen it, so it has to be told that place.
#[test]
fn given_worktree_that_moves_after_the_question_when_removing_then_the_place_the_user_saw_is_sent() {
    // Given
    let mut desk = desk(selected("ws_3"), busy());
    desk.opened("se_3");
    let nothing_lost = |request: &Request| {
        let is_plan = matches!(request, Request::PlanRemoval { .. });
        is_plan.then(|| Ok(Reply::Plan { facts: Box::new(facts()), blockers: Vec::new() }))
    };
    desk.answers(nothing_lost);
    desk.press("cmd-shift-backspace", "ctrl-shift-backspace");
    desk.settle();
    let mut moved = busy();
    moved["workspaces"][2]["path"] = "/code/moved".into();
    desk.states.send(state(moved)).unwrap();
    desk.settle();

    // When
    desk.press("enter", "enter");

    // Then
    desk.asked("the removal", |request| removes(request, "/code/shop-checkout"));
}

#[test]
fn given_letters_when_searching_then_enter_goes_to_what_was_found() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("cmd-k", "ctrl-shift-k");
    desk.write("notes");
    shot(&mut desk.cx, desk.window.into(), "palette");
    desk.press("enter", "enter");
    desk.opened("se_4");

    // Then
    assert_eq!(desk.selected(), "ws_4");
}

#[test]
fn given_agents_that_wait_when_pressing_the_key_for_the_next_then_the_question_comes_first() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("cmd-shift-u", "ctrl-shift-u");
    let first = desk.selected();
    desk.press("cmd-shift-u", "ctrl-shift-u");
    let second = desk.selected();
    desk.press("cmd-alt-u", "ctrl-alt-u");

    // Then
    assert_eq!([first, second, desk.selected()], ["ws_3", "ws_4", "ws_2"].map(str::to_owned));
    assert!(desk.daemon.asked(|request| sees(request, "ag_3")));
}

#[test]
fn given_shell_that_the_user_leaves_when_it_ends_then_its_terminal_is_forgotten() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.daemon.print("se_1", Output::Bytes(b"exit\r\n".to_vec()));
    desk.settle();
    desk.daemon.print("se_1", Output::Event(StreamEvent::Exited { code: Some(0) }));

    // Then
    desk.asked("forgets the terminal", |request| forgets(request, "se_1"));
}

#[test]
fn given_program_that_failed_when_it_is_restarted_then_the_new_run_is_shown() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.daemon.print("se_1", Output::Event(StreamEvent::Exited { code: Some(3) }));
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "ended");
    let mut again = busy();
    again["sessions"][0]["started_at"] = (now() + 1000).into();

    // When
    desk.states.send(state(again)).unwrap();

    // Then
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "opens it again", |_| daemon.times_opened("se_1") == 2);
}

#[test]
fn given_tabs_when_pressing_the_keys_for_them_then_only_what_was_shown_is_opened() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("ctrl-2", "alt-2");
    desk.opened("se_2");
    desk.press("cmd-shift-down", "ctrl-shift-down");
    desk.opened("se_3");

    // Then
    let opened = ["se_1", "se_2", "se_3", "se_4"].map(|session| desk.daemon.times_opened(session));
    assert_eq!((opened, desk.selected()), ([1, 1, 1, 0], "ws_3".to_owned()));
}

#[test]
fn given_daemon_that_is_gone_when_looking_then_the_window_says_so_and_keeps_what_it_knew() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.states = mpsc::channel().0;
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the loss", |cx| {
        store.read_with(cx, |store, _| matches!(store.connection, Connection::Lost(_)))
    });
    shot(&mut desk.cx, desk.window.into(), "lost");

    // Then
    assert_eq!(desk.tabs(), ["se_1", "se_2"].map(str::to_owned));
}
