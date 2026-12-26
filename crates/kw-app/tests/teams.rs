//! What becomes of workers whose agents rest, vanish, or lose the daemon, and when agents are told about mail.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use kw_app::agents::AgentPorts;
use kw_app::api::Recipient;
use kw_app::changes::Changes;
use kw_app::prompts::Prompts;
use kw_app::sessions::{NewTerminal, SessionPorts, Sessions};
use kw_app::teams::{TeamPorts, Teams};
use kw_core::agent::AgentKind;
use kw_core::id::{RunId, SessionId, WorkerId};
use kw_core::orchestration::{Address, Hired, NewTask, TaskState, WorkerState};
use kw_core::project::Millis;
use kw_core::session::GridSize;
use rstest::rstest;
use serde_json::json;
use support::{Counter, FakeProcesses, FakeTerminals, LEADER, MemoryScreens, MemoryStore, SetClock};

const AGENT: u32 = 200;
const MINUTE: Millis = 60_000;

struct Setup {
    store: Arc<MemoryStore>,
    ids: Arc<Counter>,
    clock: Arc<SetClock>,
    terminals: Arc<FakeTerminals>,
    processes: Arc<FakeProcesses>,
    sessions: Arc<Sessions>,
    teams: Teams,
    terminal: SessionId,
    run: RunId,
    worker: WorkerId,
}

fn open(
    (store, clock, ids): (&Arc<MemoryStore>, &Arc<SetClock>, &Arc<Counter>),
    terminals: &Arc<FakeTerminals>,
    processes: &Arc<FakeProcesses>,
) -> (Arc<Sessions>, Teams) {
    let ports = SessionPorts {
        store: store.clone(),
        screens: Arc::new(MemoryScreens::default()),
        terminals: terminals.clone(),
        clock: clock.clone(),
        ids: ids.clone(),
        processes: processes.clone(),
        files: Arc::new(support::MovedFolders::default()),
    };
    let agents =
        AgentPorts { store: store.clone(), clock: clock.clone(), ids: ids.clone(), processes: processes.clone() };
    let changes = Arc::new(Changes::default());
    let sessions = Arc::new(Sessions::open(ports, agents, changes.clone(), Vec::new()).unwrap());
    let ports = TeamPorts { store: store.clone(), clock: clock.clone(), ids: ids.clone() };
    let teams = Teams::open(ports, changes, &sessions).unwrap();
    (sessions, teams)
}

/// An agent that runs in a terminal and has just got the only task of a run.
fn setup() -> Setup {
    let (store, clock, ids) = (Arc::default(), Arc::default(), Arc::default());
    let (terminals, processes): (Arc<FakeTerminals>, Arc<FakeProcesses>) = (Arc::default(), Arc::default());
    let (sessions, teams) = open((&store, &clock, &ids), &terminals, &processes);
    let new = NewTerminal {
        id: None,
        workspace: None,
        dir: "/w/app".into(),
        command: Vec::new(),
        first: None,
        name: None,
        size: GridSize::DEFAULT,
    };
    let terminal = sessions.create(new).unwrap().id;
    processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    processes.run(AGENT, LEADER, LEADER, "claude", "/w/app/packages");
    terminals.front.store(AGENT, Ordering::SeqCst);
    let run = teams.change(|board, now| board.create_run("ship it".into(), None, None, now)).unwrap();
    let hired = Hired {
        kind: AgentKind::Claude,
        session: terminal.clone(),
        own_terminal: true,
        by: None,
        workspace: None,
        retry: false,
    };
    let new = NewTask { spec: "fix the login".into(), ..NewTask::default() };
    let worker = teams
        .change(|board, now| {
            let task = board.add_task(&run, new, now)?;
            let worker = board.hire(&task, hired, now)?;
            board.opened(&worker, None, now.time);
            Ok(worker)
        })
        .unwrap();
    let setup = Setup { store, ids, clock, terminals, processes, sessions, teams, terminal, run, worker };
    setup.scan();
    setup
}

impl Setup {
    fn scan(&self) {
        self.sessions.agents().scan(&|| self.sessions.places(), &|_| Some(None));
    }

    fn says(&self, event: &str) {
        self.says_as(AgentKind::Claude, AGENT, event);
    }

    fn says_as(&self, kind: AgentKind, pid: u32, event: &str) {
        let event = json!({"hook_event_name": event, "session_id": "c1"});
        self.sessions.agents().report(kind, pid, &event, &|| self.sessions.places(), &|_| Some(None));
    }

    fn at(&self, time: Millis) {
        self.clock.0.store(time, Ordering::SeqCst);
    }

    fn state(&self) -> (WorkerState, bool, TaskState) {
        let board = self.teams.board();
        let worker = board.worker(&self.worker).unwrap();
        (worker.state, worker.stalled, board.task(&worker.task).unwrap().state)
    }

    /// Everything the coordinator was told.
    fn told(&self) -> Vec<String> {
        self.teams.details(&self.run).unwrap().mail.into_iter().map(|mail| mail.body).collect()
    }

    fn write_to_worker(&self) {
        self.teams.send(None, Address::User, &self.run, &Recipient::Workers, "look at the tests, too").unwrap();
    }

    /// How many times something was submitted in the terminal.
    fn prompts(&self) -> usize {
        self.teams.deliver(&self.sessions, &Prompts::default());
        self.terminals.typed.lock().unwrap().iter().filter(|byte| **byte == b'\r').count()
    }
}

#[test]
fn given_worker_that_rests_without_a_report_when_some_time_passes_then_the_coordinator_hears_it_once() {
    // Given
    let s = setup();
    s.says("UserPromptSubmit");
    s.teams.observe(&s.sessions);
    s.says("Stop");

    // When
    s.at(14_000);
    s.teams.observe(&s.sessions);
    let early = s.told();
    s.at(15_000);
    s.teams.observe(&s.sessions);
    s.at(60_000);
    s.teams.observe(&s.sessions);

    // Then
    assert_eq!(early, Vec::<String>::new());
    assert_eq!(s.state(), (WorkerState::Working, true, TaskState::Running));
    assert_eq!(s.told().len(), 1);
    assert!(s.told()[0].contains("ended its turn without a report"), "{:?}", s.told());
}

#[test]
fn given_worker_that_waits_for_an_answer_when_it_rests_then_nobody_is_alarmed() {
    // Given
    let s = setup();
    s.says("UserPromptSubmit");
    s.teams.observe(&s.sessions);
    let own = Some(&s.terminal);
    let worker = s.teams.own_worker(own).unwrap();
    s.teams.change(|board, now| board.ask(&worker.id, "which login?".into(), now)).unwrap();
    s.says("Stop");

    // When
    s.at(MINUTE);
    s.teams.observe(&s.sessions);

    // Then
    assert_eq!(s.state(), (WorkerState::Working, false, TaskState::Running));
    assert_eq!(s.told(), ["which login?"]);
}

#[test]
fn given_worker_that_shows_nothing_when_a_minute_passes_then_it_keeps_the_task_and_the_coordinator_is_told() {
    // Given
    let s = setup();

    // When
    s.at(MINUTE);
    s.teams.observe(&s.sessions);
    let silent = s.state();
    s.says("UserPromptSubmit");
    s.teams.observe(&s.sessions);

    // Then
    assert_eq!(silent, (WorkerState::Unconfirmed, false, TaskState::Running));
    assert_eq!(s.state(), (WorkerState::Working, false, TaskState::Running));
    assert!(s.told()[0].contains("nothing shows that it took its task"), "{:?}", s.told());
}

#[test]
fn given_agent_that_ends_without_a_report_when_looking_then_the_task_is_free_and_a_late_report_still_counts() {
    // Given
    let s = setup();
    s.says("UserPromptSubmit");
    s.teams.observe(&s.sessions);
    s.processes.end(AGENT);
    s.scan();

    // When
    s.teams.observe(&s.sessions);
    let gone = s.state();
    s.teams.change(|board, now| board.report(&s.terminal, None, true, "done".into(), now)).unwrap();

    // Then
    assert_eq!(gone, (WorkerState::Abandoned, false, TaskState::Ready));
    assert_eq!(s.state(), (WorkerState::Succeeded, false, TaskState::Completed));
}

#[test]
fn given_agent_that_ends_without_a_report_when_its_helper_still_runs_then_the_task_is_free() {
    // Given
    let s = setup();
    s.says("UserPromptSubmit");
    s.processes.run(AGENT + 1, AGENT, LEADER, "codex", "/w/app");
    s.scan();
    s.teams.observe(&s.sessions);

    // When
    s.processes.end(AGENT);
    s.processes.move_to(AGENT + 1, "/w/app/packages");
    s.scan();
    s.teams.observe(&s.sessions);

    // Then
    let helpers = s.sessions.agents().all().into_iter().filter(|agent| agent.is_alive()).count();
    assert_eq!((helpers, s.state()), (1, (WorkerState::Abandoned, false, TaskState::Ready)));
}

#[rstest]
#[case::another_agent(AgentKind::Codex, "codex")]
#[case::another_model(AgentKind::Claude, "claude")]
fn given_worker_whose_agent_is_exchanged_when_looking_meanwhile_then_the_next_one_has_its_task(
    #[case] kind: AgentKind,
    #[case] program: &str,
) {
    // Given
    let s = setup();
    s.says("UserPromptSubmit");
    s.teams.observe(&s.sessions);
    let held = s.teams.hold(&s.terminal);

    // When
    s.processes.end(AGENT);
    s.scan();
    s.teams.observe(&s.sessions);
    let between = s.state();
    s.at(MINUTE / 60);
    s.teams.handed_over(&s.terminal, kind).unwrap();
    drop(held);
    s.teams.observe(&s.sessions);
    let before_it_is_found = s.state();
    s.at(MINUTE / 30);
    s.processes.run(AGENT + 1, LEADER, LEADER, program, "/w/app");
    s.scan();
    s.says_as(kind, AGENT + 1, "UserPromptSubmit");
    s.teams.observe(&s.sessions);

    // Then
    assert_eq!(between, (WorkerState::Working, false, TaskState::Running));
    assert_eq!(before_it_is_found, (WorkerState::Starting, false, TaskState::Running));
    // What the first one has used was for the task, too.
    let began: Vec<_> = s.teams.board().workers().map(|worker| worker.started_at).collect();
    assert_eq!(began, [0]);
    assert_eq!(s.state(), (WorkerState::Working, false, TaskState::Running));
}

#[test]
fn given_system_that_does_not_tell_about_processes_when_looking_then_the_worker_keeps_its_task() {
    // Given
    let s = setup();
    s.says("UserPromptSubmit");
    s.teams.observe(&s.sessions);
    s.processes.fail();
    s.scan();

    // When
    s.teams.observe(&s.sessions);

    // Then
    assert_eq!(s.state(), (WorkerState::Working, false, TaskState::Running));
}

#[test]
fn given_daemon_that_starts_again_when_a_worker_was_busy_then_it_is_cut_off_and_keeps_its_task() {
    // Given
    let mut s = setup();
    s.says("UserPromptSubmit");
    s.teams.observe(&s.sessions);
    s.write_to_worker();
    s.processes.clear();

    // When
    (s.sessions, s.teams) = open((&s.store, &s.clock, &s.ids), &s.terminals, &s.processes);
    s.teams.observe(&s.sessions);

    // Then
    assert_eq!(s.state(), (WorkerState::CutOff, false, TaskState::Running));
    assert_eq!(s.told().len(), 2);
    assert!(s.told()[1].contains("Restart its terminal to go on"), "{:?}", s.told());
    assert_eq!(s.teams.next_mail(&s.terminal)[0].body, "look at the tests, too");
}

#[rstest]
#[case::it_works("UserPromptSubmit", b"", 0)]
#[case::it_asks_the_user("PermissionRequest", b"", 0)]
#[case::the_user_is_typing("Stop", b"wait", 0)]
#[case::it_rests("Stop", b"", 1)]
fn given_agent_with_new_mail_when_delivering_then_only_a_resting_one_is_woken(
    #[case] event: &str,
    #[case] draft: &[u8],
    #[case] expected: usize,
) {
    // Given
    let s = setup();
    s.says(event);
    s.sessions.input(&s.terminal).unwrap().write_all(draft, || true).unwrap();
    s.write_to_worker();

    // When
    let prompts = s.prompts();

    // Then
    assert_eq!(prompts, expected);
}

#[test]
fn given_agent_that_was_told_when_it_does_not_read_its_mail_then_it_is_told_again_after_ten_minutes_or_for_new_mail() {
    // Given
    let s = setup();
    s.says("Stop");
    s.write_to_worker();

    // When
    let first = s.prompts();
    s.at(9 * MINUTE);
    let soon = s.prompts();
    s.at(10 * MINUTE);
    let late = s.prompts();
    s.write_to_worker();
    let newer = s.prompts();
    let mail: Vec<_> = s.teams.next_mail(&s.terminal).iter().map(|mail| mail.id.clone()).collect();
    s.teams.mark_read(&s.terminal, &mail).unwrap();
    s.at(30 * MINUTE);
    let read = s.prompts();

    // Then
    assert_eq!([first, soon, late, newer, read], [1, 1, 2, 3, 3]);
}

#[test]
fn given_daemon_that_ends_when_its_terminals_end_first_then_no_worker_counts_as_lost() {
    // Given
    let s = setup();
    s.says("UserPromptSubmit");
    s.teams.observe(&s.sessions);
    s.sessions.shut(true).unwrap();
    s.processes.end(AGENT);
    s.scan();

    // When
    s.teams.observe(&s.sessions);

    // Then
    assert_eq!(s.state(), (WorkerState::Working, false, TaskState::Running));
    assert_eq!(s.told(), Vec::<String>::new());
}

#[test]
fn given_worker_whose_worktree_takes_minutes_when_it_has_no_terminal_yet_then_nobody_is_alarmed_at_first() {
    // Given
    let s = setup();
    let hired = Hired {
        kind: AgentKind::Claude,
        session: SessionId::new("ses_later"),
        own_terminal: true,
        by: None,
        workspace: None,
        retry: false,
    };
    let new = NewTask { spec: "slow".into(), ..NewTask::default() };
    let slow = s.teams.change(|board, now| {
        let task = board.add_task(&s.run, new, now)?;
        board.hire(&task, hired, now)
    });

    let slow = slow.unwrap();

    // When
    let states = [10, 31].map(|minutes| {
        s.at(minutes * MINUTE);
        s.teams.observe(&s.sessions);
        s.teams.worker(&slow).unwrap().state
    });

    // Then
    assert_eq!(states, [WorkerState::Starting, WorkerState::Unconfirmed]);
}

#[test]
fn given_worker_with_a_quick_first_turn_when_it_ended_between_two_looks_then_it_has_taken_its_task() {
    // Given
    let s = setup();
    s.says("UserPromptSubmit");
    s.says("Stop");

    // When
    s.teams.observe(&s.sessions);
    let first = s.state();
    s.at(MINUTE);
    s.teams.observe(&s.sessions);

    // Then
    assert_eq!(first, (WorkerState::Working, false, TaskState::Running));
    assert_eq!(s.state(), (WorkerState::Working, true, TaskState::Running));
}

#[test]
fn given_worker_that_was_cut_off_when_its_agent_rests_in_the_terminal_again_then_it_is_a_resting_worker() {
    // Given
    let mut s = setup();
    s.says("UserPromptSubmit");
    s.teams.observe(&s.sessions);
    s.processes.clear();
    (s.sessions, s.teams) = open((&s.store, &s.clock, &s.ids), &s.terminals, &s.processes);
    s.sessions.restart(&s.terminal, "/w/app".into(), None, None, None).unwrap();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(AGENT, LEADER, LEADER, "claude", "/w/app/packages");
    s.scan();
    s.says("SessionStart");

    // When
    s.teams.observe(&s.sessions);
    let back = s.state();
    s.at(MINUTE);
    s.teams.observe(&s.sessions);

    // Then
    assert_eq!(back, (WorkerState::Working, false, TaskState::Running));
    assert_eq!(s.state(), (WorkerState::Working, true, TaskState::Running));
}

/// What happens while the pointer to the mail is being typed.
#[rstest]
#[case::nothing("", 1)]
#[case::somebody_types("wait", 0)]
fn given_resting_agent_when_somebody_types_during_the_delivery_then_their_text_is_not_submitted(
    #[case] keys: &'static str,
    #[case] expected: usize,
) {
    // Given
    let s = setup();
    s.says("Stop");
    s.write_to_worker();
    let input = s.sessions.input(&s.terminal).unwrap();
    let types = move || input.write_all(keys.as_bytes(), || true).unwrap();
    let looking = s.terminals.while_looking.clone();
    let later = move || *looking.lock().unwrap() = Some(Box::new(types));
    *s.clock.1.lock().unwrap() = Some(Box::new(later));

    // When
    let prompts = s.prompts();
    s.sessions.write(&s.terminal, b"\x15").unwrap();
    let again = s.prompts();

    // Then
    let typed = s.terminals.typed.lock().unwrap().clone();
    let pastes = String::from_utf8(typed).unwrap().matches("\x1b[200~").count();
    assert_eq!((prompts, again, pastes), (expected, expected, 1));
}
