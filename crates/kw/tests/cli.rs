//! The real program with a real daemon, in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rstest::rstest;

use kw_app::api::{Caller, NewAgent, NewSession, Reply, Request, State, StreamEvent};
use kw_core::agent::{Agent, AgentKind};
use kw_core::id::{AgentId, SessionId, WorkspaceId};
use kw_core::project::Workspace;
use kw_core::session::Session;
use kw_ipc::{Client, ClientError, Endpoint, StateStream, TerminalMessage, TerminalStream};
use support::{World, isolated, write_program};

fn send(socket: &mut UnixStream, json: &[u8]) {
    let length = u32::try_from(json.len()).unwrap().to_le_bytes();
    socket.write_all(&[&length[..], &[0], json].concat()).unwrap();
}

fn receive(socket: &mut UnixStream) -> String {
    let mut head = [0; 5];
    socket.read_exact(&mut head).unwrap();
    let mut body = vec![0; u32::from_le_bytes(head[..4].try_into().unwrap()) as usize];
    socket.read_exact(&mut body).unwrap();
    String::from_utf8(body).unwrap()
}

fn find(list: &serde_json::Value, wanted: impl Fn(&serde_json::Value) -> bool) -> &serde_json::Value {
    list.as_array().unwrap().iter().find(|item| wanted(item)).unwrap()
}

fn output_until(stream: &mut TerminalStream, text: &str) -> String {
    let mut seen = String::new();
    while !seen.contains(text) {
        if let TerminalMessage::Output(bytes) = stream.recv().unwrap().expect("the stream ended") {
            seen.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    seen
}

#[test]
fn given_monorepo_when_working_from_a_subfolder_then_terminal_belongs_to_its_worktree() {
    // Given
    let world = World::new();
    world.kw("app/packages/web", &["project", "add"]);

    // When
    let terminal = world.id("app/packages/web", &["terminal", "create", "--", "sh", "-c", "pwd; env; read x"]);

    // Then
    world.until_shown(&terminal, &format!("KILLERWHALE_WORKSPACE_PATH={}", world.path("app").display()));
    let screen = world.kw("", &["terminal", "read", &terminal]);
    assert!(screen.starts_with(world.path("app/packages/web").to_str().unwrap()), "{screen}");
    assert!(world.kw("app/packages", &["worktree", "current"]).contains(world.path("app").to_str().unwrap()));
}

/// What a window hears, until this is so.
fn until_told(window: &mut StateStream, is_so: impl Fn(&[Workspace]) -> bool) {
    while !is_so(&window.recv().unwrap().workspaces) {}
}

#[test]
fn given_open_window_when_somebody_else_makes_switches_and_deletes_a_worktree_then_it_hears_each_time() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    let mut window = world.client().subscribe().unwrap();
    let linked = world.path("elsewhere").display().to_string();
    until_told(&mut window, |all| all.len() == 1);

    // When
    world.git("app", &["worktree", "add", "-q", "-b", "fix", &linked]);
    until_told(&mut window, |all| all.iter().any(|w| w.branch.as_deref() == Some("fix")));
    world.git("elsewhere", &["switch", "-q", "-c", "other"]);
    until_told(&mut window, |all| all.iter().any(|w| w.branch.as_deref() == Some("other")));
    std::fs::remove_dir_all(&linked).unwrap();
    until_told(&mut window, |all| all.iter().any(|w| !w.present));
    world.git("app", &["worktree", "prune"]);

    // Then
    until_told(&mut window, |all| all.len() == 1);
}

#[test]
fn given_choice_when_to_stay_awake_when_the_daemon_starts_again_then_it_is_kept() {
    // Given
    let world = World::new();
    let before = world.kw("", &["awake"]);

    // When
    world.kw("", &["awake", "off"]);
    world.kw("", &["daemon", "stop"]);

    // Then
    assert_eq!(before, "agents  (may sleep)");
    assert_eq!(world.kw("", &["awake"]), "off  (may sleep)");
    let file = std::fs::read_to_string(world.path("kw/settings.toml")).unwrap();
    assert!(file.ends_with("[agents]\nstay_awake = \"off\"\n"), "{file}");
}

#[test]
fn given_agent_at_work_when_looking_then_the_computer_is_kept_awake_as_when_asked_to_always() {
    // Given
    let world = World::new();
    let busy = AGENT.replace("tell Stop", "sleep 60");
    world.tool("claude", &busy);
    world.kw("app", &["project", "add"]);
    let always = [world.kw("", &["awake", "always"]), world.kw("", &["awake"])];
    world.kw("", &["awake", "agents"]);

    // When
    world.kw("app", &["agent", "start", "claude"]);
    world.until_listed("idle");
    let before = world.kw("", &["awake"]);
    world.kw("", &["agent", "send", "claude", "the login"]);

    // Then
    assert_eq!(always[1], "always  (kept awake)");
    assert_eq!(before, "agents  (may sleep)");
    world.until("the computer is kept awake", || world.kw("", &["awake"]) == "agents  (kept awake)");
}

#[test]
fn given_group_when_renaming_it_then_its_projects_are_listed_under_the_new_name() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["project", "group", "app", "Work"]);

    // When
    world.kw("", &["project", "rename-group", "Work", "Paid"]);

    // Then
    assert!(world.kw("", &["project", "list"]).ends_with("(Paid)"));
    assert!(world.refusal("", &["project", "rename-group", "Work", "Other"]).contains("Work"));
}

#[test]
fn given_running_terminal_when_client_is_gone_then_it_can_be_read_written_and_waited_for() {
    // Given
    let world = World::new();
    let terminal =
        world.id("app", &["terminal", "create", "--name", "job", "--", "sh", "-c", "read x; echo got $x; exit 4"]);

    // When
    world.kw("", &["terminal", "send", "job", "hello", "--enter"]);
    let waited = world.kw("", &["terminal", "wait", &terminal, "--timeout", "20"]);

    // Then
    assert!(waited.contains("exited 4"), "{waited}");
    assert!(world.kw("", &["terminal", "read", "job"]).contains("got hello"));
}

#[test]
fn given_terminal_that_keeps_running_when_waiting_runs_out_then_exit_code_says_so() {
    // Given
    let world = World::new();
    let terminal = world.id("app", &["terminal", "create", "--", "sleep", "600"]);

    // When
    let out = world.run("", &["terminal", "wait", &terminal, "--timeout", "0"]);

    // Then
    assert_eq!(out.status.code(), Some(75));
}

#[test]
fn given_terminal_when_closing_it_then_an_idle_shell_goes_at_once_and_work_only_when_forced() {
    // Given
    let world = World::new();
    let idle = world.id("app", &["terminal", "create", "--", "bash", "--norc", "--noprofile", "-i"]);
    let working = world.id("app", &["terminal", "create", "--", "sleep", "600"]);
    world.kw("", &["terminal", "send", &idle, "--enter", "echo rea''dy"]);
    world.until_shown(&idle, "ready");

    // When
    let refused = world.refusal("", &["terminal", "close", &working]);
    // It may still be on its way back to the prompt.
    world.until("the end of the idle one", || world.run("", &["terminal", "close", &idle]).status.success());
    world.kw("", &["terminal", "close", "--force", &working]);

    // Then
    assert!(refused.contains("something runs in terminal"), "{refused}");
    let left = world.kw("", &["--json", "status"]);
    assert!(!left.contains(&idle) && !left.contains(&working), "{left}");
}

#[test]
fn given_worktree_with_a_terminal_when_removing_then_it_waits_for_the_terminal_and_can_be_restored() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    world.kw("app/packages/web", &["worktree", "create", "fix"]);
    let folder = world.path("kw/worktrees/app/fix");
    std::fs::write(folder.join("draft.txt"), "draft").unwrap();
    let terminal = world.id("", &["terminal", "create", "--worktree", "fix", "--", "sleep", "600"]);

    // When
    let refused = world.refusal("", &["worktree", "rm", "fix"]);
    world.kw("", &["terminal", "stop", &terminal]);
    world.kw("", &["terminal", "wait", &terminal, "--timeout", "20"]);
    world.kw("", &["worktree", "rm", "fix"]);
    let gone = !folder.exists();
    let archive = world.id("", &["worktree", "archives"]);
    world.kw("", &["worktree", "restore", &archive]);

    // Then
    assert!(refused.contains("LiveSessions"), "{refused}");
    assert!(gone);
    assert_eq!(std::fs::read_to_string(folder.join("draft.txt")).unwrap(), "draft");
}

#[test]
fn given_daemon_killed_without_warning_when_starting_again_then_terminal_is_marked_and_can_run_again() {
    // Given
    let world = World::new();
    let terminal = world.id("app", &["terminal", "create", "--", "sh", "-c", "echo started; sleep 600"]);
    world.until_shown(&terminal, "started");
    let kill = Command::new("kill").args(["-9", &world.daemon_pid().to_string()]).status().unwrap();

    // When
    let listed = world.kw("", &["terminal", "list"]);
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    assert!(kill.success());
    assert!(listed.contains("interrupted"), "{listed}");
    world.until_shown(&terminal, "started");
}

#[test]
fn given_daemon_that_dies_while_a_client_connects_when_greeting_then_it_counts_as_not_running() {
    // Given
    let world = World::new();
    let endpoint = Endpoint::new(world.path("kw"));
    endpoint.prepare().unwrap();
    let listener = std::os::unix::net::UnixListener::bind(endpoint.socket()).unwrap();
    let dying = std::thread::spawn(move || drop(listener.accept().unwrap()));

    // When
    let result = Client::connect(&endpoint, Caller { session: None, cwd: None });
    dying.join().unwrap();

    // Then
    assert!(matches!(result, Err(ClientError::NotRunning)));
}

#[test]
fn given_running_terminal_when_stopping_the_daemon_then_it_is_refused_unless_forced() {
    // Given
    let world = World::new();
    let terminal = world.id("app", &["terminal", "create", "--", "sh", "-c", "echo kept; sleep 600"]);
    world.until_shown(&terminal, "kept");

    // When
    let refused = world.refusal("", &["daemon", "stop"]);
    world.kw("", &["daemon", "stop", "--force"]);
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    assert!(refused.contains("still running"), "{refused}");
    world.until_shown(&terminal, "kept\nkept");
}

#[test]
fn given_many_clients_at_once_when_no_daemon_runs_then_all_reach_the_same_one() {
    // Given
    let world = World::new();
    let start =
        || world.command(&world.path(""), &["daemon", "start"]).stdout(std::process::Stdio::piped()).spawn().unwrap();

    // When
    let clients: Vec<_> = std::iter::repeat_with(start).take(8).collect();
    let mut answers: Vec<_> = clients.into_iter().map(|c| c.wait_with_output().unwrap().stdout).collect();

    // Then
    answers.dedup();
    assert_eq!(answers.len(), 1);
    assert!(answers[0].starts_with(b"running"));
}

#[test]
fn given_terminal_that_moved_to_another_worktree_when_restarting_then_it_belongs_there_for_good() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let target = world.path("kw/worktrees/app/fix/packages/web");
    let script = format!("printf '\\033]7;file://localhost{}\\007'; echo moved", target.display());
    let terminal = world.id("app", &["terminal", "create", "--", "sh", "-c", &script]);
    world.kw("", &["terminal", "wait", &terminal, "--timeout", "20"]);

    // When
    world.kw("", &["terminal", "restart", &terminal]);
    world.kw("app", &["worktree", "create", "other"]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["status", "--json"])).unwrap();
    let fix = find(&state["workspaces"], |w| w["branch"] == "fix")["id"].clone();
    assert_eq!(find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"], fix);
}

#[test]
fn given_attached_client_when_it_types_and_leaves_then_the_terminal_keeps_running() {
    // Given
    let world = World::new();
    let id = world.id("app", &["terminal", "create", "--", "sh", "-c", "echo before; read x; echo got $x; sleep 600"]);
    world.until_shown(&id, "before");
    let mut stream = world.client().attach(SessionId::new(id.clone()), None).unwrap();

    // When
    stream.writer.write(b"typed\r").unwrap();
    let output = output_until(&mut stream, "got typed");
    stream.writer.close();
    drop(stream);

    // Then
    assert!(output.contains("got typed"));
    assert!(world.kw("", &["terminal", "list"]).contains("running"));
}

#[test]
fn given_client_of_an_ended_terminal_when_it_types_after_a_restart_then_the_new_program_does_not_get_it() {
    // Given
    let world = World::new();
    let id = world.id("app", &["terminal", "create", "--", "sh", "-c", "echo ready; read x; echo got $x; read y"]);
    world.until_shown(&id, "ready");
    let mut old = world.client().attach(SessionId::new(id.clone()), None).unwrap();
    old.writer.write(b"first\r").unwrap();
    output_until(&mut old, "got first");
    old.writer.write(b"\r").unwrap();
    world.kw("", &["terminal", "wait", &id, "--timeout", "20"]);
    world.kw("", &["terminal", "restart", &id]);
    let mut new = world.client().attach(SessionId::new(id), None).unwrap();

    // When
    // Many, so that the first ones arrive before the client below types.
    // The daemon has closed the old connection, or is about to.
    let _ = old.writer.write(&b"late\r".repeat(200));
    new.writer.write(b"second\r").unwrap();
    let output = output_until(&mut new, "got ");

    // Then
    assert!(!output.contains("late"), "{output}");
}

#[test]
fn given_ended_terminal_when_attaching_then_its_last_screen_and_the_end_are_shown() {
    // Given
    let world = World::new();
    let id = world.id("app", &["terminal", "create", "--", "sh", "-c", "echo last words; exit 3"]);
    world.kw("", &["terminal", "wait", &id, "--timeout", "20"]);

    // When
    let mut stream = world.client().attach(SessionId::new(id), None).unwrap();

    // Then
    let screen = String::from_utf8(kw_term::redraw(&stream.snapshot).unwrap()).unwrap();
    assert!(screen.contains("last words"), "{screen}");
    assert_eq!(stream.recv().unwrap(), Some(TerminalMessage::Event(StreamEvent::Exited { code: Some(3) })));
}

#[test]
fn given_client_of_another_version_when_connecting_then_it_learns_ours_and_the_daemon_goes_on() {
    // Given
    let world = World::new();
    world.kw("", &["daemon", "start"]);
    let mut socket = UnixStream::connect(Endpoint::new(world.path("kw")).socket()).unwrap();

    // When
    send(&mut socket, br#"{"protocol":999,"caller":{"session":null,"cwd":null}}"#);
    let mut answer = Vec::new();
    socket.read_to_end(&mut answer).unwrap();

    // Then
    assert!(String::from_utf8_lossy(&answer).contains(r#""protocol":3"#));
    assert!(world.kw("", &["daemon", "status"]).starts_with("running"));
}

#[test]
fn given_worktrees_with_slashes_in_their_branch_when_naming_one_then_the_current_folder_does_not_matter() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "feat/one"]);
    world.kw("app", &["worktree", "create", "feat/two"]);
    let list: serde_json::Value = serde_json::from_str(&world.kw("app", &["--json", "worktree", "list"])).unwrap();
    let two = find(&list, |w| w["branch"] == "feat/two")["path"].as_str().unwrap().to_owned();
    let one_id = find(&list, |w| w["branch"] == "feat/one")["id"].as_str().unwrap().to_owned();

    // When
    let unknown = world.refusal(&two, &["worktree", "rm", "feat/three"]);
    let too_short = world.refusal(&two, &["worktree", "rm", &one_id[3..5]]);
    world.kw(&two, &["worktree", "rm", "feat/one"]);

    // Then
    assert!(unknown.contains("no worktree matches"), "{unknown}");
    assert!(too_short.contains("no worktree matches"), "{too_short}");
    let left = world.kw("app", &["worktree", "list"]);
    assert!(left.contains("feat/two") && !left.contains("feat/one"), "{left}");
}

#[test]
fn given_empty_text_when_sending_with_enter_then_nothing_is_submitted() {
    // Given
    let world = World::new();
    let id = world.id("app", &["terminal", "create", "--", "sh", "-c", "echo ready; read x; echo got $x; sleep 600"]);
    world.until_shown(&id, "ready");
    world.kw("app", &["terminal", "send", &id, "typed"]);

    // When
    let refused = world.refusal("app", &["terminal", "send", &id, "", "--enter"]);
    world.kw("app", &["terminal", "send", &id, " more", "--enter"]);

    // Then
    assert!(refused.contains("the text is empty"), "{refused}");
    world.until_shown(&id, "got typed more");
}

#[test]
fn given_terminal_that_attaches_to_itself_when_attaching_then_it_is_refused() {
    // Given
    let world = World::new();
    let id = world.id("app", &["terminal", "create", "--", "sh", "-c", "sleep 600"]);
    let caller = Caller { session: Some(SessionId::new(id.clone())), cwd: None };
    let client = Client::connect(&Endpoint::new(world.path("kw")), caller).unwrap();

    // When
    let refused = client.attach(SessionId::new(id), None).err().unwrap();

    // Then
    assert!(refused.to_string().contains("cannot show itself"), "{refused}");
}

#[test]
fn given_daemon_of_another_version_when_stopping_then_it_is_asked_in_its_own_version() {
    // Given
    let world = World::new();
    let endpoint = Endpoint::new(world.path("kw"));
    let lock = endpoint.lock().unwrap().unwrap();
    let listener = endpoint.listen(&lock).unwrap();
    let daemon = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        send(&mut socket, br#"{"protocol":7,"version":"9.9.9"}"#);
        let heard = [receive(&mut socket), receive(&mut socket)];
        send(&mut socket, br#"{"ok":{"reply":"done"}}"#);
        drop(lock);
        heard
    });

    // When
    let said = world.kw("", &["daemon", "stop", "--force"]);

    // Then
    let [hello, request] = daemon.join().unwrap();
    assert_eq!(said, "stopped");
    assert!(hello.contains(r#""protocol":7"#), "{hello}");
    assert_eq!(request, r#"{"do":"shutdown","force":true}"#);
}

#[test]
fn given_daemon_of_the_older_protocol_when_connecting_then_it_is_greeted_in_its_own_protocol() {
    // Given
    let world = World::new();
    let endpoint = Endpoint::new(world.path("kw"));
    let lock = endpoint.lock().unwrap().unwrap();
    let listener = endpoint.listen(&lock).unwrap();
    let daemon = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        send(&mut socket, br#"{"protocol":1,"version":"0.1.2"}"#);
        let heard = receive(&mut socket);
        drop(lock);
        heard
    });

    // When
    let client = Client::connect(&endpoint, Caller { session: None, cwd: None }).unwrap();

    // Then
    let hello = daemon.join().unwrap();
    assert!(hello.contains(r#""protocol":1"#), "{hello}");
    assert_eq!(client.daemon_version, "0.1.2");
}

#[test]
fn given_older_daemon_that_does_not_know_a_request_when_asking_then_its_age_is_told_and_not_what_it_knows() {
    // Given
    let world = World::new();
    let endpoint = Endpoint::new(world.path("kw"));
    let lock = endpoint.lock().unwrap().unwrap();
    let listener = endpoint.listen(&lock).unwrap();
    let daemon = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        send(&mut socket, br#"{"protocol":1,"version":"0.1.0"}"#);
        let _heard = [receive(&mut socket), receive(&mut socket)];
        let message = "unreadable request: unknown variant `refresh_limits`, expected one of `ping`, `state`";
        let answer = serde_json::json!({"error": {"kind": "invalid", "message": message}});
        send(&mut socket, answer.to_string().as_bytes());
        drop(lock);
    });

    // When
    let refused = world.refusal("", &["limits", "--refresh"]);

    // Then
    daemon.join().unwrap();
    assert!(refused.contains("started by another version") && refused.contains("kw daemon restart"), "{refused}");
    assert!(refused.contains("refresh_limits") && !refused.contains("ping"), "{refused}");
}

#[test]
fn given_daemon_whose_socket_was_deleted_when_stopping_then_its_process_is_named() {
    // Given
    let world = World::new();
    let pid = {
        world.kw("", &["daemon", "start"]);
        world.daemon_pid()
    };
    let (socket, aside) = (Endpoint::new(world.path("kw")).socket(), world.path("aside.sock"));
    std::fs::rename(&socket, &aside).unwrap();

    // When
    let refused = world.refusal("", &["daemon", "stop"]);
    std::fs::rename(&aside, &socket).unwrap();

    // Then
    assert!(refused.contains(&format!("process {pid},")), "{refused}");
}

#[test]
fn given_file_left_open_by_the_caller_when_the_daemon_starts_then_it_does_not_keep_it() {
    // Given
    let world = World::new();
    let pipe = world.path("pipe");
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let (sender, closed) = std::sync::mpsc::channel();
    let reading = pipe.clone();
    std::thread::spawn(move || sender.send(std::fs::read(reading).unwrap()));

    // When
    let mut shell = Command::new("sh");
    isolated(&mut shell, &world.path(""));
    let script = format!("exec 7>'{}'; '{}' daemon start", pipe.display(), env!("CARGO_BIN_EXE_kw"));
    assert!(shell.args(["-c", &script]).status().unwrap().success());

    // Then
    assert!(closed.recv_timeout(Duration::from_secs(10)).is_ok(), "the daemon holds the pipe open");
    assert!(world.daemon_pid() > 0);
}

#[test]
fn given_unreadable_request_when_received_then_it_is_refused_and_the_connection_stays_usable() {
    // Given
    let world = World::new();
    world.kw("", &["daemon", "start"]);
    let mut socket = UnixStream::connect(Endpoint::new(world.path("kw")).socket()).unwrap();
    receive(&mut socket);
    send(&mut socket, br#"{"protocol":3,"caller":{"session":null,"cwd":null}}"#);

    // When
    send(&mut socket, br#"{"do":"no_such_thing"}"#);
    let refused = receive(&mut socket);
    send(&mut socket, br#"{"do":"ping"}"#);
    let pong = receive(&mut socket);

    // Then
    assert!(refused.contains("unreadable request"), "{refused}");
    assert!(pong.contains("pid"), "{pong}");
}

#[rstest]
#[case::ordinary_repository(&["init", "-q"])]
#[case::git_data_in_another_folder(&["init", "-q", "--separate-git-dir", "../data.git"])]
fn given_worktree_created_by_an_agent_when_starting_a_terminal_in_its_subfolder_then_it_belongs_there(
    #[case] init: &[&str],
) {
    // Given
    let world = World::new();
    let git = |args: &[&str]| {
        let mut git = Command::new("git");
        isolated(&mut git, &world.path(""));
        git.current_dir(world.path("app")).args(args).status()
    };
    git(init).unwrap();
    world.kw("app", &["project", "add"]);
    let added = git(&["worktree", "add", "-q", ".claude/worktrees/task"]);

    // When
    let current = world.kw("app/.claude/worktrees/task/packages/web", &["worktree", "current"]);

    // Then
    assert!(added.unwrap().success());
    assert!(current.contains(".claude/worktrees/task"), "{current}");
}

/// An agent that reports like the real one: it takes a prompt, works, and is done.
const AGENT: &str = r#"#!/bin/sh
tell() { printf '{"hook_event_name":"%s","session_id":"talk-1","prompt":"p"}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
printf '\033[?2004h'
tell SessionStart
echo "agent in $(pwd) with $*"
while read -r line; do
    tell UserPromptSubmit
    echo "working on $line"
    tell Stop
done
"#;

/// An agent that has no hooks.
const SILENT: &str = "#!/bin/sh\nwhile read -r line; do echo \"heard $line\"; done\n";

impl World {
    fn with_agent() -> Self {
        let world = Self::new();
        world.tool("claude", AGENT);
        world
    }

    /// Workspace of the agent in a terminal, once it has one.
    fn until_placed(&self, terminal: &str) -> String {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let agents: serde_json::Value = serde_json::from_str(&self.kw("", &["--json", "agent", "list"])).unwrap();
            // It may not be listed at first.
            let agent = agents.as_array().unwrap().iter().find(|agent| agent["session"] == terminal);
            if let Some(workspace) = agent.and_then(|agent| agent["workspace"].as_str()) {
                return workspace.to_owned();
            }
            assert!(Instant::now() < until, "the agent never got a workspace");
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

#[test]
fn given_agent_started_in_a_subfolder_when_prompting_it_then_it_answers_and_belongs_to_the_worktree() {
    // Given
    let world = World::with_agent();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let folder = world.path("kw/worktrees/app/fix/packages/web");
    let folder = folder.to_str().unwrap();

    // When
    let terminal = world.id("", &["agent", "start", "claude", "--dir", folder]);
    world.until_listed("idle");
    let done = world.kw("", &["agent", "send", "claude", "the login", "--wait", "--timeout", "20"]);

    // Then
    assert!(done.contains("done") && done.contains(folder), "{done}");
    world.until_shown(&terminal, "the login");
    let agents: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "agent", "list"])).unwrap();
    let workspace = world.kw("kw/worktrees/app/fix", &["worktree", "current"]);
    let agent = find(&agents, |agent| agent["session"] == terminal.as_str());
    assert_eq!(Some(agent["workspace"].as_str().unwrap()), workspace.split_whitespace().next());
}

#[rstest]
#[case::by_name("", "fix", "kw/worktrees/app/fix")]
#[case::by_its_path("", "kw/worktrees/app/fix", "kw/worktrees/app/fix")]
#[case::by_a_folder_below("", "kw/worktrees/app/fix/packages/web", "kw/worktrees/app/fix/packages/web")]
#[case::by_a_dot("kw/worktrees/app/fix/packages", ".", "kw/worktrees/app/fix/packages")]
fn given_worktree_named_in_some_way_when_starting_an_agent_then_it_starts_in_the_folder_that_was_named(
    #[case] from: &str,
    #[case] named: &str,
    #[case] expected: &str,
) {
    // Given
    let world = World::with_agent();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let named = if_path(&world, named);

    // When
    let terminal = world.id(from, &["agent", "start", "claude", "--worktree", &named]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let real = world.path(expected).canonicalize().unwrap();
    let session = find(&state["sessions"], |s| s["id"] == terminal.as_str());
    assert_eq!(session["start_dir"].as_str(), real.to_str());
    assert_eq!(session["workspace"], find(&state["workspaces"], |w| w["is_main"] == false)["id"]);
}

/// A failure tells nothing about the folder, so it must not be remembered. The worktree around it is not the answer
/// either.
#[rstest]
#[case::next_to_the_repository("../wt", "wt")]
#[case::inside_the_repository("trees/wt", "app/trees/wt")]
fn given_agent_in_a_new_worktree_found_while_git_fails_when_git_works_again_then_it_belongs_there(
    #[case] tree: &str,
    #[case] place: &str,
) {
    // Given
    let world = World::with_agent();
    let (path, broken) = (std::env::var("PATH").unwrap(), world.path("git-is-broken"));
    let git = format!("#!/bin/sh\n[ -e '{}' ] && exit 1\nPATH='{path}' exec git \"$@\"\n", broken.display());
    write_program(&world.path("tools/git"), &git);
    let mut add = world.command(&world.path("app"), &["project", "add"]);
    let added = add.env("PATH", format!("{}:{path}", world.path("tools").display())).status().unwrap();
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    git.current_dir(world.path("app")).args(["worktree", "add", "-q", tree]).status().unwrap();
    std::fs::write(&broken, "").unwrap();
    let start = format!("cd {tree}/packages/web && exec '{}'", world.path("tools/claude").display());
    let terminal = world.id("app", &["terminal", "create", "--", "/bin/sh", "-c", &start]);
    world.until_listed("wt/packages/web");
    let agents: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "agent", "list"])).unwrap();
    let before = find(&agents, |agent| agent["session"] == terminal.as_str())["workspace"].clone();

    // When
    std::fs::remove_file(&broken).unwrap();
    let workspace = world.until_placed(&terminal);

    // Then
    assert!(added.success());
    assert!(before.is_null(), "{before}");
    assert_eq!(Some(workspace.as_str()), world.kw(place, &["worktree", "current"]).split_whitespace().next());
}

/// Nothing has told killerwhale about the worktree, so finding the agent also has to find the worktree.
#[test]
fn given_worktree_made_with_git_when_an_agent_is_started_in_its_subfolder_from_an_open_terminal_then_it_belongs_there()
{
    // Given
    let world = World::with_agent();
    world.kw("app", &["project", "add"]);
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    let added = git.current_dir(world.path("app")).args(["worktree", "add", "-q", "../wt"]).status().unwrap();
    let start = "cd ../wt/packages/web && exec ../../../tools/claude";

    // When
    let terminal = world.id("app", &["terminal", "create", "--", "/bin/sh", "-c", start]);
    world.until_listed("wt/packages/web");

    // Then
    assert!(added.success());
    let agents: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "agent", "list"])).unwrap();
    let workspace = world.kw("wt", &["worktree", "current"]);
    let agent = find(&agents, |agent| agent["session"] == terminal.as_str());
    assert_eq!(agent["workspace"].as_str(), workspace.split_whitespace().next());
}

#[test]
fn given_several_agents_started_at_the_same_time_when_listing_then_each_is_in_its_terminal() {
    // Given
    let world = World::with_agent();
    // One without hooks, because the first report would also tell which terminal it is in. That a look in the middle of a
    // start does not put it elsewhere depends on the moment, and is tested in `kw-app/tests/agents.rs`.
    world.tool("codex", SILENT);
    let start = || world.id("app/packages/web", &["agent", "start", "codex"]);

    // When
    let mut terminals: Vec<_> = std::thread::scope(|scope| {
        let started = [(); 6].map(|()| scope.spawn(start));
        started.map(|agent| agent.join().unwrap()).into()
    });
    world.kw("", &["agent", "list"]);

    // Then
    let agents: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "agent", "list"])).unwrap();
    // Whoever runs the tests may have agents of their own.
    let home = world.path("app");
    let ours = agents.as_array().unwrap().iter().filter(|a| Path::new(a["cwd"].as_str().unwrap()).starts_with(&home));
    let mut places: Vec<_> = ours.map(|a| a["session"].as_str().unwrap_or("nowhere").to_owned()).collect();
    places.sort();
    terminals.sort();
    assert_eq!(places, terminals);
}

#[test]
fn given_agent_without_hooks_in_a_subfolder_when_prompting_it_then_it_is_found_and_needs_an_explicit_wish() {
    // Given
    let world = World::with_agent();
    world.tool("codex", SILENT);
    world.kw("app", &["project", "add"]);
    let terminal = world.id("app/packages/web", &["agent", "start", "codex"]);
    let listed = world.kw("", &["agent", "list"]);

    // When
    let refused = world.refusal("", &["agent", "send", "codex", "the login"]);
    world.kw("", &["agent", "send", "codex", "the login", "--unsure"]);

    // Then
    assert!(listed.contains("codex") && listed.contains("app/packages/web"), "{listed}");
    assert!(refused.contains("has not told what it is doing"), "{refused}");
    world.until_shown(&terminal, "heard the login");
}

#[test]
fn given_suspended_agent_when_prompting_it_then_the_shell_in_front_does_not_get_the_prompt() {
    // Given
    let world = World::with_agent();
    let terminal = world.id("app", &["terminal", "create"]);
    world.kw("", &["terminal", "send", &terminal, "claude", "--enter"]);
    world.until_listed("idle");
    world.kw("", &["terminal", "send", &terminal, "\u{1a}"]);
    world.kw("", &["terminal", "send", &terminal, "echo in the $((40 + 2)) shell", "--enter"]);
    world.until_shown(&terminal, "in the 42 shell");

    // When
    let refused = world.refusal("", &["agent", "send", "claude", "touch hacked"]);

    // Then
    assert!(refused.contains("not in front"), "{refused}");
    assert!(!world.kw("", &["terminal", "read", &terminal]).contains("hacked"));
}

/// As the window does it: first the terminal, then the notes.
fn start_with_notes(world: &World, new: NewAgent) -> Result<Session, ClientError> {
    let (kind, text) = (new.kind, new.prompt.clone().unwrap_or_default());
    let Reply::Session(session) = world.client().request(&Request::StartAgentForNotes(new))? else {
        panic!("no terminal");
    };
    world.client().request(&Request::DeliverStartNotes { session: session.id.clone(), kind, text })?;
    Ok(session)
}

#[test]
fn given_notes_for_agent_that_is_not_installed_when_starting_it_then_it_is_refused_and_no_terminal_starts() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    std::fs::write(world.path(".profile"), "PATH=\"$HOME/none\"\n").unwrap();
    let new = NewAgent {
        kind: AgentKind::Claude,
        dir: Some(world.path("app")),
        workspace: None,
        prompt: Some("fix it".into()),
        model: None,
        resume: None,
        name: None,
        size: None,
    };

    // When
    let refused = start_with_notes(&world, new).unwrap_err().to_string();

    // Then
    assert!(refused.contains("not installed"), "{refused}");
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    assert!(state["sessions"].as_array().unwrap().is_empty());
}

#[test]
fn given_notes_for_opencode_when_starting_it_then_it_is_refused_before_a_terminal_starts() {
    // Given
    let world = World::new();
    world.tool("opencode", "#!/bin/sh\nexec sleep 600\n");
    world.kw("app", &["project", "add"]);
    let new = NewAgent {
        kind: AgentKind::Opencode,
        dir: Some(world.path("app")),
        workspace: None,
        prompt: Some("fix it".into()),
        model: None,
        resume: None,
        name: None,
        size: None,
    };

    // When
    let refused = start_with_notes(&world, new).unwrap_err().to_string();

    // Then
    assert!(refused.contains("cannot tell when it is ready"), "{refused}");
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    assert!(state["sessions"].as_array().unwrap().is_empty());
}

#[test]
fn given_notes_for_agent_that_does_not_appear_when_starting_it_then_the_terminal_ends_and_notes_are_kept() {
    // Given
    let world = World::new();
    // `/bin/sh` of Ubuntu edits no lines, so nobody can tell that it waits.
    world.starts_with_shell("/bin/bash");
    world.function("claude", ":");
    world.kw("app", &["project", "add"]);
    let new = NewAgent {
        kind: AgentKind::Claude,
        dir: Some(world.path("app")),
        workspace: None,
        prompt: Some("fix it".into()),
        model: None,
        resume: None,
        name: None,
        size: None,
    };

    // When
    let refused = start_with_notes(&world, new).unwrap_err().to_string();

    // Then
    assert!(refused.contains("did not appear"), "{refused}");
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    assert!(state["sessions"].as_array().unwrap().is_empty());
}

#[test]
fn given_busy_program_that_never_appears_when_starting_with_notes_then_the_terminal_and_notes_are_kept() {
    // Given
    let world = World::new();
    world.function("claude", "sleep 600");
    world.kw("app", &["project", "add"]);
    let new = NewAgent {
        kind: AgentKind::Claude,
        dir: Some(world.path("app")),
        workspace: None,
        prompt: Some("fix it".into()),
        model: None,
        resume: None,
        name: None,
        size: None,
    };

    // When
    let refused = start_with_notes(&world, new).unwrap_err().to_string();

    // Then
    assert!(refused.contains("kept"), "{refused}");
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let sessions = state["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0]["state"].to_string().contains("running"), "{sessions:?}");
}

#[test]
fn given_agent_moved_to_an_unlisted_worktree_when_sending_a_review_then_daemon_refuses_without_a_worktree_or_another_one()
 {
    // Given
    let world = World::new();
    let script = r#"#!/bin/sh
tell() { printf '{"hook_event_name":"%s","session_id":"talk-climb","prompt":"p"}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
printf '\033[?2004h'
tell SessionStart
echo ready
while read -r line; do
    case "$line" in
        *nested*) cd "$HOME/app/nested";;
        *away*) cd "$HOME/away";;
        *sibling*) cd "$HOME/app-old";;
    esac
    echo "heard $line"
done
"#;
    world.tool("claude", script);
    world.kw("app", &["project", "add"]);
    std::fs::create_dir_all(world.path("away")).unwrap();
    std::fs::create_dir_all(world.path("app-old")).unwrap();
    let terminal = world.id("app", &["agent", "start", "claude"]);
    world.until_listed("idle");
    world.until_shown(&terminal, "ready");
    let listed: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "agent", "list"])).unwrap();
    let agent = find(&listed, |agent| agent["session"] == terminal.as_str());
    let (id, workspace) =
        (AgentId::new(agent["id"].as_str().unwrap()), WorkspaceId::new(agent["workspace"].as_str().unwrap()));
    let nested = world.path("app/nested");
    world.git("app", &["worktree", "add", "-q", "-b", "nested", nested.to_str().unwrap()]);
    world.kw("", &["terminal", "send", &terminal, "nested", "--enter"]);
    world.until_shown(&terminal, "heard nested");

    // When
    let mut client = world.client();
    let before = client
        .request(&Request::ReviewAgent {
            agent: id.clone(),
            text: "secret-one".into(),
            unsure: false,
            workspace: Some(workspace.clone()),
        })
        .unwrap_err()
        .to_string();
    client.request(&Request::FindAgents).unwrap();
    let after = client
        .request(&Request::ReviewAgent {
            agent: id.clone(),
            text: "secret-two".into(),
            unsure: false,
            workspace: Some(workspace),
        })
        .unwrap_err()
        .to_string();
    let missing = client
        .request(&Request::ReviewAgent {
            agent: id.clone(),
            text: "secret-three".into(),
            unsure: false,
            workspace: None,
        })
        .unwrap_err()
        .to_string();
    let old = client
        .request(&Request::PromptAgent { agent: id, text: "secret-four".into(), unsure: false, is_review: true })
        .unwrap_err()
        .to_string();
    world.kw("", &["terminal", "send", &terminal, "away", "--enter"]);
    world.until_shown(&terminal, "heard away");
    let cli = world.refusal("", &["agent", "send", "claude", "secret-five", "--review"]);
    world.kw("", &["terminal", "send", &terminal, "sibling", "--enter"]);
    world.until_shown(&terminal, "heard sibling");
    let sibling = world.refusal("", &["agent", "send", "claude", "secret-six", "--review"]);

    // Then
    assert!(before.contains("worktree"), "{before}");
    assert!(after.contains("worktree"), "{after}");
    assert!(missing.contains("needs its worktree"), "{missing}");
    assert!(old.contains("older killerwhale"), "{old}");
    assert!(cli.contains("worktree"), "{cli}");
    assert!(sibling.contains("worktree"), "{sibling}");
    let screen = world.kw("", &["terminal", "read", &terminal]);
    assert!(!screen.contains("secret-one"), "{screen}");
    assert!(!screen.contains("secret-two"), "{screen}");
    assert!(!screen.contains("secret-three"), "{screen}");
    assert!(!screen.contains("secret-four"), "{screen}");
    assert!(!screen.contains("secret-five"), "{screen}");
    assert!(!screen.contains("secret-six"), "{screen}");
}

#[test]
fn given_agent_in_an_unregistered_nested_repository_when_sending_review_then_it_is_typed() {
    // Given
    let world = World::with_agent();
    world.kw("app", &["project", "add"]);
    let nested = world.path("app/vendor/lib");
    std::fs::create_dir_all(&nested).unwrap();
    let mut init = Command::new("git");
    isolated(&mut init, &world.path(""));
    assert!(init.current_dir(&nested).args(["init", "-q"]).status().unwrap().success());
    let terminal = world.id("app/vendor/lib", &["agent", "start", "claude"]);
    world.until_listed("idle");

    // When
    world.kw("", &["agent", "send", "claude", "nested note", "--review"]);

    // Then
    world.until_shown(&terminal, "nested note");
}

#[test]
fn given_agent_in_a_plain_folder_inside_a_git_repository_when_sending_review_then_it_is_typed() {
    // Given
    let world = World::with_agent();
    world.kw("app", &["project", "add"]);
    std::fs::create_dir_all(world.path("app/notes/sub")).unwrap();
    world.kw("app", &["project", "add", "--folder", "notes"]);
    let terminal = world.id("app/notes/sub", &["agent", "start", "claude"]);
    world.until_listed("idle");

    // When
    world.kw("", &["agent", "send", "claude", "plain note", "--review"]);

    // Then
    world.until_shown(&terminal, "plain note");
}

#[test]
fn given_agent_in_a_linked_worktree_subfolder_when_sending_review_then_it_is_typed() {
    // Given
    let world = World::with_agent();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let terminal = world.id("kw/worktrees/app/fix/packages/web", &["agent", "start", "claude"]);
    world.until_listed("idle");

    // When
    world.kw("", &["agent", "send", "claude", "linked note", "--review"]);

    // Then
    world.until_shown(&terminal, "linked note");
}

#[test]
fn given_split_start_requests_when_agent_reports_late_then_notes_arrive_after_report() {
    // Given
    let world = World::new();
    world.tool(
        "claude",
        r#"#!/bin/sh
tell() { printf '{"hook_event_name":"%s","session_id":"talk-split","prompt":"p"}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
printf '\033[?2004h'
sleep 0.4
echo reports
tell SessionStart
while read -r line; do echo "heard $line"; done
"#,
    );
    world.kw("app", &["project", "add"]);
    let new = NewAgent {
        kind: AgentKind::Claude,
        dir: Some(world.path("app")),
        workspace: None,
        prompt: Some("fix it".into()),
        model: None,
        resume: None,
        name: None,
        size: None,
    };

    // When
    let session = start_with_notes(&world, new).unwrap();
    world.until_shown(session.id.as_str(), "heard");

    // Then
    let shown = world.kw("", &["terminal", "read", session.id.as_str()]);
    let (reports, note) = (shown.find("reports").unwrap(), shown.find("fix it").unwrap());
    assert!(reports < note, "{shown}");
}

fn notes_for(world: &World, kind: AgentKind) -> NewAgent {
    NewAgent {
        kind,
        dir: Some(world.path("app/packages/web")),
        workspace: None,
        prompt: Some("fix it".into()),
        model: None,
        resume: None,
        name: None,
        size: None,
    }
}

/// Codex tells nothing by its hooks before the first turn, and writes its title only after the questions of its start.
#[test]
fn given_codex_that_only_has_a_title_when_starting_with_notes_then_they_wait_until_it_rests() {
    // Given
    let world = World::new();
    let script = r#"#!/bin/sh
printf '\033[?2004h\033]0;Starting | app\007'
sleep 2
echo begins
printf '\033]0;Ready | app\007'
while read -r line; do echo "heard $line"; done
"#;
    world.tool("codex", script);
    world.kw("app", &["project", "add"]);

    // When
    let session = start_with_notes(&world, notes_for(&world, AgentKind::Codex)).unwrap();
    world.until_shown(session.id.as_str(), "heard");

    // Then
    let shown = world.kw("", &["terminal", "read", session.id.as_str()]);
    let (begins, note) = (shown.find("begins").unwrap(), shown.find("fix it").unwrap());
    assert!(begins < note, "{shown}");
}

#[test]
fn given_agent_that_ends_at_once_when_starting_with_notes_then_its_terminal_stays_with_the_reason() {
    // Given
    let world = World::new();
    world.starts_with_shell("/bin/bash");
    let seen = world.path("seen");
    let script = "#!/bin/sh\necho 'settings rejected'\nwhile [ ! -f \"SEEN\" ]; do sleep 0.05; done\nexit 1\n";
    world.tool("claude", &script.replace("SEEN", seen.to_str().unwrap()));
    world.kw("app", &["project", "add"]);

    // When
    let refused = std::thread::scope(|scope| {
        let start = scope.spawn(|| start_with_notes(&world, notes_for(&world, AgentKind::Claude)).unwrap_err());
        world.until_listed("claude");
        std::fs::write(&seen, b"").unwrap();
        start.join().unwrap().to_string()
    });

    // Then
    assert!(refused.contains("has ended again"), "{refused}");
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let terminal = state["sessions"][0]["id"].as_str().unwrap();
    assert!(world.kw("", &["terminal", "read", terminal]).contains("settings rejected"));
}

/// Nobody has typed there, but the user has opened it, and not for the notes.
#[test]
fn given_terminal_of_the_user_when_notes_are_to_go_to_an_agent_there_then_it_is_not_ended() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    let new = NewSession { dir: Some(world.path("app")), workspace: None, command: Vec::new(), name: None, size: None };
    let Reply::Session(session) = world.client().request(&Request::CreateSession(new)).unwrap() else {
        panic!("no terminal");
    };
    let notes =
        Request::DeliverStartNotes { session: session.id.clone(), kind: AgentKind::Claude, text: "fix it".into() };

    // When
    let refused = world.client().request(&notes).unwrap_err().to_string();
    let Reply::State(state) = world.client().request(&Request::State).unwrap() else { panic!("no state") };

    // Then
    assert!(refused.contains("did not appear in that terminal"), "{refused}");
    assert!(state.sessions.iter().any(|own| own.id == session.id && own.is_running()));
}

#[test]
fn given_split_start_requests_when_notes_are_taken_back_before_report_then_delivery_stops() {
    // Given
    let world = World::new();
    world.tool(
        "claude",
        r#"#!/bin/sh
printf '\033[?2004h'
while read -r line; do echo "heard $line"; done
"#,
    );
    world.kw("app", &["project", "add"]);
    let new = NewAgent {
        kind: AgentKind::Claude,
        dir: Some(world.path("app")),
        workspace: None,
        prompt: Some("fix it".into()),
        model: None,
        resume: None,
        name: None,
        size: None,
    };
    let Reply::Session(session) = world.client().request(&Request::StartAgentForNotes(new)).unwrap() else {
        panic!("no terminal");
    };
    let id = session.id.clone();
    let mut waiting = world.client();
    let delivering = std::thread::spawn(move || {
        waiting.request(&Request::DeliverStartNotes { session: id, kind: AgentKind::Claude, text: "fix it".into() })
    });

    // When
    world.client().request(&Request::CancelStartNotes { session: session.id.clone() }).unwrap();
    let refused = delivering.join().unwrap().unwrap_err().to_string();

    // Then
    assert!(refused.contains("taken back"), "{refused}");
    assert!(!world.kw("", &["terminal", "read", session.id.as_str()]).contains("fix it"));
}

/// Ends what runs in a terminal, and starts it again as soon as that has ended.
fn start_again(world: &World, session: &SessionId) {
    world.client().request(&Request::StopSession { session: session.clone() }).unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    while world.client().request(&Request::RestartSession { session: session.clone(), size: None }).is_err() {
        assert!(Instant::now() < until, "it does not end");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The agent has not reported anything yet, as at a question when it runs for the first time.
#[test]
fn given_notes_that_wait_when_the_user_starts_the_terminal_again_then_it_is_neither_ended_nor_told() {
    // Given
    let world = World::new();
    world.tool(
        "claude",
        "#!/bin/sh\nprintf '\\033[?2004h'\necho started\nwhile read -r line; do echo \"heard $line\"; done\n",
    );
    world.kw("app", &["project", "add"]);
    let notes = notes_for(&world, AgentKind::Claude);
    let Reply::Session(session) = world.client().request(&Request::StartAgentForNotes(notes)).unwrap() else {
        panic!("no terminal");
    };
    let mut waiting = world.client();
    let request =
        Request::DeliverStartNotes { session: session.id.clone(), kind: AgentKind::Claude, text: "fix it".into() };
    let delivering = std::thread::spawn(move || waiting.request(&request));
    world.until_shown(session.id.as_str(), "started");

    // When
    start_again(&world, &session.id);
    let refused = delivering.join().unwrap().unwrap_err().to_string();

    // Then
    let Reply::State(state) = world.client().request(&Request::State).unwrap() else { panic!("no state") };
    assert!(refused.contains("the notes were kept"), "{refused}");
    assert!(state.sessions.iter().any(|own| own.id == session.id && own.is_running()));
    assert!(!world.kw("", &["terminal", "read", session.id.as_str()]).contains("fix it"));
}

#[test]
fn given_delivery_client_gone_before_agent_reports_when_notes_wait_then_they_are_taken_back_and_can_send_later() {
    // Given
    let world = World::new();
    let sentinel = world.path("report");
    let script = format!(
        r#"#!/bin/sh
tell() {{ printf '{{"hook_event_name":"%s","session_id":"talk-gone","prompt":"p"}}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }}
printf '\033[?2004h'
echo started
while [ ! -f "{}" ]; do sleep 0.05; done
tell SessionStart
echo checked
while read -r line; do echo "heard $line"; done
"#,
        sentinel.display()
    );
    world.tool("claude", &script);
    world.kw("app", &["project", "add"]);
    let new = NewAgent {
        kind: AgentKind::Claude,
        dir: Some(world.path("app")),
        workspace: None,
        prompt: Some("fix it".into()),
        model: None,
        resume: None,
        name: None,
        size: None,
    };
    let Reply::Session(session) = world.client().request(&Request::StartAgentForNotes(new)).unwrap() else {
        panic!("no terminal");
    };
    let request =
        Request::DeliverStartNotes { session: session.id.clone(), kind: AgentKind::Claude, text: "fix it".into() };
    world.until_shown(session.id.as_str(), "started");
    let mut socket = UnixStream::connect(Endpoint::new(world.path("kw")).socket()).unwrap();
    receive(&mut socket);
    send(&mut socket, br#"{"protocol":3,"caller":{"session":null,"cwd":null}}"#);
    send(&mut socket, serde_json::to_string(&request).unwrap().as_bytes());

    // When
    drop(socket);
    std::fs::write(&sentinel, b"report").unwrap();
    world.until_shown(session.id.as_str(), "checked");
    let before = world.kw("", &["terminal", "read", session.id.as_str()]);
    world.client().request(&request).unwrap();
    world.until_shown(session.id.as_str(), "heard");
    let after = world.kw("", &["terminal", "read", session.id.as_str()]);

    // Then
    assert!(!before.contains("fix it"), "{before}");
    assert!(after.contains("heard") && after.contains("fix it"), "{after}");
    assert_eq!(after.matches("heard").count(), 1, "{after}");
}

/// The daemon also knows the agents that run elsewhere on this computer.
fn agent_in(state: &State, terminal: &str) -> AgentId {
    let is_there = |agent: &&Agent| agent.session.as_ref().is_some_and(|session| session.as_str() == terminal);
    state.agents.iter().find(is_there).unwrap().id.clone()
}

/// Asks the daemon and does not wait for the answer.
fn asked(world: &World, request: &Request) -> UnixStream {
    let mut socket = UnixStream::connect(Endpoint::new(world.path("kw")).socket()).unwrap();
    receive(&mut socket);
    send(&mut socket, br#"{"protocol":3,"caller":{"session":null,"cwd":null}}"#);
    send(&mut socket, serde_json::to_string(request).unwrap().as_bytes());
    socket
}

/// Asks until the request waits behind what the agent has not read. It is refused at once as long as another one does.
fn waiting_alone(world: &World, request: &Request) -> UnixStream {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let mut socket = asked(world, request);
        socket.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        if socket.read(&mut [0; 1]).is_err() {
            return socket;
        }
        assert!(Instant::now() < until, "the one before is still in the way");
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// The note waits behind what was typed before and the agent has not read yet.
#[test]
fn given_review_note_that_waits_when_its_sender_leaves_then_it_is_never_typed() {
    // Given
    let world = World::new();
    let go = world.path("go");
    let script = format!(
        r#"#!/bin/sh
stty raw -echo
printf '\033[?2004h'
printf '{{"hook_event_name":"SessionStart","session_id":"talk-1"}}' | "$KILLERWHALE_CLI" hook claude >/dev/null
while [ ! -f "{}" ]; do sleep 0.05; done
perl -e '$| = 1; while (sysread(STDIN, $b, 4096)) {{ $b =~ tr/x//d; $b =~ s/\r/\r\n/g; print $b }}'
"#,
        go.display()
    );
    world.tool("claude", &script);
    world.kw("app", &["project", "add"]);
    let terminal = world.id("app", &["agent", "start", "claude"]);
    world.until_listed("idle");
    world.until_listed(&terminal);
    let Reply::State(state) = world.client().request(&Request::State).unwrap() else { panic!("no state") };
    let (agent, workspace) = (agent_in(&state, &terminal), Some(state.workspaces[0].id.clone()));
    let note = |text: &str| Request::ReviewAgent {
        agent: agent.clone(),
        text: text.into(),
        unsure: false,
        workspace: workspace.clone(),
    };
    world.kw("", &["terminal", "send", &terminal, &("x".repeat(20_000) + "typed before"), "--enter"]);
    let socket = asked(&world, &note("left behind"));
    // The daemon has it by the time it has answered several others.
    world.kw("", &["status"]);
    world.kw("", &["status"]);

    // When
    drop(socket);
    let _next = waiting_alone(&world, &note("came after"));
    std::fs::write(&go, b"").unwrap();
    world.until_shown(&terminal, "typed before");
    world.until_shown(&terminal, "came after");

    // Then
    let shown = world.kw("", &["terminal", "read", &terminal]);
    assert!(!shown.contains("left behind"), "{shown}");
}

/// Nobody has looked at the worktrees since then.
#[cfg(target_os = "macos")]
#[test]
fn given_worktree_renamed_in_letter_case_only_when_sending_a_review_then_it_is_typed() {
    // Given
    let world = World::with_agent();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.kw("", &["project", "refresh", &project]);
    let terminal = world.id("app/trees/fix/packages/web", &["agent", "start", "claude"]);
    world.until_listed("idle");
    world.until_listed(&terminal);
    let Reply::State(state) = world.client().request(&Request::State).unwrap() else { panic!("no state") };
    let fix = state.workspaces.iter().find(|own| own.path.as_path().ends_with("trees/fix")).unwrap();
    let note = Request::ReviewAgent {
        agent: agent_in(&state, &terminal),
        text: "fix it".into(),
        unsure: false,
        workspace: Some(fix.id.clone()),
    };

    // When
    std::fs::rename(world.path("app/trees/fix"), world.path("app/trees/Fix")).unwrap();
    world.client().request(&note).unwrap();

    // Then
    world.until_shown(&terminal, "fix it");
}

#[test]
fn given_notes_outside_a_workspace_or_empty_when_starting_with_notes_then_refused_without_a_terminal() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    let outside = world.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let new = NewAgent {
        kind: AgentKind::Claude,
        dir: Some(outside),
        workspace: None,
        prompt: Some("fix it".into()),
        model: None,
        resume: None,
        name: None,
        size: None,
    };
    let empty = NewAgent { dir: Some(world.path("app")), prompt: Some("   ".into()), ..new.clone() };

    // When
    let no_workspace = start_with_notes(&world, new).unwrap_err().to_string();
    let no_text = start_with_notes(&world, empty).unwrap_err().to_string();

    // Then
    assert!(no_workspace.contains("not in a workspace"), "{no_workspace}");
    assert!(no_text.contains("no notes"), "{no_text}");
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    assert!(state["sessions"].as_array().unwrap().is_empty());
}

#[test]
fn given_notes_for_agent_that_is_only_found_in_the_start_folder_when_starting_it_then_they_arrive_after_verification() {
    // Given
    let world = World::new();
    world.kw("app/packages/web", &["project", "add"]);
    let only = world.path("only-here");
    std::fs::create_dir_all(&only).unwrap();
    let script = r#"#!/bin/sh
tell() { printf '{"hook_event_name":"%s","session_id":"talk-notes","prompt":"p"}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
printf '%s' "$*" > "$HOME/args"
tell SessionStart
sleep 0.2
printf '\033[?2004h'
echo "agent in $(pwd)"
text=""
started=0
while IFS= read -r line; do
    case "$line" in
        *'200~'*) started=1; text="$line";;
        *'201~'*)
            if [ "$started" = 1 ]; then
                text="$text
$line"
                echo "whole note: $text"
                tell UserPromptSubmit
                tell Stop
                started=0
                text=""
            fi;;
        *) if [ "$started" = 1 ]; then text="$text
$line"; fi;;
    esac
done
"#;
    support::write_program(&only.join("claude"), script);
    std::fs::write(world.path(".profile"), "case \"$PWD\" in */packages/web) PATH=\"$HOME/only-here:$PATH\";; esac\n")
        .unwrap();
    let new = NewAgent {
        kind: AgentKind::Claude,
        dir: Some(world.path("app/packages/web")),
        workspace: None,
        prompt: Some(
            r#"File: docs/notes.md
Line: 3
User comment: "fix it""#
                .into(),
        ),
        model: None,
        resume: None,
        name: None,
        size: None,
    };

    // When
    let session = start_with_notes(&world, new).unwrap();

    // Then
    world.until_shown(session.id.as_str(), "whole note:");
    let args = std::fs::read_to_string(world.path("args")).unwrap();
    assert!(!args.contains("fix it"), "{args}");
    let screen = world.kw("", &["terminal", "read", session.id.as_str()]);
    assert!(
        screen.contains("agent in") && screen.contains(world.path("app/packages/web").to_str().unwrap()),
        "{screen}"
    );
    assert!(screen.contains("whole note:") && screen.contains("Line: 3") && screen.contains("fix it"), "{screen}");
}

#[test]
fn given_startup_file_that_replaces_the_shell_when_starting_an_agent_then_the_user_is_warned() {
    // Given
    let world = World::with_agent();
    std::fs::write(world.path(".profile"), "exec sleep 600\n").unwrap();

    // When
    let started = world.run("app", &["agent", "start", "claude", "fix it"]);

    // Then
    let warning = String::from_utf8(started.stderr).unwrap();
    assert!(started.status.success() && warning.contains("no agent has started"), "{warning}");
}

#[test]
fn given_daemon_that_hangs_when_a_hook_runs_then_the_agent_goes_on_soon() {
    // Given
    let world = World::new();
    world.kw("", &["daemon", "start"]);
    let pid = world.daemon_pid().to_string();
    let signal = |name: &str| Command::new("kill").args([name, &pid]).status().unwrap();
    signal("-STOP");
    let started = Instant::now();

    // When
    let code = world.run("app", &["hook", "codex"]).status.code();
    let took = started.elapsed();
    signal("-CONT");

    // Then
    assert_eq!(code, Some(0));
    // One second, and what a busy machine adds.
    assert!(took < Duration::from_secs(5), "{took:?}");
}

/// Another worktree is where the agent was started, and removing that one must not end the agent.
#[test]
fn given_agent_in_a_moved_worktree_when_another_takes_the_old_place_then_the_agent_stays_with_its_own() {
    // Given
    let world = World::with_agent();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.kw("", &["project", "refresh", &project]);
    let terminal = world.id("app/trees/fix/packages/web", &["agent", "start", "claude"]);
    world.until_listed("trees/fix/packages/web");
    world.git("app", &["worktree", "move", "trees/fix", "trees/moved"]);
    world.git("app", &["worktree", "add", "-q", "-b", "new", "trees/fix"]);
    world.kw("", &["project", "refresh", &project]);
    let placed = world.until_placed(&terminal);
    let other = world.id("app/trees/fix", &["worktree", "current"]);

    // When
    world.kw("", &["worktree", "rm", &other, "--lose", "running"]);

    // Then
    assert_eq!(Some(&*placed), world.kw("app/trees/moved", &["worktree", "current"]).split_whitespace().next());
    world.until_listed("trees/moved/packages/web");
}

#[test]
fn given_agent_in_a_worktree_when_removing_it_with_what_runs_there_then_one_command_is_enough() {
    // Given
    let world = World::with_agent();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let web = world.path("kw/worktrees/app/fix/packages/web");
    let terminal = world.id(web.to_str().unwrap(), &["agent", "start", "claude"]);
    world.until_placed(&terminal);

    // When
    world.kw("", &["worktree", "rm", "fix", "--lose", "running"]);

    // Then
    assert!(!web.exists());
}

/// Codex has no hooks unless the user installs them.
#[test]
fn given_agent_that_never_told_its_conversation_when_restarting_its_terminal_then_it_starts_again() {
    // Given
    let world = World::with_agent();
    let silent = |text: &str| format!("#!/bin/sh\necho \"{text}\"\nread -r line\n");
    std::fs::rename(world.path("tools/claude"), world.path("tools/codex")).unwrap();
    std::fs::write(world.path("tools/codex"), silent("first run")).unwrap();
    let terminal = world.id("app/packages/web", &["agent", "start", "codex"]);
    world.until_shown(&terminal, "first run");
    world.until_listed("codex");
    let kill = Command::new("kill").args(["-9", &world.daemon_pid().to_string()]).status().unwrap();
    std::fs::write(world.path("tools/codex"), silent("second run in $(pwd)")).unwrap();

    // When
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    assert!(kill.success());
    world.until_shown(&terminal, "second run in");
}

#[test]
fn given_agent_cut_off_by_a_crash_when_restarting_its_terminal_then_the_conversation_goes_on() {
    // Given
    let world = World::with_agent();
    let terminal = world.id("app/packages/web", &["agent", "start", "claude"]);
    world.until_listed("idle");
    let kill = Command::new("kill").args(["-9", &world.daemon_pid().to_string()]).status().unwrap();

    // When
    let listed = world.kw("", &["agent", "list"]);
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    assert!(kill.success() && listed.contains("cut off"), "{listed}");
    world.until_shown(&terminal, "--resume talk-1");
    world.until_listed("idle");
}

/// The user has typed `claude` in a shell and has installed no hooks. It writes down its conversation all the same.
#[test]
fn given_claude_without_hooks_that_was_cut_off_when_restarting_its_terminal_then_the_conversation_goes_on() {
    // Given
    let world = World::new();
    world.tool(
        "claude",
        "#!/bin/sh\necho \"started with $*\"\nmkdir -p ~/.claude/sessions ~/.claude/projects/app\n\
         echo '{}' > ~/.claude/projects/app/talk-7.jsonl\n\
         echo \"{\\\"pid\\\":$$,\\\"sessionId\\\":\\\"talk-7\\\"}\" > ~/.claude/sessions/$$.json\nread -r line\n",
    );
    let terminal = world.id("app/packages/web", &["terminal", "create"]);
    world.kw("", &["terminal", "send", &terminal, "claude --verbose", "--enter"]);
    world.until_shown(&terminal, "started with --verbose");
    world.until("the conversation is known", || world.kw("", &["--json", "agent", "list"]).contains("talk-7"));
    let kill = Command::new("kill").args(["-9", &world.daemon_pid().to_string()]).status().unwrap();

    // When
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    assert!(kill.success());
    world.until_shown(&terminal, "--resume talk-7");
}

/// It ends by itself after a minute, should the test not get to its end.
#[test]
fn given_agent_that_goes_on_after_a_crash_when_restarting_its_terminal_then_no_second_one_starts_until_it_ends() {
    // Given
    let world = World::with_agent();
    let stubborn = "#!/bin/sh\ntrap '' HUP\necho \"a run\"\nfor i in $(seq 60); do sleep 1; done\n";
    std::fs::rename(world.path("tools/claude"), world.path("tools/codex")).unwrap();
    std::fs::write(world.path("tools/codex"), stubborn).unwrap();
    let terminal = world.id("app", &["agent", "start", "codex"]);
    world.until_listed("codex");
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let pid = find(&state["agents"], |agent| agent["session"] == terminal.as_str())["pid"].to_string();
    let kill = Command::new("kill").args(["-9", &world.daemon_pid().to_string()]).status().unwrap();

    // When
    let refusal = world.refusal("", &["terminal", "restart", &terminal]);
    let end = Command::new("kill").args(["-9", &pid]).status().unwrap();
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    assert!(kill.success() && end.success(), "it had ended by itself");
    assert!(refusal.contains(&format!("still runs without it (pid {pid})")), "{refusal}");
    world.until_listed("codex");
}

#[test]
fn given_agent_that_goes_on_after_a_crash_when_continuing_its_conversation_elsewhere_then_no_second_one_starts() {
    // Given
    let world = World::new();
    world.tool(
        "claude",
        "#!/bin/sh\ntrap '' HUP\nmkdir -p ~/.claude/sessions ~/.claude/projects/app\n\
         echo '{}' > ~/.claude/projects/app/talk-7.jsonl\n\
         echo \"{\\\"pid\\\":$$,\\\"sessionId\\\":\\\"talk-7\\\"}\" > ~/.claude/sessions/$$.json\n\
         for i in $(seq 60); do sleep 1; done\n",
    );
    let terminal = world.id("app", &["agent", "start", "claude"]);
    world.until("the conversation is known", || world.kw("", &["--json", "agent", "list"]).contains("talk-7"));
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let pid = find(&state["agents"], |agent| agent["session"] == terminal.as_str())["pid"].to_string();
    let kill = Command::new("kill").args(["-9", &world.daemon_pid().to_string()]).status().unwrap();
    world.kw("", &["terminal", "close", &terminal]);

    // When
    let refusal = world.refusal("app", &["agent", "start", "claude", "--resume", "talk-7"]);
    let end = Command::new("kill").args(["-9", &pid]).status().unwrap();

    // Then
    assert!(kill.success() && end.success(), "it had ended by itself");
    assert!(refusal.contains(&format!("still runs without it (pid {pid})")), "{refusal}");
}

#[test]
fn given_folder_outside_a_worktree_when_starting_a_terminal_there_for_the_worktree_then_nothing_starts() {
    // Given
    let world = World::new();
    std::fs::create_dir(world.path("elsewhere")).unwrap();
    world.kw("app", &["project", "add"]);
    let state: serde_json::Value = serde_json::from_str(&world.kw("app", &["--json", "status"])).unwrap();
    let app = WorkspaceId::new(state["workspaces"][0]["id"].as_str().unwrap());
    let start = |dir: PathBuf| {
        let (dir, workspace) = (Some(dir), Some(app.clone()));
        let new = NewSession { dir, workspace, command: vec!["cat".into()], name: None, size: None };
        world.client().request(&Request::CreateSession(new)).map(drop).map_err(|e| e.to_string())
    };

    // When
    let outside = start(world.path("elsewhere"));
    let inside = start(world.path("app/packages/web"));

    // Then
    assert!(outside.as_ref().is_err_and(|why| why.contains("elsewhere is not in the workspace")), "{outside:?}");
    assert_eq!(inside, Ok(()));
    assert_eq!(world.kw("", &["terminal", "list"]).lines().count(), 1);
}

/// A computer that shuts down sends the signal.
#[rstest]
#[case::told_to("$KW daemon stop --force")]
#[case::shutting_down("kill -TERM $PID")]
fn given_agent_and_shell_when_the_daemon_ends_in_an_orderly_way_then_both_were_cut_off_and_the_agent_goes_on(
    #[case] end: &str,
) {
    // Given
    let world = World::with_agent();
    let terminal = world.id("app/packages/web", &["agent", "start", "claude"]);
    let shell = world.id("app/packages/web", &["terminal", "create"]);
    world.until_listed("idle");
    let pid = world.daemon_pid();

    // When
    let mut ends = Command::new("sh");
    isolated(&mut ends, &world.path(""));
    ends.args(["-c", end]).env("KW", env!("CARGO_BIN_EXE_kw")).env("PID", pid.to_string());
    let has_ended = ends.env("KILLERWHALE_HOME", world.path("kw")).status().unwrap().success();
    world.until("the daemon has ended", || Endpoint::new(world.path("kw")).lock().unwrap().is_some());
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    let state_of = |id: &str| find(&state["sessions"], |session| session["id"] == id)["state"].clone();
    assert!(has_ended);
    assert_eq!([state_of(&terminal), state_of(&shell)], ["interrupted", "interrupted"]);
    world.until_shown(&terminal, "--resume talk-1");
}

/// The terminal itself was started elsewhere, so its own folder is still there.
#[test]
fn given_link_to_another_worktree_in_the_place_of_the_agents_folder_when_restarting_then_the_agent_is_not_resumed_there()
 {
    // Given
    let world = World::with_agent();
    world.kw("app", &["project", "add"]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.git("app", &["worktree", "add", "-q", "-b", "release", "trees/release"]);
    world.kw("app", &["project", "refresh", "app"]);
    let (web, agent) = (world.path("app/trees/fix/packages/web"), world.path("tools/claude"));
    let start = format!("cd '{}' && exec '{}'", web.display(), agent.display());
    let terminal = world.id("", &["terminal", "create", "--", "/bin/sh", "-c", &start]);
    world.until_placed(&terminal);
    let kill = Command::new("kill").args(["-9", &world.daemon_pid().to_string()]).status().unwrap();
    std::fs::remove_dir_all(&web).unwrap();
    std::os::unix::fs::symlink(world.path("app/trees/release/packages/web"), &web).unwrap();

    // When
    let refusal = world.refusal("", &["terminal", "restart", &terminal]);

    // Then
    assert!(kill.success());
    assert!(refusal.contains("a link to another worktree has its place"), "{refusal}");
}

/// Some agents run their hooks in a shell of their own, which is then the parent.
#[test]
fn given_hook_that_is_not_run_by_the_agent_itself_when_it_names_the_agent_then_the_event_counts_for_that_one() {
    // Given
    let world = World::new();
    // The daemon asks it for its limits, too, and that one is no agent.
    world.tool(
        "claude",
        "#!/bin/sh\ncase \"$*\" in *--settings*) ;; *) exit 1 ;; esac\necho $$ > \"$HOME/agent.new\"\nmv \"$HOME/agent.new\" \"$HOME/agent\"\nread -r line\n",
    );
    world.kw("app", &["agent", "start", "claude"]);
    world.until("the agent runs", || world.path("agent").exists());
    world.until_listed("app");
    let pid = std::fs::read_to_string(world.path("agent")).unwrap();
    let mut hook = world.command(&world.path("app"), &["hook", "claude", "UserPromptSubmit", pid.trim()]);

    // When
    let mut running = hook.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    running.stdin.take().unwrap().write_all(br#"{"session_id":"talk-1","prompt":"mend the login"}"#).unwrap();
    let code = running.wait().unwrap().code();

    // Then
    assert_eq!(code, Some(0));
    world.until_listed("working");
}

#[test]
fn given_no_daemon_or_nonsense_when_a_hook_runs_then_it_succeeds_and_starts_nothing() {
    // Given
    let world = World::new();
    let calls: [&[&str]; 4] = [&["hook", "claude"], &["hook", "unknown", "--bad"], &["hook"], &["statusline"]];

    // When
    let codes = calls.map(|args| world.run("app", args).status.code());

    // Then
    assert_eq!(codes, [Some(0); 4]);
    assert_eq!(world.kw("", &["daemon", "status"]), "not running");
}

#[test]
fn given_daemon_started_by_an_agent_when_git_runs_a_hook_then_the_hook_does_not_see_the_agents_settings() {
    // Given
    let world = World::new();
    let hook = world.path("app/.git/hooks/post-checkout");
    let seen = world.path("seen");
    write_program(&hook, &format!("#!/bin/sh\nenv > {}\n", seen.display()));
    let mut add = world.command(&world.path("app"), &["project", "add"]);
    let odd: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(b"caf\xe9".to_vec());
    let added = add.env("CODEX_HOME", "/orca/codex").env("ORCA_PANE", "1").env("ODD", odd).status().unwrap();

    // When
    world.kw("app", &["worktree", "create", "fix"]);

    // Then
    let env = std::fs::read_to_string(&seen).unwrap();
    assert!(added.success() && env.contains("HOME="), "{env}");
    assert!(!env.contains("CODEX_HOME") && !env.contains("ORCA_PANE"), "{env}");
}

#[test]
fn given_shell_that_moved_into_a_worktree_silently_when_removing_it_then_it_is_refused_until_confirmed() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let folder = world.path("kw/worktrees/app/fix/packages");
    let script = format!("cd '{}' && echo moved; read x", folder.display());
    let terminal = world.id("app", &["terminal", "create", "--", "sh", "-c", &script]);
    world.until_shown(&terminal, "moved");
    let inside = world.id("kw/worktrees/app/fix", &["terminal", "create", "--", "sleep", "600"]);

    // When
    let refused = world.refusal("", &["worktree", "rm", "fix"]);
    world.kw("", &["worktree", "rm", "fix", "--lose", "running"]);

    // Then
    assert!(refused.contains("--lose running"), "{refused}");
    assert!(!folder.exists());
    let listed = world.kw("", &["terminal", "list"]);
    assert!(!listed.contains("running") && listed.contains(&terminal) && listed.contains(&inside), "{listed}");
}

#[test]
fn given_program_outside_killerwhale_in_a_worktree_when_removing_it_confirmed_then_nothing_is_removed() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let folder = world.path("kw/worktrees/app/fix/packages");
    let mut program = Command::new("sleep").arg("600").current_dir(&folder).spawn().unwrap();

    // When
    let first = world.refusal("", &["worktree", "rm", "fix"]);
    let refused = world.refusal("", &["worktree", "rm", "fix", "--lose", "running"]);
    program.kill().unwrap();
    program.wait().unwrap();
    world.kw("", &["worktree", "rm", "fix"]);

    // Then
    assert!(first.contains(&format!("(pid {})", program.id())) && !first.contains("--lose"), "{first}");
    assert!(refused.contains(&format!("(pid {})", program.id())), "{refused}");
    assert!(!folder.exists());
}

#[test]
fn given_folder_reached_through_a_link_when_the_link_changes_then_the_terminal_stays_in_its_workspace() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let link = world.path("current");
    std::os::unix::fs::symlink(world.path("app"), &link).unwrap();
    let terminal = world.id("current/packages/web", &["terminal", "create", "--", "sleep", "600"]);
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(world.path("kw/worktrees/app/fix"), &link).unwrap();

    // When
    world.kw("app", &["worktree", "create", "other"]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let main = find(&state["workspaces"], |w| w["is_main"] == true);
    assert_eq!(find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"], main["id"]);
}

#[test]
fn given_folder_of_a_deleted_worktree_in_another_project_when_starting_there_then_that_project_owns_it() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    let around = world.path("app/clone");
    git.args(["clone", "-q"]).arg(world.path("app")).arg(world.path("library")).status().unwrap();
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    git.current_dir(world.path("library")).args(["worktree", "add", "-q", "-b", "fix"]).arg(&around).status().unwrap();
    world.kw("library", &["project", "add"]);
    std::fs::remove_dir_all(&around).unwrap();
    std::fs::create_dir_all(around.join("packages/app")).unwrap();

    // When
    let current = world.kw("app/clone/packages/app", &["worktree", "current"]);

    // Then
    assert!(current.contains(world.path("app").to_str().unwrap()) && !current.contains("clone"), "{current}");
}

/// git goes on listing the old one: it only looks whether there is a `.git`, and for a locked one not even that.
#[rstest]
#[case::locked(&["--lock"], &["library", "app"])]
#[case::found_last(&[], &["library", "app"])]
#[case::found_first(&[], &["app", "library"])]
fn given_worktree_replaced_by_one_of_another_project_when_starting_below_it_then_the_new_one_owns_it(
    #[case] options: &[&str],
    #[case] order: &[&str],
) {
    // Given
    let world = World::new();
    let git = |dir: &str, args: &[&str]| {
        let mut git = Command::new("git");
        isolated(&mut git, &world.path(""));
        assert!(git.current_dir(world.path(dir)).args(args).status().unwrap().success());
    };
    git("", &["clone", "-q", "app", "library"]);
    git("app", &[&["worktree", "add", "-q", "-b", "old"], options, &["../place"]].concat());
    order.iter().for_each(|project| drop(world.kw(project, &["project", "add"])));
    std::fs::remove_dir_all(world.path("place")).unwrap();
    git("library", &["worktree", "add", "-q", "-b", "new", "../place"]);

    // When
    let current: serde_json::Value =
        serde_json::from_str(&world.kw("place/packages/web", &["--json", "worktree", "current"])).unwrap();

    // Then
    assert_eq!(current["branch"], "new", "{current}");
}

/// The disk with the repository of the deleted worktree may be gone, too.
#[test]
fn given_former_worktree_of_a_repository_that_is_gone_when_starting_in_its_folder_then_the_one_around_it_owns_it() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    let around = world.path("app/clone");
    let git = |dir: &str| {
        let mut git = Command::new("git");
        isolated(&mut git, &world.path(""));
        git.current_dir(world.path(dir));
        git
    };
    git("").args(["clone", "-q", "app", "library"]).status().unwrap();
    git("library").args(["worktree", "add", "-q", "-b", "fix"]).arg(&around).status().unwrap();
    world.kw("library", &["project", "add"]);
    std::fs::remove_dir_all(&around).unwrap();
    std::fs::create_dir_all(around.join("packages/web")).unwrap();
    std::fs::rename(world.path("library"), world.path("unmounted")).unwrap();

    // When
    let current = world.kw("app/clone/packages/web", &["worktree", "current"]);
    let terminal = world.id("app/clone/packages/web", &["terminal", "create", "--", "sleep", "60"]);
    world.kw("app", &["worktree", "create", "other"]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let main = find(&state["workspaces"], |w| w["is_main"] == true && w["path"].as_str().unwrap().ends_with("/app"));
    assert!(!current.contains("clone"), "{current}");
    assert_eq!(find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"], main["id"]);
    assert_eq!(state["projects"].as_array().unwrap().len(), 2);
}

#[test]
fn given_missing_worktree_inside_the_repository_when_it_is_back_then_its_subfolders_belong_to_it() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    let add = || {
        let mut git = Command::new("git");
        isolated(&mut git, &world.path(""));
        git.current_dir(world.path("app")).args(["worktree", "add", "-q", "-f", "--detach", "trees/fix"]);
        assert!(git.status().unwrap().success());
    };
    add();
    std::fs::remove_dir_all(world.path("app/trees/fix")).unwrap();
    world.kw("", &["project", "refresh", &project]);
    add();

    // When
    let current = world.kw("app/trees/fix/packages/web", &["worktree", "current"]);

    // Then
    assert!(current.contains(world.path("app/trees/fix").to_str().unwrap()), "{current}");
}

#[test]
fn given_plain_folder_in_the_place_of_a_deleted_worktree_when_starting_there_then_no_workspace_owns_it() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    let git = |args: &[&str]| {
        let mut git = Command::new("git");
        isolated(&mut git, &world.path(""));
        assert!(git.current_dir(world.path("app")).args(args).status().unwrap().success());
    };
    git(&["worktree", "add", "-q", "-b", "fix", "../fix"]);
    world.kw("", &["project", "refresh", &project]);
    git(&["worktree", "remove", "../fix"]);
    std::fs::create_dir_all(world.path("fix/packages/app")).unwrap();

    // When
    let terminal = world.id("fix/packages/app", &["terminal", "create", "--", "sleep", "60"]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    assert!(find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"].is_null());
    assert_eq!(state["workspaces"].as_array().unwrap().len(), 1);
}

/// The usual file system of macOS takes both names for the same folder.
#[cfg(target_os = "macos")]
#[rstest]
#[case::worktree("app/trees/fix", "app/trees/Fix")]
#[case::folder_around_the_repository("app", "App")]
fn given_folder_renamed_in_letter_case_only_when_refreshing_then_its_terminals_stay(
    #[case] from: &str,
    #[case] to: &str,
) {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    git.current_dir(world.path("app")).args(["worktree", "add", "-q", "-b", "fix", "trees/fix"]).status().unwrap();
    world.kw("", &["project", "refresh", &project]);
    let terminal = world.id("app/trees/fix/packages/web", &["terminal", "create", "--", "sleep", "60"]);
    let owner = || {
        let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
        find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"].clone()
    };
    let before = owner();
    std::fs::rename(world.path(from), world.path(to)).unwrap();

    // When
    world.kw("", &["project", "refresh", &project]);

    // Then
    assert!(before.is_string());
    assert_eq!(owner(), before);
}

#[cfg(target_os = "macos")]
#[rstest]
#[case::repository("dev/app", "dev/App", "dev/App/trees/fix")]
#[case::folder_around_everything("dev", "Dev", "Dev/app/trees/fix")]
fn given_archive_when_its_repository_was_renamed_in_letter_case_only_then_it_can_be_restored(
    #[case] from: &str,
    #[case] to: &str,
    #[case] dir: &str,
) {
    // Given
    let world = World::new();
    std::fs::create_dir_all(world.path("dev")).unwrap();
    std::fs::rename(world.path("app"), world.path("dev/app")).unwrap();
    let project = world.id("dev/app", &["project", "add", "."]);
    world.git("dev/app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.kw("", &["project", "refresh", &project]);
    std::fs::write(world.path("dev/app/trees/fix/unsaved.txt"), "work").unwrap();
    world.kw("", &["worktree", "rm", "fix"]);
    let archive = world.id("", &["worktree", "archives"]);
    std::fs::rename(world.path(from), world.path(to)).unwrap();
    world.kw("", &["project", "refresh", &project]);

    // When
    world.kw("", &["worktree", "restore", &archive]);

    // Then
    assert_eq!(std::fs::read_to_string(world.path(dir).join("unsaved.txt")).unwrap(), "work");
    let listed = world.kw(&format!("{dir}/packages/web"), &["worktree", "current"]);
    assert!(listed.contains(world.path(dir).to_str().unwrap()), "{listed}");
}

#[rstest]
#[case::through_a_link("./link", "")]
#[case::here(".", "app")]
#[case::from_a_subfolder(".", "app/packages/web")]
#[case::subfolder_by_name("packages/web", "app")]
#[case::subfolder_from_above("app/packages/web", "")]
#[case::worktree("linked/fix/packages/web", "")]
fn given_project_when_a_folder_of_it_is_named_then_it_is_found(#[case] path: &str, #[case] dir: &str) {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    std::fs::create_dir_all(world.path("linked")).unwrap();
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "../linked/fix"]);
    std::fs::create_dir_all(world.path("linked/fix/packages/web")).unwrap();
    world.kw("", &["project", "refresh", "app"]);
    std::os::unix::fs::symlink(world.path("app"), world.path("link")).unwrap();

    // When
    let said = world.kw(dir, &["project", "refresh", path]);

    // Then
    assert_eq!(said, "done");
}

#[test]
fn given_folder_that_does_not_exist_when_a_project_is_to_be_removed_then_the_one_around_it_stays() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);

    // When
    let said = world.refusal("app", &["project", "rm", "./packges"]);

    // Then
    assert!(said.contains("no project matches"), "{said}");
    assert!(world.kw("", &["project", "list"]).contains("app"));
}

#[test]
fn given_folder_inside_a_project_when_it_is_to_be_removed_then_the_project_stays() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);

    // When
    let said = world.refusal("app", &["project", "rm", "packages/web"]);

    // Then
    assert!(said.contains("no project matches"), "{said}");
    assert_eq!(world.kw("app", &["project", "rm", "."]), "done");
}

/// Nobody has refreshed it under its new name.
#[cfg(target_os = "macos")]
#[rstest]
#[case::itself("App")]
#[case::subfolder("App/packages/web")]
fn given_project_renamed_in_letter_case_only_when_its_folder_is_named_then_it_is_found(#[case] path: &str) {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    std::fs::rename(world.path("app"), world.path("App")).unwrap();

    // When
    let said = world.kw("", &["project", "refresh", &format!("./{path}")]);

    // Then
    assert_eq!(said, "done");
}

/// Nobody has asked from inside, and something else changes.
#[cfg(target_os = "macos")]
#[test]
fn given_repository_renamed_in_letter_case_only_when_another_project_is_added_then_its_terminals_stay() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add", "."]);
    std::fs::create_dir(world.path("notes")).unwrap();
    let terminal = world.id("app/packages/web", &["terminal", "create", "--", "sleep", "60"]);
    let owner = || {
        let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
        find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"].clone()
    };
    let before = owner();
    std::fs::rename(world.path("app"), world.path("App")).unwrap();

    // When
    world.kw("notes", &["project", "add", "--folder", "."]);

    // Then
    assert!(before.is_string());
    assert_eq!(owner(), before);
}

/// Nobody has refreshed anything: whoever asks from inside gets the right answer.
#[cfg(target_os = "macos")]
#[rstest]
#[case::repository("dev/app", "dev/App", "dev/App/packages/web", &["project", "add", "."])]
#[case::folder_around_everything("dev", "Dev", "Dev/app/packages/web", &["project", "add", "."])]
#[case::worktree_outside("dev", "Dev", "Dev/linked/fix/packages/web", &["project", "add", "."])]
#[case::plain_folder("notes", "Notes", "Notes/deep", &["project", "add", "--folder", "."])]
fn given_folder_renamed_in_letter_case_only_when_asking_inside_then_it_is_still_known(
    #[case] from: &str,
    #[case] to: &str,
    #[case] inside: &str,
    #[case] add: &[&str],
) {
    // Given
    let world = World::new();
    std::fs::create_dir_all(world.path("dev")).unwrap();
    std::fs::create_dir_all(world.path("notes/deep")).unwrap();
    std::fs::rename(world.path("app"), world.path("dev/app")).unwrap();
    let project = world.id("dev/app", &["project", "add", "."]);
    world.git("dev/app", &["worktree", "add", "-q", "-b", "fix", "../linked/fix"]);
    world.kw("", &["project", "refresh", &project]);
    world.kw("notes", &["project", "add", "--folder", "."]);
    let state = || serde_json::from_str::<serde_json::Value>(&world.kw("", &["--json", "status"])).unwrap();
    let ids = |state: &serde_json::Value| {
        let of = |kind: &str| state[kind].as_array().unwrap().iter().map(|it| it["id"].to_string()).collect::<Vec<_>>();
        let mut ids = [of("projects"), of("workspaces")].concat();
        ids.sort();
        ids
    };
    let terminal = world.id(&inside.replacen(to, from, 1), &["terminal", "create", "--", "sleep", "60"]);
    let (before, place) = (ids(&state()), place_of(&world, &terminal));
    std::fs::rename(world.path(from), world.path(to)).unwrap();

    // When
    let found = world.kw(inside, &["worktree", "current"]);

    // Then
    let name = place.file_name().unwrap().to_str().unwrap().to_lowercase();
    assert!(found.to_lowercase().contains(&name), "{found}");
    assert!(place_of(&world, &terminal).to_str().unwrap().contains(to), "{found}");
    world.kw(place_of(&world, &terminal).to_str().unwrap(), add);
    assert_eq!(ids(&state()), before, "it was added once more");
}

/// The entry of the old one stays as a missing one, under the name git has for it.
#[cfg(target_os = "macos")]
#[test]
fn given_worktree_in_its_repository_made_again_in_other_letter_case_when_asking_there_then_the_old_one_is_missing() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/Fix"]);
    world.kw("", &["project", "refresh", &project]);
    std::fs::remove_dir_all(world.path("app/trees/Fix")).unwrap();
    std::fs::create_dir_all(world.path("app/trees/fix/packages/web")).unwrap();

    // When
    world.kw("app/trees/fix/packages/web", &["worktree", "current"]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    assert_eq!(find(&state["workspaces"], |w| w["is_main"] == false)["present"], false);
}

/// The worktree of the first repository lies in the second one, whose folder has got another spelling in the meantime.
#[cfg(target_os = "macos")]
#[test]
fn given_plain_folder_in_place_of_a_worktree_of_another_repository_when_asking_there_then_the_one_around_it_owns_it() {
    // Given
    let world = World::new();
    std::fs::create_dir_all(world.path("Lib/src")).unwrap();
    world.git("Lib", &["init", "-q", "-b", "main"]);
    world.git("Lib", &["commit", "-q", "--allow-empty", "-m", "first"]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "../Lib/wt"]);
    world.kw("app", &["project", "add", "."]);
    world.kw("Lib", &["project", "add", "."]);
    std::fs::rename(world.path("Lib"), world.path("lib")).unwrap();
    world.kw("lib/src", &["worktree", "current"]);
    std::fs::rename(world.path("lib/wt"), world.path("elsewhere")).unwrap();
    std::fs::create_dir_all(world.path("lib/wt/notes")).unwrap();

    // When
    let terminal = world.id("lib/wt/notes", &["terminal", "create", "--", "sleep", "60"]);

    // Then
    assert_eq!(place_of(&world, &terminal), world.path("lib"));
}

/// Somebody added a worktree as a plain folder, and changed the letter case of its name later.
#[cfg(target_os = "macos")]
#[test]
fn given_plain_folder_that_is_a_worktree_under_another_spelling_when_adding_its_repository_then_it_is_listed_once() {
    // Given
    let world = World::new();
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "../linked/Fix"]);
    world.kw("linked/Fix", &["project", "add", "--folder", "."]);
    std::fs::rename(world.path("linked/Fix"), world.path("linked/fix")).unwrap();

    // When
    world.kw("app", &["project", "add", "."]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let count = |kind: &str| state[kind].as_array().unwrap().len();
    assert_eq!((count("projects"), count("workspaces")), (1, 2), "{state}");
}

/// A worktree `trees/fix` in `repo`, and a terminal in a subfolder of it. Returns the project and the terminal.
fn terminal_in_worktree(world: &World, repo: &str) -> (String, String) {
    let project = world.id(repo, &["project", "add", "."]);
    world.git(repo, &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.kw("", &["project", "refresh", &project]);
    let web = format!("{repo}/trees/fix/packages/web");
    let terminal = world.id(&web, &["terminal", "create", "--", "sleep", "60"]);
    (project, terminal)
}

/// The worktree a terminal belongs to.
fn place_of(world: &World, terminal: &str) -> PathBuf {
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let owner = find(&state["sessions"], |s| s["id"] == terminal)["workspace"].clone();
    assert!(owner.is_string(), "it belongs to no worktree");
    find(&state["workspaces"], |w| w["id"] == owner)["path"].as_str().unwrap().into()
}

#[test]
fn given_terminal_in_a_subfolder_when_git_moves_its_worktree_then_it_goes_along() {
    // Given
    let world = World::new();
    let (project, terminal) = terminal_in_worktree(&world, "app");

    // When
    world.git("app", &["worktree", "move", "trees/fix", "trees/renamed"]);
    world.kw("", &["project", "refresh", &project]);

    // Then
    assert_eq!(place_of(&world, &terminal), world.path("app/trees/renamed"));
}

/// Something else may be in the old place by then, and the daemon may have been away.
#[rstest]
#[case::old_place_is_empty("app", false, false)]
#[case::ordinary_folder_in_the_old_place("app", true, false)]
#[case::moved_while_no_daemon_ran("app", false, true)]
#[case::moved_while_no_daemon_ran_and_made_again("app", true, true)]
#[case::reached_through_a_link_and_made_again("link", true, false)]
fn given_ended_terminal_when_git_moves_its_worktree_then_it_goes_along_and_starts_again_there(
    #[case] way: &str,
    #[case] made_again: bool,
    #[case] is_away: bool,
) {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.kw("", &["project", "refresh", &project]);
    std::os::unix::fs::symlink(world.path("app"), world.path("link")).unwrap();
    let way = world.path(way);
    let report = format!("d=${{PWD%/web}}; printf '\\033]7;file://%s\\007' \"{}${{d##*/app}}\"", way.display());
    let script = format!("{report}; echo \"at ${{PWD##*/app/}}.\"");
    let web = "app/trees/fix/packages/web";
    let terminal = world.id(web, &["terminal", "create", "--", "sh", "-c", &script]);
    world.until_shown(&terminal, "at trees/fix/packages/web.");
    world.until_ended(&terminal);
    let before = place_of(&world, &terminal);

    // When
    is_away.then(|| world.kw("", &["daemon", "stop"]));
    world.git("app", &["worktree", "move", "trees/fix", "trees/renamed"]);
    made_again.then(|| std::fs::create_dir_all(world.path(web)).unwrap());
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    world.until_shown(&terminal, "at trees/renamed/packages.");
    assert_eq!(before, world.path("app/trees/fix"));
    assert_eq!(place_of(&world, &terminal), world.path("app/trees/renamed"));
}

/// The shell went up to a folder that a new one takes the place of.
#[test]
fn given_running_terminal_when_its_worktree_is_moved_and_the_old_place_made_again_then_it_restarts_in_the_new_one() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.kw("", &["project", "refresh", &project]);
    let report = "printf '\\033]7;file://%s\\007' \"${PWD%/web}\"; echo \"at ${PWD##*/app/}.\"; read x";
    let web = "app/trees/fix/packages/web";
    let terminal = world.id(web, &["terminal", "create", "--", "sh", "-c", report]);
    world.until_shown(&terminal, "at trees/fix/packages/web.");

    // When
    world.git("app", &["worktree", "move", "trees/fix", "trees/renamed"]);
    std::fs::create_dir_all(world.path(web)).unwrap();
    world.kw("", &["project", "refresh", &project]);
    world.kw("", &["terminal", "stop", &terminal]);
    world.until_ended(&terminal);
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    world.until_shown(&terminal, "at trees/renamed/packages.");
}

/// The shell went up, and then only the folder it was started in went to another worktree.
#[test]
fn given_shell_above_its_start_when_only_that_folder_goes_to_another_worktree_then_it_stays_where_it_is() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    for_each_worktree(&world, &["fix", "new"]);
    world.kw("", &["project", "refresh", &project]);
    let report = "printf '\\033]7;file://%s\\007' \"${PWD%/extra}\"; echo \"at ${PWD##*/app/}.\"; read x";
    let extra = "app/trees/fix/packages/extra";
    std::fs::create_dir_all(world.path(extra)).unwrap();
    let terminal = world.id(extra, &["terminal", "create", "--", "sh", "-c", report]);
    world.until_shown(&terminal, "at trees/fix/packages/extra.");

    // When
    std::fs::rename(world.path(extra), world.path("app/trees/new/packages/extra")).unwrap();
    world.kw("app/packages/web", &["terminal", "create", "--", "true"]);

    // Then
    let sessions: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "terminal", "list"])).unwrap();
    let session = find(&sessions, |session| session["id"] == terminal.as_str());
    let folder = |name: &str| session[name].as_str().unwrap().rsplit_once("/app/").unwrap().1.to_owned();
    assert_eq!(
        [folder("start_dir"), folder("cwd")],
        ["trees/new/packages/extra".to_owned(), "trees/fix/packages".to_owned()]
    );
}

#[test]
fn given_shell_outside_of_its_worktree_when_that_is_moved_then_it_stays_where_it_is() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    for_each_worktree(&world, &["fix", "new"]);
    world.kw("", &["project", "refresh", &project]);
    let report = "printf '\\033]7;file://%s\\007' \"${PWD%/fix}\"; echo \"at ${PWD##*/app/}.\"; read x";
    let terminal = world.id("app/trees/fix", &["terminal", "create", "--", "sh", "-c", report]);
    world.until_shown(&terminal, "at trees/fix.");
    world.kw("app/packages/web", &["terminal", "create", "--", "true"]);
    std::fs::create_dir(world.path("app/archive")).unwrap();

    // When
    world.git("app", &["worktree", "move", "trees/fix", "archive/fix"]);
    world.kw("app/packages/web", &["terminal", "create", "--", "true"]);

    // Then
    let sessions: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "terminal", "list"])).unwrap();
    let session = find(&sessions, |session| session["id"] == terminal.as_str());
    let folder = |name: &str| session[name].as_str().unwrap().rsplit_once("/app/").unwrap().1.to_owned();
    assert_eq!([folder("start_dir"), folder("cwd")], ["archive/fix".to_owned(), "trees".to_owned()]);
}

fn for_each_worktree(world: &World, names: &[&str]) {
    for name in names {
        world.git("app", &["worktree", "add", "-q", "-b", name, &format!("trees/{name}")]);
    }
}

/// Starting another terminal makes the daemon look where all of them are, before it knows of the move.
#[test]
fn given_moved_worktree_that_is_not_known_yet_when_the_folders_are_looked_at_then_the_terminal_restarts_in_the_new_one()
{
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.kw("", &["project", "refresh", &project]);
    let report = "printf '\\033]7;file://%s\\007' \"${PWD%/web}\"; echo \"at ${PWD##*/app/}.\"; read x";
    let web = "app/trees/fix/packages/web";
    let terminal = world.id(web, &["terminal", "create", "--", "sh", "-c", report]);
    world.until_shown(&terminal, "at trees/fix/packages/web.");
    world.git("app", &["worktree", "move", "trees/fix", "trees/renamed"]);
    std::fs::create_dir_all(world.path(web)).unwrap();

    // When
    world.kw("app/packages/web", &["terminal", "create", "--", "true"]);
    world.kw("", &["project", "refresh", &project]);
    world.kw("", &["terminal", "stop", &terminal]);
    world.until_ended(&terminal);
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    world.until_shown(&terminal, "at trees/renamed/packages.");
}

#[test]
fn given_new_worktree_in_the_place_of_a_moved_one_when_asking_for_it_from_a_subfolder_then_it_is_the_new_one() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "first", "trees/one"]);
    world.kw("", &["project", "refresh", &project]);
    world.git("app", &["worktree", "move", "trees/one", "trees/uno"]);
    world.git("app", &["worktree", "add", "-q", "-b", "other", "trees/one"]);

    // When
    let current = world.kw("app/trees/one/packages/web", &["worktree", "current"]);

    // Then
    world.kw("", &["project", "refresh", &project]);
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let meant = find(&state["workspaces"], |w| w["id"].as_str() == current.split_whitespace().next());
    assert_eq!(meant["path"].as_str(), world.path("app/trees/one").canonicalize().unwrap().to_str());
}

/// kw has not looked since then, so it knows the name and the path for the one that was moved.
#[rstest]
#[case::by_path("app/trees/one")]
#[case::by_name("one")]
fn given_new_worktree_in_the_place_of_a_moved_one_when_removing_it_then_the_moved_one_stays(#[case] named: &str) {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "first", "trees/one"]);
    world.kw("", &["project", "refresh", &project]);
    world.git("app", &["worktree", "move", "trees/one", "trees/uno"]);
    world.git("app", &["worktree", "add", "-q", "-b", "other", "trees/one"]);
    std::fs::write(world.path("app/trees/uno/work.txt"), "mine").unwrap();
    let named = if_path(&world, named);

    // When
    world.kw("", &["worktree", "rm", &named, "--delete", "--lose", "uncommitted"]);

    // Then
    assert_eq!(std::fs::read_to_string(world.path("app/trees/uno/work.txt")).unwrap(), "mine");
    assert!(!world.path("app/trees/one").exists());
}

#[rstest]
#[case::as_listed("app/trees/fix")]
#[case::through_a_link("link/trees/fix")]
#[case::by_a_folder_that_was_below("app/trees/fix/packages")]
#[cfg_attr(target_os = "macos", case::in_other_letter_case("app/trees/FIX"))]
fn given_worktree_inside_another_whose_folder_is_gone_when_removing_it_by_its_path_then_it_is_meant(
    #[case] path: &str,
) {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    std::os::unix::fs::symlink(world.path("app"), world.path("link")).unwrap();
    std::fs::rename(world.path("app/trees/fix"), world.path("elsewhere")).unwrap();
    world.kw("", &["project", "refresh", &project]);
    let path = world.path(path);

    // When
    let refusal = world.refusal("", &["worktree", "rm", path.to_str().unwrap()]);

    // Then
    assert!(refusal.contains("--lose missing-folder"), "{refusal}");
}

/// Only the project of the folder has looked since then, so the other one still has the old name in its paths.
#[cfg(target_os = "macos")]
#[test]
fn given_worktree_of_another_project_inside_when_a_renamed_one_is_removed_then_it_is_still_in_the_way() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add", "."]);
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    git.args(["clone", "-q"]).arg(world.path("app")).arg(world.path("library")).status().unwrap();
    world.git("library", &["worktree", "add", "-q", "-b", "fix", "../trees/Fix"]);
    world.git("app", &["worktree", "add", "-q", "-b", "inner", "../trees/Fix/vendor/inner"]);
    let library = world.id("library", &["project", "add", "."]);
    world.kw("app/packages/web", &["worktree", "current"]);
    world.kw("app", &["project", "add", "."]);
    std::fs::rename(world.path("trees/Fix"), world.path("trees/fix")).unwrap();
    world.kw("", &["project", "refresh", &library]);
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let paths: Vec<_> = state["workspaces"].as_array().unwrap().iter().map(|w| w["path"].as_str().unwrap()).collect();
    let ends = |end: &str| paths.iter().any(|path| path.ends_with(end));
    assert!(ends("trees/fix") && ends("trees/Fix/vendor/inner"), "{paths:?}");
    let outer = find(&state["workspaces"], |w| w["path"].as_str().unwrap().ends_with("trees/fix"));

    // When
    let refusal = world.refusal("", &["worktree", "rm", outer["id"].as_str().unwrap()]);

    // Then
    assert!(refusal.contains("ContainsOtherWorktree"), "{refusal}");
}

#[test]
fn given_terminal_in_a_subfolder_when_a_folder_above_becomes_a_link_to_its_new_place_then_it_goes_along() {
    // Given
    let world = World::new();
    std::fs::create_dir(world.path("dev")).unwrap();
    std::fs::rename(world.path("app"), world.path("dev/app")).unwrap();
    let (_, terminal) = terminal_in_worktree(&world, "dev/app");

    // When
    std::fs::rename(world.path("dev"), world.path("moved")).unwrap();
    std::os::unix::fs::symlink(world.path("moved"), world.path("dev")).unwrap();
    world.git("moved/app", &["worktree", "repair", "trees/fix"]);
    world.kw("moved/app", &["project", "add", "."]);

    // Then
    assert_eq!(place_of(&world, &terminal), world.path("moved/app/trees/fix"));
}

#[test]
fn given_link_to_another_worktree_in_the_place_of_a_deleted_one_when_restarting_then_nothing_runs_in_the_other() {
    // Given
    let world = World::new();
    let (_, terminal) = terminal_in_worktree(&world, "app");
    world.git("app", &["worktree", "add", "-q", "-b", "release", "trees/release"]);
    world.kw("", &["terminal", "stop", &terminal]);
    world.until_ended(&terminal);
    std::fs::remove_dir_all(world.path("app/trees/fix")).unwrap();
    std::os::unix::fs::symlink(world.path("app/trees/release"), world.path("app/trees/fix")).unwrap();

    // When
    let refusal = world.refusal("", &["terminal", "restart", &terminal]);

    // Then
    assert!(refusal.contains("a link to another worktree has its place"), "{refusal}");
}

/// The folder the shell went to is another one than the folder it started in.
#[test]
fn given_link_to_another_worktree_where_the_shell_was_last_when_restarting_then_it_starts_where_it_began() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", "trees/fix"]);
    world.git("app", &["worktree", "add", "-q", "-b", "release", "trees/release"]);
    world.kw("", &["project", "refresh", &project]);
    let web = world.path("app/trees/fix/packages/web");
    let script = format!("printf '\\033]7;file://localhost{}\\007'; echo \"at ${{PWD##*/app/}}.\"", web.display());
    let terminal = world.id("app/trees/fix", &["terminal", "create", "--", "sh", "-c", &script]);
    world.until_ended(&terminal);
    std::fs::remove_dir_all(&web).unwrap();
    std::os::unix::fs::symlink(world.path("app/trees/release/packages/web"), &web).unwrap();

    // When
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    world.until_shown(&terminal, "at trees/fix.");
    assert_eq!(place_of(&world, &terminal), world.path("app/trees/fix"));
}

#[test]
fn given_checkout_hook_that_starts_a_terminal_when_creating_a_worktree_then_both_are_made() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    let hook = world.path("app/.git/hooks/post-checkout");
    let (program, home) = (env!("CARGO_BIN_EXE_kw"), world.path("kw"));
    let start = format!("KILLERWHALE_HOME='{}' '{program}' terminal create -- sleep 60", home.display());
    write_program(&hook, &format!("#!/bin/sh\ncd packages/web && {start}\n"));

    // When
    world.kw("", &["worktree", "create", "fix", "--project", &project]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let fix = find(&state["workspaces"], |w| w["is_main"] == false);
    assert_eq!((&fix["name"], fix["created_by_us"].as_bool()), (&"fix".into(), Some(true)));
    assert_eq!(state["sessions"].as_array().unwrap().iter().map(|s| &s["workspace"]).collect::<Vec<_>>(), [&fix["id"]]);
}

#[test]
fn given_terminal_in_a_renamed_folder_when_a_link_to_a_worktree_takes_its_place_then_it_stays_where_it_is() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    world.kw("app", &["worktree", "create", "fix"]);
    let terminal = world.id("app/packages/web", &["terminal", "create", "--", "sleep", "60"]);
    std::fs::rename(world.path("app/packages/web"), world.path("app/packages/web-old")).unwrap();
    std::os::unix::fs::symlink(world.path("kw/worktrees/app/fix"), world.path("app/packages/web")).unwrap();

    // When
    world.kw("", &["project", "refresh", &project]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let main = find(&state["workspaces"], |w| w["is_main"] == true);
    assert_eq!(find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"], main["id"]);
}

/// macOS takes both spellings for one name, and lists the folder with the new one.
#[cfg(target_os = "macos")]
#[rstest]
#[case::unicode_form("caf\u{e9}", "cafe\u{301}")]
#[case::letter_case("Fix", "fix")]
fn given_worktree_whose_folder_was_made_again_in_another_spelling_when_asking_there_then_it_is_that_worktree(
    #[case] before: &str,
    #[case] after: &str,
) {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    let linked = world.path("linked").join(before);
    world.git("app", &["worktree", "add", "-q", "-b", "fix", linked.to_str().unwrap()]);
    world.kw("", &["project", "refresh", &project]);
    let known = world.kw(&format!("linked/{before}/packages/web"), &["worktree", "current"]);
    std::fs::remove_dir_all(&linked).unwrap();
    std::fs::create_dir_all(world.path("linked").join(after).join("packages/web")).unwrap();

    // When
    let found = world.kw(&format!("linked/{after}/packages/web"), &["worktree", "current"]);

    // Then
    let name = |line: &str| line.split_whitespace().next().unwrap().to_owned();
    assert_eq!(name(&found), name(&known), "{found} {known}");
}

#[test]
fn given_deleted_worktree_whose_folder_was_made_again_when_starting_there_then_the_repository_around_it_owns_it() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    git.current_dir(world.path("app")).args(["worktree", "add", "-q", "-b", "fix", "trees/fix"]).status().unwrap();
    world.kw("", &["project", "refresh", &project]);
    std::fs::remove_dir_all(world.path("app/trees/fix")).unwrap();
    std::fs::create_dir_all(world.path("app/trees/fix/packages/web")).unwrap();

    // When
    let terminal = world.id("app/trees/fix/packages/web", &["terminal", "create", "--", "sleep", "60"]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let main = find(&state["workspaces"], |w| w["is_main"] == true);
    assert_eq!(find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"], main["id"]);
}

#[test]
fn given_worktree_that_became_a_plain_folder_while_no_daemon_ran_when_one_starts_then_its_terminals_move() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    git.current_dir(world.path("app")).args(["worktree", "add", "-q", "-b", "fix", "trees/fix"]).status().unwrap();
    world.kw("", &["project", "refresh", &project]);
    let terminal = world.id("app/trees/fix/packages/web", &["terminal", "create", "--", "sleep", "60"]);
    world.kw("", &["daemon", "stop", "--force"]);
    std::fs::remove_dir_all(world.path("app/trees/fix")).unwrap();
    std::fs::create_dir_all(world.path("app/trees/fix/packages/web")).unwrap();

    // When
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();

    // Then
    let main = find(&state["workspaces"], |w| w["is_main"] == true);
    assert_eq!(find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"], main["id"]);
}

#[test]
fn given_folder_that_became_a_worktree_while_no_daemon_ran_when_one_starts_then_its_terminals_move() {
    // Given
    let world = World::new();
    std::fs::create_dir_all(world.path("app/trees/fix/packages/web")).unwrap();
    world.kw("app", &["project", "add"]);
    let terminal = world.id("app/trees/fix/packages/web", &["terminal", "create", "--", "sleep", "60"]);
    world.kw("", &["daemon", "stop", "--force"]);
    std::fs::remove_dir_all(world.path("app/trees")).unwrap();
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    git.current_dir(world.path("app")).args(["worktree", "add", "-q", "-b", "fix", "trees/fix"]).status().unwrap();

    // When
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();

    // Then
    let fix = find(&state["workspaces"], |w| w["is_main"] == false);
    assert_eq!(find(&state["sessions"], |s| s["id"] == terminal.as_str())["workspace"], fix["id"]);
}

#[rstest]
#[case::by_name("fix", "kw/worktrees/app/fix")]
#[case::by_its_path("kw/worktrees/app/fix", "kw/worktrees/app/fix")]
#[case::by_a_folder_below("kw/worktrees/app/fix/packages/web", "kw/worktrees/app/fix/packages/web")]
fn given_worktree_named_in_some_way_when_creating_a_terminal_then_it_starts_in_the_folder_that_was_named(
    #[case] named: &str,
    #[case] expected: &str,
) {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let named = if_path(&world, named);

    // When
    let terminal = world.id("", &["terminal", "create", "--worktree", &named, "--", "sleep", "60"]);

    // Then
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let real = world.path(expected).canonicalize().unwrap();
    assert_eq!(find(&state["sessions"], |s| s["id"] == terminal.as_str())["start_dir"].as_str(), real.to_str());
}

fn if_path(world: &World, named: &str) -> String {
    if named.contains('/') { world.path(named).to_str().unwrap().to_owned() } else { named.to_owned() }
}

#[test]
fn given_terminal_in_a_worktree_when_it_removes_that_one_itself_then_nothing_ends() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    world.kw("app", &["worktree", "create", "fix"]);
    let script = format!("'{}' worktree rm fix --lose running; read x", env!("CARGO_BIN_EXE_kw"));

    // When
    let terminal = world.id("kw/worktrees/app/fix", &["terminal", "create", "--", "sh", "-c", &script]);
    world.until_shown(&terminal, "nothing was removed");

    // Then
    assert!(world.path("kw/worktrees/app/fix/packages").exists());
    assert!(world.kw("", &["terminal", "list"]).contains("running"));
}

/// The kernel of macOS sets this one itself when a terminal reads lines again.
fn chosen_modes(modes: &rustix::termios::Termios) -> rustix::termios::LocalModes {
    modes.local_modes - rustix::termios::LocalModes::PENDIN
}

/// Types this much and returns when nobody takes any more of it.
fn type_until_stuck(terminal: &std::fs::File, size: usize) {
    let mut terminal = terminal.try_clone().unwrap();
    let taken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = taken.clone();
    std::thread::spawn(move || {
        for _ in 0..size / 1024 {
            terminal.write_all(&[b'x'; 1024]).unwrap();
            count.fetch_add(1024, std::sync::atomic::Ordering::SeqCst);
        }
    });
    let now = || taken.load(std::sync::atomic::Ordering::SeqCst);
    let mut before = usize::MAX;
    while now() < size && now() != before {
        before = now();
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Returns when what waits to be read from the terminal gets no more.
fn wait_until_full(terminal: &std::fs::File) {
    let waiting = || rustix::io::ioctl_fionread(terminal).unwrap();
    let mut before = u64::MAX;
    while waiting() != before {
        before = waiting();
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// In the second one nobody reads what the program prints, so the command cannot write it. In the third one the command
/// cannot pass on what is typed, or a new size.
#[rstest]
#[case::quiet_program("echo ready; read x", "", 0)]
#[case::terminal_that_takes_no_more_output("echo ready; read x; yes", "\r", 0)]
#[case::program_that_takes_no_more_input("stty raw -echo; echo ready; sleep 600", "", 64 * 1024 * 1024)]
fn given_attached_command_when_it_is_told_to_end_then_the_terminal_around_it_is_as_before(
    #[case] script: &str,
    #[case] answer: &str,
    #[case] typed: usize,
) {
    // Given
    let world = World::new();
    let id = world.id("app", &["terminal", "create", "--", "sh", "-c", script]);
    let outer = rustix::pty::openpt(rustix::pty::OpenptFlags::RDWR | rustix::pty::OpenptFlags::NOCTTY).unwrap();
    // A program that keeps it would never hear that this test has ended.
    rustix::io::fcntl_setfd(&outer, rustix::io::FdFlags::CLOEXEC).unwrap();
    rustix::pty::grantpt(&outer).unwrap();
    rustix::pty::unlockpt(&outer).unwrap();
    let name = rustix::pty::ptsname(&outer, Vec::new()).unwrap();
    let inner = std::fs::File::options().read(true).write(true).open(Path::new(name.to_str().unwrap())).unwrap();
    let before = rustix::termios::tcgetattr(&inner).unwrap();
    let mut command = world.command(&world.path(""), &["terminal", "attach", &id]);
    command.stdin(inner.try_clone().unwrap()).stdout(inner.try_clone().unwrap());
    let mut attached = command.stderr(std::process::Stdio::null()).spawn().unwrap();
    let mut output = std::fs::File::from(outer);
    read_until(&mut output, "ready");
    let during = rustix::termios::tcgetattr(&inner).unwrap();
    output.write_all(answer.as_bytes()).unwrap();
    type_until_stuck(&output, typed);
    wait_until_full(&output);

    // When
    let pid = rustix::process::Pid::from_child(&attached);
    rustix::process::kill_process(pid, rustix::process::Signal::WINCH).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let status = attached.wait().unwrap();

    // Then
    let after = rustix::termios::tcgetattr(&inner).unwrap();
    let modes = [&before, &during, &after].map(chosen_modes);
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(15));
    assert!(modes[0] == modes[2] && modes[0] != modes[1], "{modes:?}");
}

fn read_until(from: &mut std::fs::File, wanted: &str) {
    let (mut seen, mut buffer) = (String::new(), [0; 1024]);
    while !seen.contains(wanted) {
        let size = from.read(&mut buffer).unwrap();
        seen.push_str(&String::from_utf8_lossy(&buffer[..size]));
    }
}

#[test]
fn given_client_that_only_listens_when_the_terminal_ends_then_its_connection_is_closed() {
    // Given
    let world = World::new();
    let id = world.id("app", &["terminal", "create", "--", "sh", "-c", "read x"]);
    let mut socket = UnixStream::connect(Endpoint::new(world.path("kw")).socket()).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    send(&mut socket, br#"{"protocol":3,"caller":{"session":null,"cwd":null}}"#);
    send(&mut socket, format!(r#"{{"do":"attach","session":"{id}","size":null}}"#).as_bytes());

    // When
    world.kw("", &["terminal", "send", &id, "--enter", "bye"]);
    let mut everything = Vec::new();
    let ended = socket.read_to_end(&mut everything);

    // Then
    assert!(ended.is_ok(), "{ended:?}");
    assert!(String::from_utf8_lossy(&everything).contains("exited"));
}

/// Another window or command that follows the state would try to start them again in the daemon that is ending.
#[test]
fn given_somebody_who_follows_when_the_daemon_is_told_to_end_then_they_never_hear_of_cut_off_terminals() {
    // Given
    let world = World::new();
    let slow = "trap '' HUP TERM; echo ready; while :; do sleep 0.1; done";
    let terminal = world.id("app", &["terminal", "create", "--", "sh", "-c", slow]);
    world.id("app", &["terminal", "create"]);
    world.until_shown(&terminal, "ready");
    let mut states = world.client().subscribe().unwrap();

    // When
    let first = states.recv().unwrap();
    // What they have not read when the daemon is gone would be lost.
    let mut stop = world.command(&world.path(""), &["daemon", "stop", "--force"]).spawn().unwrap();
    let heard: Vec<_> = std::iter::once(first).chain(std::iter::from_fn(|| states.recv().ok())).collect();

    // Then
    assert!(stop.wait().unwrap().success());
    let cut_off = heard.iter().flat_map(|state| &state.sessions).filter(|session| session.is_cut_off()).count();
    assert_eq!((heard[0].sessions.len(), cut_off), (2, 0));
}

#[test]
fn given_agent_that_has_just_ended_by_itself_when_the_daemon_ends_then_it_was_not_cut_off() {
    // Given
    let world = World::with_agent();
    let run = format!("'{}'; echo over; exec cat", world.path("tools/claude").display());
    let terminal = world.id("app/packages/web", &["terminal", "create", "--", "/bin/sh", "-c", &run]);
    world.until_listed("idle");
    let before: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "agent", "list"])).unwrap();
    let pid = find(&before, |agent| agent["session"] == terminal)["pid"].to_string();

    // When
    let kill = Command::new("kill").args(["-9", &pid]).status().unwrap();
    world.until_shown(&terminal, "over");
    world.kw("", &["daemon", "stop", "--force"]);
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();

    // Then
    assert!(kill.success());
    assert_eq!(find(&state["sessions"], |session| session["id"] == terminal)["state"], "interrupted");
    assert_eq!(state["agents"].as_array().unwrap().iter().filter(|agent| agent["cut_off"] == true).count(), 0);
}

#[test]
fn given_another_program_that_keeps_the_computer_awake_when_a_command_starts_the_daemon_then_it_runs_that_one() {
    // Given
    let world = World::new();
    world.tool("awake", "#!/bin/sh\necho held > \"$HOME/held\"\nexec cat\n");
    let mut command = world.command(&world.path("app"), &["awake", "always"]);

    // When
    let is_done = command.env("KILLERWHALE_AWAKE_WITH", world.path("tools/awake")).status().unwrap().success();

    // Then
    assert!(is_done);
    world.until("our program runs", || world.path("held").exists());
}

/// A computer that shuts down ends all programs at once, and agents can be faster than the daemon.
#[test]
fn given_agent_when_it_gets_the_signal_together_with_the_daemon_then_it_was_cut_off_and_goes_on() {
    // Given
    let world = World::with_agent();
    let terminal = world.id("app/packages/web", &["agent", "start", "claude"]);
    world.until_listed("idle");
    let agents: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "agent", "list"])).unwrap();
    let agent = find(&agents, |agent| agent["session"] == terminal)["pid"].to_string();

    // When
    let kill = Command::new("kill").args(["-TERM", &world.daemon_pid().to_string(), &agent]).status().unwrap();
    world.until("the daemon has ended", || Endpoint::new(world.path("kw")).lock().unwrap().is_some());
    world.kw("", &["terminal", "restart", &terminal]);

    // Then
    assert!(kill.success());
    world.until_shown(&terminal, "--resume talk-1");
}

/// As Finder starts an application.
#[test]
fn given_desktop_that_sets_no_language_when_a_terminal_starts_then_its_programs_know_all_letters() {
    // Given
    let world = World::new();

    // When
    let terminal = world.id("app", &["terminal", "create", "--", "sh", "-c", "echo \"[$LANG]\"; exec cat"]);

    // Then
    world.until_shown(&terminal, "UTF-8]");
}

/// Answers like `codex app-server`, and writes down that it was asked.
const CODEX: &str = r#"#!/bin/sh
echo asked >> "$HOME/questions"
read -r hello; echo '{"id":1,"result":{}}'; read -r ready; read -r ask
echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":12,"windowDurationMins":300}}}}'
cat > /dev/null
"#;

/// Tells what it is as an agent, and as `codex app-server` answers only when it is allowed to.
const SLOW_CODEX: &str = r#"#!/bin/sh
if [ "$1" != app-server ]; then cat; exit; fi
echo asked >> "$HOME/questions"
read -r hello; echo '{"id":1,"result":{}}'; read -r ready; read -r ask
while [ ! -e "$HOME/go" ]; do sleep 0.1; done
echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":12,"windowDurationMins":300}}}}'
cat > /dev/null
"#;

#[test]
fn given_daemon_that_awaits_an_answer_when_the_user_asks_then_the_agent_is_not_asked_twice() {
    // Given
    let world = World::new();
    world.tool("codex", SLOW_CODEX);
    std::fs::create_dir_all(world.path(".codex")).unwrap();
    std::fs::write(world.path(".codex/auth.json"), "{}").unwrap();
    world.kw("app", &["project", "add"]);
    world.id("app", &["agent", "start", "codex"]);
    let questions = || std::fs::read_to_string(world.path("questions")).unwrap_or_default();
    world.until("the daemon asks by itself", || questions() == "asked\n");

    // When
    world.kw("", &["limits", "--refresh"]);

    // Then
    assert_eq!(questions(), "asked\n");
    std::fs::write(world.path("go"), "").unwrap();
    world.until("the answer is there", || world.kw("", &["limits"]).contains("Codex  5h 12%"));
}

#[test]
fn given_user_who_has_just_asked_for_the_limits_when_asking_again_then_no_agent_is_asked() {
    // Given
    let world = World::new();
    world.tool("codex", CODEX);
    std::fs::create_dir_all(world.path(".codex")).unwrap();
    std::fs::write(world.path(".codex/auth.json"), "{}").unwrap();

    // When
    let first = world.kw("", &["limits", "--refresh"]);
    let refusal = world.refusal("", &["limits", "--refresh"]);

    // Then
    assert!(first.contains("Codex  5h 12%"), "{first}");
    assert!(refusal.contains("asked just now; ask again in "), "{refusal}");
    assert_eq!(std::fs::read_to_string(world.path("questions")).unwrap(), "asked\n");
}

/// Tells its usage like Grok 2.
const GROK: &str = r#"#!/bin/sh
case "$*" in
"usage --help") echo "Usage: grok usage [OPTIONS] [SESSION_ID]"; echo "  --json" ;;
"usage --json") echo '{"status":"ok","plan":"Super","period":"weekly","usedPercent":68.31}' ;;
esac
"#;

#[test]
fn given_grok_that_does_not_run_when_the_user_asks_for_the_limits_then_its_own_are_told_and_kept() {
    // Given
    let world = World::new();
    world.tool("grok", GROK);

    // When
    let asked = world.kw("", &["limits", "--refresh"]);
    let later = world.kw("", &["limits"]);

    // Then
    assert!(asked.contains("Grok (Super)  week 68%"), "{asked}");
    assert!(later.contains("Grok (Super)  week 68%"), "{later}");
}
