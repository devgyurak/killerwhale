//! What happens when things overlap while a terminal starts, is saved, or ends.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use kw_app::agents::AgentPorts;
use kw_app::api::FailureKind;
use kw_app::changes::Changes;
use kw_app::ports::{LiveSessions, Processes, TerminalNotice};
use kw_app::sessions::{Move, NewTerminal, SessionPorts, Sessions, Target};
use kw_core::agent::{Activity, Need, Outcome, Signal};
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::path::CanonicalPath;
use kw_core::project::Workspace;
use kw_core::removal::{Known, Working};
use kw_core::session::{GridSize, SessionState};
use rstest::rstest;
use support::{Counter, FakeProcesses, FakeTerminals, LEADER, MemoryScreens, MemoryStore, MovedFolders, SetClock};

struct Setup {
    sessions: Arc<Sessions>,
    terminals: Arc<FakeTerminals>,
    processes: Arc<FakeProcesses>,
    files: Arc<MovedFolders>,
    clock: Arc<SetClock>,
}

fn setup() -> Setup {
    let terminals = Arc::new(FakeTerminals::default());
    let processes = Arc::new(FakeProcesses::default());
    processes.clear();
    let files = Arc::new(MovedFolders::default());
    let clock = Arc::new(SetClock::default());
    let ports = SessionPorts {
        store: Arc::new(MemoryStore::default()),
        screens: Arc::new(MemoryScreens::default()),
        terminals: terminals.clone(),
        clock: clock.clone(),
        ids: Arc::new(Counter::default()),
        processes: processes.clone(),
        files: files.clone(),
    };
    let agents = AgentPorts {
        store: ports.store.clone(),
        clock: ports.clock.clone(),
        ids: ports.ids.clone(),
        processes: processes.clone(),
    };
    let sessions = Arc::new(Sessions::open(ports, agents, Arc::new(Changes::default()), Vec::new()).unwrap());
    // The engine looks for agents before it counts. Without a look nobody can tell how many there are.
    sessions.agents().scan(&Vec::new, &|_| None);
    Setup { sessions, terminals, processes, files, clock }
}

fn place(id: &WorkspaceId, path: &str) -> Workspace {
    Workspace {
        id: id.clone(),
        project: ProjectId::new("prj_1"),
        name: "fix".into(),
        path: CanonicalPath::new(path).unwrap(),
        branch: None,
        head: None,
        is_main: false,
        locked: false,
        present: true,
        ignores_case: false,
        identity: None,
        created_by_us: true,
        base_ref: None,
        port_base: None,
        pinned: false,
        note: String::new(),
        created_at: 0,
    }
}

fn terminal() -> NewTerminal<'static> {
    NewTerminal {
        id: None,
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

fn working(terminals: u32, outside: u32) -> Known<Working> {
    Known::Yes(Working { terminals, outside })
}

fn send_terminal_notice(s: &Setup, notice: TerminalNotice) {
    let sinks = s.terminals.sinks.lock().unwrap();
    (sinks[0])(notice);
}

/// A stable title notice sampled at the fake clock and terminal foreground, as the terminal would send it.
fn send_title(s: &Setup, title: &str) {
    send_terminal_notice(
        s,
        TerminalNotice::TitleAt {
            title: title.into(),
            foreground: Some(s.terminals.front.load(Ordering::SeqCst)),
            after: None,
            stable: true,
            at: s.clock.0.load(Ordering::SeqCst),
        },
    );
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
    let assign = move || sessions.assign(|_| Some(Some(owner.clone())), |_| Some(Some(owner.clone())));
    *s.terminals.while_starting.lock().unwrap() = Some(Box::new(move |_| assign()));

    // When
    let session = s.sessions.create(terminal()).unwrap();

    // Then
    assert_eq!(session.workspace, Some(id.clone()));
    assert_eq!(s.sessions.count_in(&place(&id, "/w/app")), working(1, 0));
}

#[rstest]
#[case::agent_in_front("claude", 101, LEADER)]
#[case::server_in_the_background("node server.js", 102, 102)]
fn given_program_in_a_terminal_when_closing_it_then_it_is_refused_and_nothing_ends(
    #[case] command: &str,
    #[case] pid: u32,
    #[case] group: u32,
) {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(pid, LEADER, LEADER, command, "/w/app");
    s.processes.join(pid, group);
    let session = s.sessions.create(terminal()).unwrap();

    // When
    let refused = s.sessions.close_terminal(&session.id, false).unwrap_err();

    // Then
    assert_eq!(refused.kind, FailureKind::Conflict);
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 0);
}

#[rstest]
#[case::editor("vim", LEADER)]
#[case::shell_that_works("-zsh", 0)]
fn given_leader_that_does_not_wait_at_a_prompt_when_closing_then_it_is_refused(
    #[case] command: &str,
    #[case] foreground: u32,
) {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, command, "/w/app");
    let _ = (foreground != LEADER).then(|| s.processes.use_terminal(LEADER, foreground));
    let session = s.sessions.create(terminal()).unwrap();

    // When
    let refused = s.sessions.close_terminal(&session.id, false).unwrap_err();

    // Then
    assert_eq!(refused.kind, FailureKind::Conflict);
}

#[test]
fn given_system_that_does_not_tell_what_runs_when_closing_a_shell_then_it_is_refused() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    let session = s.sessions.create(terminal()).unwrap();
    s.processes.fail();

    // When
    let refused = s.sessions.close_terminal(&session.id, false).unwrap_err();

    // Then
    assert_eq!(refused.kind, FailureKind::Conflict);
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 0);
}

/// Any program can print where it is, so only what the system tells counts.
#[rstest]
#[case::really_there("/w/fix/packages", working(1, 0))]
#[case::only_says_so("/w/app", working(0, 0))]
fn given_terminal_that_says_it_moved_when_counting_then_it_counts_where_its_programs_are(
    #[case] folder: &str,
    #[case] expected: Known<Working>,
) {
    // Given
    let s = setup();
    let (first, second) = (WorkspaceId::new("ws_1"), WorkspaceId::new("ws_2"));
    *s.terminals.while_starting.lock().unwrap() =
        Some(Box::new(|notices| notices(TerminalNotice::Cwd("/w/fix/packages".into()))));
    s.sessions.create(terminal()).unwrap();
    s.processes.run(LEADER, 1, LEADER, "-zsh", folder);

    // When
    let owner = |dir: &Path| {
        let moved = dir.starts_with("/w/fix").then(|| second.clone());
        Some(moved.or_else(|| Some(first.clone())))
    };
    s.sessions.assign(owner, owner);

    // Then
    assert_eq!(s.sessions.count_in(&place(&first, "/w/app")), working(1, 0));
    assert_eq!(s.sessions.count_in(&place(&second, "/w/fix")), expected);
}

/// The user confirmed the end of those that were there.
#[test]
fn given_terminal_that_comes_while_others_end_when_ending_all_of_a_workspace_then_it_goes_on() {
    // Given
    let s = setup();
    let id = WorkspaceId::new("ws_1");
    let owner = |_: &Path| Some(Some(WorkspaceId::new("ws_1")));
    let assign = move |sessions: &Sessions| sessions.assign(owner, owner);
    s.sessions.create(terminal()).unwrap();
    assign(&s.sessions);
    let (sessions, terminated) = (s.sessions.clone(), s.terminals.terminated.clone());
    let comes = std::thread::spawn(move || {
        support::eventually(|| terminated.load(Ordering::SeqCst) == 1);
        sessions.create(terminal()).unwrap();
        assign(&sessions);
    });

    // When
    let left = s.sessions.end_all_in(&place(&id, "/w/app"), std::time::Duration::from_secs(20));
    comes.join().unwrap();

    // Then
    assert!(left.is_err());
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 1);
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

#[cfg(target_os = "macos")]
#[test]
fn given_program_left_in_a_deleted_folder_when_counting_then_any_spelling_of_its_name_counts() {
    // Given
    let s = setup();
    s.processes.run(300, 1, 300, "node left-behind.js", "/w/Cafe\u{301}/packages/web");
    let there = place(&WorkspaceId::new("ws_fix"), "/w/caf\u{e9}");
    let gone = Workspace { present: false, ignores_case: true, ..there.clone() };
    let on_a_volume_with_cases = Workspace { ignores_case: false, ..gone.clone() };

    // When
    let counts = [&gone, &on_a_volume_with_cases, &there].map(|workspace| s.sessions.count_in(workspace));

    // Then
    assert_eq!(counts, [working(0, 1), working(0, 0), working(0, 0)]);
}

#[test]
fn given_programs_that_never_said_where_they_are_when_counting_then_their_real_folder_counts() {
    // Given
    let s = setup();
    s.sessions.create(terminal()).unwrap();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/other");
    s.processes.run(200, LEADER, LEADER, "node server.js", "/w/fix/packages/web");
    s.processes.run(300, 1, 300, "node left-behind.js", "/w/fix");
    s.processes.run(301, 1, 301, "-zsh", "/w/fix");
    s.processes.run(302, 1, 302, "vim", "/w/fix-old");
    let id = WorkspaceId::new("ws_fix");

    // When
    let counts = ["/w/fix", "/w/other", "/w/none"].map(|path| s.sessions.count_in(&place(&id, path)));
    s.processes.fail();
    let failed = s.sessions.count_in(&place(&id, "/w/none"));

    // Then
    assert_eq!(counts, [working(1, 1), working(1, 0), working(0, 0)]);
    assert_eq!(failed, Known::Unknown);
}

#[test]
fn given_terminal_that_is_starting_when_the_daemon_ends_then_it_is_told_to_end() {
    // Given
    let s = setup();
    let sessions = s.sessions.clone();
    *s.terminals.while_starting.lock().unwrap() = Some(Box::new(move |_| sessions.shut(true).unwrap()));

    // When
    s.sessions.create(terminal()).unwrap();

    // Then
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 1);
}

#[test]
fn given_program_of_another_user_when_counting_then_the_folder_it_was_started_from_counts() {
    // Given
    let s = setup();
    s.processes.run(400, 1, 400, "-zsh", "/w/fix/packages");
    s.processes.run_unreadable(401, 400, 400, "sudo node server.js");
    s.processes.run_unreadable(402, 401, 400, "node server.js");
    s.processes.run_unreadable(403, 1, 403, "/usr/libexec/something");
    let id = WorkspaceId::new("ws_fix");

    // When
    let counts = ["/w/fix", "/w/other"].map(|path| s.sessions.count_in(&place(&id, path)));

    // Then
    assert_eq!(counts, [working(0, 2), working(0, 0)]);
}

/// The window looks at the changes every second or two, and has language servers for the files that are open.
#[test]
fn given_window_and_daemon_that_work_in_a_folder_when_counting_then_only_programs_of_the_user_count() {
    // Given
    let s = setup();
    s.processes.run(50, 1, 50, "killerwhale-daemon daemon run", "/");
    s.processes.run(51, 50, 50, "git status --porcelain=v2", "/w/fix");
    s.processes.without_terminal(51);
    s.processes.run(60, 1, 60, "/Applications/killerwhale.app/Contents/MacOS/killerwhale", "/");
    s.processes.run(61, 60, 60, "rust-analyzer", "/w/fix");
    s.processes.run(62, 61, 60, "cargo check", "/w/fix/packages");
    s.processes.run(70, 1, 70, "node server.js", "/w/fix/packages");
    let place = place(&WorkspaceId::new("ws_fix"), "/w/fix");

    // When
    let counted = s.sessions.count_in(&place);

    // Then
    assert_eq!(counted, working(0, 1));
    assert_eq!(s.sessions.outsiders(&place).into_iter().collect::<Vec<_>>(), [70]);
}

/// A build starts many short programs. One of them counted as a program outside of our terminals.
#[test]
fn given_program_that_ends_while_we_look_when_counting_then_only_its_terminal_counts() {
    // Given
    let s = setup();
    s.sessions.create(terminal()).unwrap();
    s.processes.run(LEADER, 1, LEADER, "sh build.sh", "/w/fix/packages");
    s.processes.run(401, LEADER, LEADER, "cc main.c", "/w/fix/packages");
    s.processes.end_once_listed(401);

    // When
    let counted = s.sessions.count_in(&place(&WorkspaceId::new("ws_fix"), "/w/fix"));

    // Then
    assert_eq!(counted, working(1, 0));
}

/// It may be anywhere, so the user has to confirm. It probably does something else, so it goes on.
#[test]
fn given_terminal_with_a_program_of_another_user_when_removing_an_unrelated_workspace_then_it_counts_and_goes_on() {
    // Given
    let s = setup();
    s.sessions.create(terminal()).unwrap();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run_unreadable(401, LEADER, LEADER, "sudo sleep 600");
    let other = place(&WorkspaceId::new("ws_other"), "/w/other");

    // When
    let counted = s.sessions.count_in(&other);
    let ended = s.sessions.end_all_in(&other, std::time::Duration::ZERO);

    // Then
    assert_eq!((counted, ended), (working(1, 0), Ok(1)));
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 0);
}

#[test]
fn given_no_room_for_input_when_writing_it_whole_then_nothing_of_it_arrives() {
    // Given
    let s = setup();
    let id = s.sessions.create(terminal()).unwrap().id;
    let text = vec![b'x'; 200 * 1024];
    let input = s.sessions.input(&id).unwrap();
    s.terminals.refuse_input.store(1, Ordering::SeqCst);

    // When
    let refused = input.write_whole(&text);
    let between = s.terminals.typed.lock().unwrap().len();
    let accepted = input.write_whole(&text);

    // Then
    assert!(refused.is_err() && accepted.is_ok());
    assert_eq!((between, s.terminals.typed.lock().unwrap().len()), (0, text.len()));
}

#[rstest]
#[case::inside_a_workspace("/w/new/web", "/w/new/web", Some("ws_1"))]
#[case::to_a_place_of_nobody("/elsewhere/web", "/w/app/packages/web", Some("ws_2"))]
fn given_running_terminal_whose_folder_was_moved_when_assigning_then_it_goes_along_if_a_workspace_has_it(
    #[case] to: &str,
    #[case] folder: &str,
    #[case] owner: Option<&str>,
) {
    // Given
    let s = setup();
    let session = s.sessions.create(terminal()).unwrap();
    s.files.0.lock().unwrap().insert(session.start_dir.clone(), to.into());
    let owner_of = |dir: &Path| {
        let mut all = [("/w/new", "ws_1"), ("/w/app", "ws_2")].into_iter();
        Some(all.find(|(place, _)| dir.starts_with(place)).map(|(_, id)| WorkspaceId::new(id)))
    };

    // When
    s.sessions.assign(owner_of, owner_of);

    // Then
    let session = s.sessions.get(&session.id).unwrap();
    assert_eq!((session.start_dir.as_path(), session.cwd.as_path()), (Path::new(folder), Path::new(folder)));
    assert_eq!(session.workspace, owner.map(WorkspaceId::new));
}

#[test]
fn given_ended_terminal_that_went_to_another_folder_when_its_workspace_is_moved_then_both_folders_follow() {
    // Given
    let s = setup();
    let id = s.sessions.create(terminal()).unwrap().id;
    let tell = s.terminals.sinks.lock().unwrap().remove(0);
    tell(TerminalNotice::Cwd("/w/app/packages".into()));
    tell(exit("last"));
    s.sessions.assign(|_| Some(Some(WorkspaceId::new("ws_1"))), |_| None);

    // When
    let moved = |id: &str, from: &str, to: &str| {
        let [from, to] = [from, to].map(|path| CanonicalPath::new(path).unwrap());
        Move { workspace: WorkspaceId::new(id), from, to }
    };
    s.sessions.follow(&[moved("ws_1", "/w/app", "/w/new"), moved("ws_2", "/w/new", "/w/app")]);

    // Then
    let session = s.sessions.get(&id).unwrap();
    assert_eq!((session.start_dir, session.cwd), ("/w/new/packages/web".into(), "/w/new/packages".into()));
}

#[test]
fn given_full_input_queue_when_pasting_then_it_waits_until_there_is_room_and_nothing_is_missing() {
    // Given
    let s = setup();
    let id = s.sessions.create(terminal()).unwrap().id;
    s.terminals.refuse_input.store(3, Ordering::SeqCst);

    // When
    let pasted = s.sessions.input(&id).unwrap().write_all(b"all of it", || true);
    s.terminals.refuse_input.store(u64::MAX, Ordering::SeqCst);
    let given_up = s.sessions.input(&id).unwrap().write_all(b"never", || false);

    // Then
    assert!(pasted.is_ok() && given_up.is_err());
    assert_eq!(*s.terminals.typed.lock().unwrap(), b"all of it");
}

#[test]
fn given_terminal_that_is_starting_when_ending_all_of_its_workspace_then_it_is_not_overlooked() {
    // Given
    let s = setup();
    let id = WorkspaceId::new("ws_1");
    let (sessions, owner) = (s.sessions.clone(), id.clone());
    let (sender, all_gone) = std::sync::mpsc::channel();
    let end_all = move || {
        sessions.assign(|_| Some(Some(owner.clone())), |_| Some(Some(owner.clone())));
        sender.send(sessions.end_all_in(&place(&owner, "/w/app"), std::time::Duration::ZERO).is_ok()).unwrap();
    };
    *s.terminals.while_starting.lock().unwrap() = Some(Box::new(move |_| end_all()));

    // When
    s.sessions.create(terminal()).unwrap();
    let now_gone = s.sessions.end_all_in(&place(&id, "/w/app"), std::time::Duration::ZERO).is_ok();

    // Then
    assert_eq!((all_gone.recv().unwrap(), now_gone), (false, false));
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 1);
}

/// The first program of a terminal ends before the others in it, and the terminal with it.
#[test]
fn given_terminal_that_ends_during_the_look_when_ending_all_of_a_workspace_then_its_last_program_is_waited_for() {
    // Given
    let s = setup();
    s.sessions.create(terminal()).unwrap();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    let (sinks, processes, others) = (s.terminals.sinks.clone(), s.processes.clone(), s.processes.clone());
    s.processes.after_listing(move || {
        processes.end(LEADER);
        sinks.lock().unwrap()[0](exit(""));
    });
    s.processes.after_listing(move || others.end(200));

    // When
    let place = place(&WorkspaceId::new("ws_1"), "/w/app");
    let left = s.sessions.end_all_in(&place, std::time::Duration::from_secs(20));

    // Then
    assert_eq!((left, s.processes.cwd(200)), (Ok(0), None));
}

/// It counts for its own workspace, so confirming that one's end has to include it.
#[test]
fn given_agent_that_works_in_another_folder_for_now_when_ending_all_of_its_workspace_then_its_terminal_ends() {
    // Given
    let s = setup();
    let fix = place(&WorkspaceId::new("ws_fix"), "/w/fix");
    s.sessions.create(terminal()).unwrap();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/fix/packages");
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| Some(Some(WorkspaceId::new("ws_fix"))));
    s.processes.move_to(200, "/w/app");
    let counted = s.sessions.count_in(&fix);

    // When
    let left = s.sessions.end_all_in(&fix, std::time::Duration::ZERO);

    // Then
    assert_eq!(counted, Known::Yes(Working { terminals: 1, outside: 0 }));
    assert_eq!((left, s.terminals.terminated.load(Ordering::SeqCst)), (Err(vec![LEADER]), 1));
}

/// A shell runs loops and `source` itself, so no other process shows that it works.
#[rstest]
#[case::at_its_prompt(None, 0)]
#[case::runs_a_script_itself(Some(301), 1)]
#[case::waits_for_a_program_elsewhere(Some(302), 1)]
#[case::waits_for_the_kw_that_asks(Some(303), 0)]
fn given_shell_in_another_application_when_counting_then_it_counts_unless_it_waits(
    #[case] foreground: Option<u32>,
    #[case] expected: u32,
) {
    // Given
    let s = setup();
    s.processes.run(301, 1, 301, "-zsh", "/w/fix/packages");
    s.processes.run(302, 301, 301, "ssh server", "/elsewhere");
    s.processes.run(303, 301, 301, "kw worktree rm fix", "/w/fix/packages");
    foreground.iter().for_each(|group| s.processes.use_terminal(301, *group));

    // When
    let count = s.sessions.count_in(&place(&WorkspaceId::new("ws_fix"), "/w/fix"));

    // Then
    assert_eq!(count, working(0, expected));
}

#[test]
fn given_programs_inside_a_folder_when_ending_all_there_then_only_our_terminals_end_and_the_rest_is_named() {
    // Given
    let s = setup();
    s.sessions.create(terminal()).unwrap();
    let owner = |_: &Path| Some(Some(WorkspaceId::new("ws_other")));
    s.sessions.assign(owner, owner);
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(101, LEADER, LEADER, "sh build.sh", "/w/fix/packages");
    s.processes.run(300, 1, 300, "claude", "/w/fix/packages/web");
    s.processes.run(301, 1, 301, "-zsh", "/w/fix");

    // When
    let left = s.sessions.end_all_in(&place(&WorkspaceId::new("ws_fix"), "/w/fix"), std::time::Duration::ZERO);

    // Then
    assert_eq!(left, Err(vec![300, LEADER]));
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 1);
}

#[test]
fn given_terminal_the_user_has_ended_when_the_daemon_ends_before_it_is_gone_then_only_the_others_were_cut_off() {
    // Given
    let s = setup();
    let ids = [s.sessions.create(terminal()).unwrap().id, s.sessions.create(terminal()).unwrap().id];
    s.sessions.stop(&ids[0]).unwrap();

    // When
    s.sessions.shut(true).unwrap();
    s.sessions.stop(&ids[1]).unwrap();
    s.terminals.sinks.lock().unwrap().iter().for_each(|sink| sink(exit("bye")));

    // Then
    let states = ids.map(|id| s.sessions.get(&id).unwrap().is_cut_off());
    assert_eq!(states, [false, true]);
}

#[test]
fn given_title_written_after_the_process_started_when_notice_arrives_then_the_agent_owns_it_and_time_is_kept() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    let session = s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    let agent = s.sessions.agents().all().remove(0);

    // When
    send_title(&s, "✳ Fix login");

    // Then
    s.sessions.claim_titles();
    let stored = s.sessions.get(&session.id).unwrap();
    let after = s.sessions.agents().get(&agent.id).unwrap();
    assert!(!agent.title_owner);
    assert_eq!((stored.title.as_str(), stored.title_at), ("✳ Fix login", 100_000));
    assert!(after.title_owner);
}

#[test]
fn given_title_written_before_the_agent_was_discovered_when_it_is_found_then_it_owns_the_title() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();

    // When
    send_title(&s, "✳ Fix login");
    s.clock.0.store(101_000, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.sessions.claim_titles();

    // Then
    let agent = s.sessions.agents().all().remove(0);
    assert!(agent.title_owner);
}

#[test]
fn given_title_written_before_the_process_started_when_the_agent_is_found_then_it_does_not_own_it() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(500, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();

    // When
    send_title(&s, "✳ Old task");
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.sessions.claim_titles();

    // Then
    let agent = s.sessions.agents().all().remove(0);
    assert!(!agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Unknown);
}

#[test]
fn given_running_terminal_with_a_title_when_it_restarts_then_the_title_and_its_time_are_cleared() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    let session = s.sessions.create(terminal()).unwrap();
    send_title(&s, "✳ Fix login");
    send_terminal_notice(&s, TerminalNotice::Exited { code: Some(0), screen: None });

    // When
    let again = s.sessions.restart(&session.id, "/w/app".into(), None, None, None).unwrap();

    // Then
    assert_eq!((again.title.as_str(), again.title_at), ("", 0));
}

/// The process of the agent began at 1000 ms.
#[rstest]
#[case::while_the_shell_is_in_front(LEADER, 50_000, false)]
#[case::before_the_agent_began(200, 999, false)]
#[case::in_the_first_moments_of_the_agent(200, 1_099, false)]
#[case::by_the_agent(200, 1_100, true)]
fn given_unmarked_title_written_before_discovery_when_the_agent_is_found_then_it_owns_only_its_own(
    #[case] front: u32,
    #[case] written_at: u64,
    #[case] expected: bool,
) {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app/packages");
    s.clock.0.store(written_at, Ordering::SeqCst);
    s.terminals.front.store(front, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();

    // When
    send_title(&s, "Fix login");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.sessions.claim_titles();

    // Then
    assert_eq!(s.sessions.agents().all().remove(0).title_owner, expected);
}

#[test]
fn given_agent_owns_the_title_when_the_shell_writes_a_new_one_then_it_loses_ownership() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    send_title(&s, "✳ Fix login");
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    let agent = s.sessions.agents().all().remove(0);
    assert!(agent.title_owner);

    // When
    s.terminals.front.store(LEADER, Ordering::SeqCst);
    send_title(&s, "vim main.rs");

    // Then
    s.sessions.claim_titles();
    let after = s.sessions.agents().get(&agent.id).unwrap();
    assert!(!after.title_owner);
}

#[test]
fn given_an_older_agent_in_front_when_it_writes_the_title_then_only_it_owns_it() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.processes.run(201, LEADER, LEADER, "codex", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    let older = s.sessions.agents().all().into_iter().find(|agent| agent.pid == Some(200)).unwrap();
    let newer = s.sessions.agents().all().into_iter().find(|agent| agent.pid == Some(201)).unwrap();

    // When
    send_title(&s, "✳ Fix login");
    s.sessions.claim_titles();

    // Then
    assert!(s.sessions.agents().get(&older.id).unwrap().title_owner);
    assert!(!s.sessions.agents().get(&newer.id).unwrap().title_owner);
}

#[test]
fn given_suspended_codex_when_the_shell_writes_a_title_then_its_status_stays() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    send_title(&s, "⠹ Fix login");
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    let working = s.sessions.agents().all().remove(0).status.activity;

    // When
    s.terminals.front.store(LEADER, Ordering::SeqCst);
    send_title(&s, "shop (main)");

    // Then
    let after = s.sessions.agents().all().remove(0);
    assert_eq!((working, after.status.activity), (Activity::Working, Activity::Working));
}

#[test]
fn given_stable_title_notice_when_it_arrives_then_the_agent_owns_it() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    let agent = s.sessions.agents().all().remove(0);

    // When
    send_terminal_notice(
        &s,
        TerminalNotice::TitleAt {
            title: "✳ Fix login".into(),
            foreground: Some(200),
            after: None,
            stable: true,
            at: 100_000,
        },
    );

    // Then
    let after = s.sessions.agents().get(&agent.id).unwrap();
    assert!(after.title_owner);
}

#[test]
fn given_unstable_title_notice_when_it_arrives_then_the_agent_loses_ownership_and_status() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    send_title(&s, "⠂ Fix login");
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    let owner = s.sessions.agents().all().remove(0).title_owner;

    // When
    send_terminal_notice(
        &s,
        TerminalNotice::TitleAt {
            title: "shop (main)".into(),
            foreground: Some(200),
            after: None,
            stable: false,
            at: 100_000,
        },
    );

    // Then
    let after = s.sessions.agents().all().remove(0);
    assert!(owner);
    assert!(!after.title_owner);
    assert_eq!(after.status.activity, Activity::Working);
}

#[test]
fn given_unstable_title_with_marked_after_group_when_it_arrives_then_ownership_recovers() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    send_title(&s, "⠂ Fix login");
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);

    // When
    send_terminal_notice(
        &s,
        TerminalNotice::TitleAt {
            title: "✳ Fix login".into(),
            foreground: Some(999),
            after: Some(200),
            stable: false,
            at: 100_000,
        },
    );

    // Then
    let after = s.sessions.agents().all().remove(0);
    assert!(after.title_owner);
    assert_eq!(after.status.activity, Activity::Done(Outcome::Completed));
}

#[test]
fn given_unstable_title_with_marked_before_group_when_it_arrives_then_ownership_recovers() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    send_title(&s, "⠂ Fix login");
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);

    // When
    send_terminal_notice(
        &s,
        TerminalNotice::TitleAt {
            title: "✳ Fix login".into(),
            foreground: Some(200),
            after: Some(999),
            stable: false,
            at: 100_000,
        },
    );

    // Then
    let after = s.sessions.agents().all().remove(0);
    assert!(after.title_owner);
    assert_eq!(after.status.activity, Activity::Done(Outcome::Completed));
}

#[test]
fn given_unstable_unmarked_title_with_the_shell_in_front_before_when_it_arrives_then_the_agent_does_not_get_it() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    send_title(&s, "⠹ Fix login");

    // When
    send_terminal_notice(
        &s,
        TerminalNotice::TitleAt {
            title: "./start.sh --fast".into(),
            foreground: Some(LEADER),
            after: Some(200),
            stable: false,
            at: 100_000,
        },
    );
    s.clock.0.store(101_000, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);

    // Then
    let after = s.sessions.agents().all().remove(0);
    assert!(!after.title_owner);
    assert_eq!(after.status.activity, Activity::Working);
}

#[test]
fn given_unmarked_title_in_a_folder_named_like_a_shell_word_when_it_returns_then_it_is_claimed() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app/wait");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.terminals.front.store(LEADER, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.terminals.front.store(200, Ordering::SeqCst);

    // When
    send_title(&s, "wait");
    s.clock.0.store(101_000, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);

    // Then
    let after = s.sessions.agents().all().remove(0);
    assert!(after.title_owner);
    assert_eq!(after.status.activity, Activity::Idle);
}

#[test]
fn given_child_program_spinner_title_when_it_is_in_front_then_it_does_not_name_the_agent() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.processes.run(300, 200, LEADER, "npm run dev", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(300, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);

    // When
    send_title(&s, "⠋ Installing packages");

    // Then
    let after = s.sessions.agents().all().remove(0);
    assert!(!after.title_owner);
    assert_eq!(after.title_applied_at, 0);
}

#[test]
fn given_unmarked_title_after_returning_to_the_foreground_when_scanned_later_then_it_is_claimed() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.terminals.front.store(LEADER, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.terminals.front.store(200, Ordering::SeqCst);

    // When
    send_title(&s, "Fix login | shop");
    s.clock.0.store(101_000, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);

    // Then
    let after = s.sessions.agents().all().remove(0);
    assert!(after.title_owner);
    assert_eq!(after.status.activity, Activity::Idle);
}

#[test]
fn given_held_title_when_a_newer_title_applies_then_the_old_hold_is_dropped() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.terminals.front.store(LEADER, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.terminals.front.store(200, Ordering::SeqCst);
    send_title(&s, "Fix one | shop");

    // When
    s.clock.0.store(101_000, Ordering::SeqCst);
    send_title(&s, "Fix two | shop");
    s.clock.0.store(102_000, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);

    // Then
    let after = s.sessions.agents().all().remove(0);
    assert!(after.title_owner);
    assert_eq!(after.title_applied_at, 101_000);
}

#[test]
fn given_unstable_program_report_when_agent_is_suspended_then_it_does_not_receive_it() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    s.terminals.front.store(LEADER, Ordering::SeqCst);
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    let agent = s.sessions.agents().all().remove(0);

    // When
    send_terminal_notice(
        &s,
        TerminalNotice::ProgramAt {
            signal: Signal::NeedsYou(Need::Permission),
            foreground: Some(999),
            after: None,
            stable: false,
        },
    );

    // Then
    let after = s.sessions.agents().get(&agent.id).unwrap();
    assert!(!matches!(after.status.activity, Activity::NeedsYou(_)));
}

#[rstest]
#[case::report(
    TerminalNotice::ProgramAt {
        signal: Signal::NeedsYou(Need::Permission), foreground: Some(300), after: Some(LEADER), stable: false,
    },
    Activity::NeedsYou(Need::Permission),
)]
#[case::marked_title(
    TerminalNotice::TitleAt {
        title: "Codex | Action Required".into(), foreground: Some(300), after: Some(LEADER), stable: false, at: 200_000,
    },
    Activity::NeedsYou(Need::Permission),
)]
fn given_agent_behind_a_relay_when_the_relay_leaves_the_front_during_a_read_then_the_agent_receives_it(
    #[case] notice: TerminalNotice,
    #[case] expected: Activity,
) {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(300, LEADER, LEADER, "script -q /dev/null codex", "/w/app");
    s.processes.run(400, 300, 400, "codex", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(300, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    let agent = s.sessions.agents().all().remove(0);
    s.clock.0.store(200_000, Ordering::SeqCst);
    s.terminals.front.store(LEADER, Ordering::SeqCst);

    // When
    send_terminal_notice(&s, notice);

    // Then
    assert_eq!(s.sessions.agents().get(&agent.id).unwrap().status.activity, expected);
}

#[test]
fn given_unstable_program_report_when_the_after_group_is_the_agents_then_it_receives_it() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.terminals.front.store(200, Ordering::SeqCst);
    s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| None);
    let agent = s.sessions.agents().all().remove(0);

    // When
    send_terminal_notice(
        &s,
        TerminalNotice::ProgramAt {
            signal: Signal::NeedsYou(Need::Permission),
            foreground: Some(999),
            after: Some(200),
            stable: false,
        },
    );

    // Then
    let after = s.sessions.agents().get(&agent.id).unwrap();
    assert_eq!(after.status.activity, Activity::NeedsYou(Need::Permission));
}

fn agent_in_front(s: &Setup) -> (kw_core::id::SessionId, kw_core::agent::Agent) {
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.terminals.front.store(200, Ordering::SeqCst);
    let session = s.sessions.create(terminal()).unwrap();
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| Some(Some(WorkspaceId::new("ws_app"))));
    let agent = s.sessions.agents().all().remove(0);
    (session.id, agent)
}

#[test]
fn given_foreground_changed_before_paste_when_pasting_a_review_note_then_nothing_is_typed() {
    // Given
    let s = setup();
    let (session, agent) = agent_in_front(&s);
    let input = s.sessions.input(&session).unwrap();
    let front = input.foreground().unwrap();
    let typed = input.typing_count();
    s.terminals.front.store(LEADER, Ordering::SeqCst);

    let target = Target { agent: &agent.id, front, worktree: None, checks_asking: false, needs_paste: false };

    // When
    let pasted = input.paste_untouched(&target, typed, b"review").unwrap();

    // Then
    assert!(!pasted);
    assert!(s.terminals.typed.lock().unwrap().is_empty());
}

#[test]
fn given_foreground_changed_before_submit_when_submitting_a_review_note_then_no_enter_is_pressed() {
    // Given
    let s = setup();
    let (session, agent) = agent_in_front(&s);
    let input = s.sessions.input(&session).unwrap();
    let front = input.foreground().unwrap();
    let untouched = input.typing_count() + 1;
    let target = Target { agent: &agent.id, front, worktree: None, checks_asking: false, needs_paste: false };
    assert!(input.paste_untouched(&target, untouched - 1, b"review").unwrap());
    s.terminals.front.store(LEADER, Ordering::SeqCst);
    let before = s.terminals.typed.lock().unwrap().clone();

    // When
    let submitted = input.submit_untouched(&target, untouched, |line| line.len() == Some(b"review".len())).unwrap();

    // Then
    assert!(!submitted);
    assert_eq!(*s.terminals.typed.lock().unwrap(), before);
}

#[test]
fn given_shell_with_typed_text_when_closing_it_untouched_then_it_is_refused() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    let session = s.sessions.create(terminal()).unwrap();
    s.sessions.write(&session.id, b"mine").unwrap();

    // When
    let refused = s.sessions.close_terminal_untouched(&session.id, session.started_at).unwrap_err();

    // Then
    assert_eq!(refused.kind, FailureKind::Conflict);
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 0);
}

/// A shell can begin something by itself, and then it is no longer in front.
#[test]
fn given_idle_shell_when_something_begins_at_the_last_moment_then_it_is_not_ended() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    let session = s.sessions.create(terminal()).unwrap();
    let front = s.terminals.front.clone();
    *s.terminals.while_looking.lock().unwrap() = Some(Box::new(move || front.store(102, Ordering::SeqCst)));

    // When
    let refused = s.sessions.close_terminal_untouched(&session.id, session.started_at).unwrap_err();

    // Then
    assert_eq!(refused.kind, FailureKind::Conflict);
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 0);
}

/// Whoever wants the first run to end does not know of the second.
#[test]
fn given_shell_that_was_started_again_when_closing_the_first_run_untouched_then_the_second_goes_on() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    let first = s.sessions.create(terminal()).unwrap();
    send_terminal_notice(&s, TerminalNotice::Exited { code: Some(0), screen: None });
    s.clock.0.fetch_add(1_000, Ordering::SeqCst);
    s.sessions.restart(&first.id, "/w/app".into(), None, None, None).unwrap();

    // When
    let refused = s.sessions.close_terminal_untouched(&first.id, first.started_at).unwrap_err();

    // Then
    assert_eq!(refused.kind, FailureKind::Conflict);
    assert_eq!(s.terminals.terminated.load(Ordering::SeqCst), 0);
    assert!(s.sessions.get(&first.id).unwrap().is_running());
}

#[test]
fn given_shell_that_ended_by_itself_when_closing_it_untouched_then_it_stays_with_its_last_output() {
    // Given
    let s = setup();
    s.processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    let session = s.sessions.create(terminal()).unwrap();
    send_terminal_notice(&s, TerminalNotice::Exited { code: Some(1), screen: None });

    // When
    let refused = s.sessions.close_terminal_untouched(&session.id, session.started_at).unwrap_err();

    // Then
    assert_eq!(refused.kind, FailureKind::Conflict);
    assert!(s.sessions.get(&session.id).is_ok());
}
