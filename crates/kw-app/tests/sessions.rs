//! What happens when things overlap while a terminal starts, is saved, or ends.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::sync::Arc;

use kw_app::agents::AgentPorts;
use kw_app::api::FailureKind;
use kw_app::changes::Changes;
use kw_app::ports::{LiveSessions, TerminalNotice};
use kw_app::sessions::{NewTerminal, SessionPorts, Sessions};
use kw_core::id::WorkspaceId;
use kw_core::removal::Known;
use kw_core::session::{GridSize, SessionState};
use support::{Counter, FakeProcesses, FakeTerminals, MemoryScreens, MemoryStore, SetClock};

struct Setup {
    sessions: Arc<Sessions>,
    terminals: Arc<FakeTerminals>,
}

fn setup() -> Setup {
    let terminals = Arc::new(FakeTerminals::default());
    let ports = SessionPorts {
        store: Arc::new(MemoryStore::default()),
        screens: Arc::new(MemoryScreens::default()),
        terminals: terminals.clone(),
        clock: Arc::new(SetClock::default()),
        ids: Arc::new(Counter::default()),
    };
    let processes = Arc::new(FakeProcesses::default());
    processes.clear();
    let agents =
        AgentPorts { store: ports.store.clone(), clock: ports.clock.clone(), ids: ports.ids.clone(), processes };
    let sessions = Arc::new(Sessions::open(ports, agents, Arc::new(Changes::default()), Vec::new()).unwrap());
    Setup { sessions, terminals }
}

fn terminal() -> NewTerminal<'static> {
    NewTerminal {
        workspace: None,
        dir: "/w/app/packages/web".into(),
        command: Vec::new(),
        first: None,
        name: None,
        size: GridSize::DEFAULT,
    }
}

fn exit(screen: &str) -> TerminalNotice {
    TerminalNotice::Exited { code: Some(7), screen: Some(screen.into()) }
}

#[test]
fn given_program_that_ends_while_starting_when_creating_then_the_exit_is_recorded() {
    // Given
    let s = setup();
    *s.terminals.while_starting.lock().unwrap() = Some(Box::new(|notices| notices(exit("last"))));

    // When
    let session = s.sessions.create(terminal()).unwrap();

    // Then
    assert_eq!(session.state, SessionState::Exited { code: Some(7), at: 0 });
    assert_eq!(s.sessions.all(), [session]);
    assert_eq!(s.sessions.running(), 0);
}

#[test]
fn given_project_added_while_a_terminal_starts_when_counting_then_the_terminal_belongs_to_it() {
    // Given
    let s = setup();
    let id = WorkspaceId::new("ws_1");
    let (sessions, owner) = (s.sessions.clone(), id.clone());
    let assign = move || sessions.assign(|_| Some(Some(owner.clone())));
    *s.terminals.while_starting.lock().unwrap() = Some(Box::new(move |_| assign()));

    // When
    let session = s.sessions.create(terminal()).unwrap();

    // Then
    assert_eq!(session.workspace, Some(id.clone()));
    assert_eq!(s.sessions.count_in(&id), Known::Yes(1));
}

#[test]
fn given_terminal_that_moved_into_another_worktree_when_counting_then_it_counts_in_both() {
    // Given
    let s = setup();
    let (first, second) = (WorkspaceId::new("ws_1"), WorkspaceId::new("ws_2"));
    *s.terminals.while_starting.lock().unwrap() =
        Some(Box::new(|notices| notices(TerminalNotice::Cwd("/w/fix/packages".into()))));
    s.sessions.create(terminal()).unwrap();

    // When
    s.sessions.assign(|dir| {
        let moved = dir.starts_with("/w/fix").then(|| second.clone());
        Some(moved.or_else(|| Some(first.clone())))
    });

    // Then
    assert_eq!([&first, &second].map(|id| s.sessions.count_in(id)), [Known::Yes(1), Known::Yes(1)]);
}

#[test]
fn given_program_that_ends_during_a_checkpoint_when_reading_then_its_last_screen_is_shown() {
    // Given
    let s = setup();
    let id = s.sessions.create(terminal()).unwrap().id;
    let sinks = s.terminals.sinks.clone();
    *s.terminals.while_saving.lock().unwrap() = Some(Box::new(move || sinks.lock().unwrap()[0](exit("last words"))));

    // When
    s.sessions.checkpoint();

    // Then
    assert_eq!(s.sessions.text(&id).unwrap(), "last words");
}

#[test]
fn given_daemon_that_agreed_to_end_when_creating_then_no_terminal_starts() {
    // Given
    let s = setup();
    s.sessions.shut(false).unwrap();

    // When
    let result = s.sessions.create(terminal());

    // Then
    assert_eq!(result.unwrap_err().kind, FailureKind::Conflict);
    assert!(s.terminals.started.lock().unwrap().is_empty());
}

#[test]
fn given_running_terminal_when_ending_without_force_then_it_is_refused_and_terminals_still_start() {
    // Given
    let s = setup();
    s.sessions.create(terminal()).unwrap();

    // When
    let refused = s.sessions.shut(false);

    // Then
    assert_eq!(refused, Err(1));
    assert!(s.sessions.create(terminal()).is_ok());
}
