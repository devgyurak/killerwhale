//! The real program with a real daemon, in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use kw_app::api::{Caller, StreamEvent};
use kw_core::id::SessionId;
use kw_ipc::{Client, Endpoint, TerminalMessage, TerminalStream};

struct World {
    dir: tempfile::TempDir,
}

fn isolated(command: &mut Command, home: &Path) {
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env("SHELL", "/bin/sh")
        .env("KILLERWHALE_HOME", home.join("kw"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null");
}

impl World {
    /// A home with one monorepo in it.
    fn new() -> Self {
        let world = Self { dir: tempfile::tempdir().unwrap() };
        let app = world.path("app/packages/web");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("main.ts"), "one\n").unwrap();
        let commands: [&[&str]; 3] = [
            &["init", "-q", "-b", "main"],
            &["add", "-A"],
            &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "init"],
        ];
        for args in commands {
            let mut git = Command::new("git");
            isolated(&mut git, &world.path(""));
            assert!(git.current_dir(world.path("app")).args(args).status().unwrap().success());
        }
        world
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(relative)
    }

    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kw"));
        isolated(&mut command, &self.path(""));
        command.current_dir(dir).args(args);
        command
    }

    fn run(&self, dir: &str, args: &[&str]) -> Output {
        self.command(&self.path(dir), args).output().unwrap()
    }

    /// Standard output of a command that must succeed.
    fn kw(&self, dir: &str, args: &[&str]) -> String {
        let out = self.run(dir, args);
        assert!(out.status.success(), "kw {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn refusal(&self, dir: &str, args: &[&str]) -> String {
        let out = self.run(dir, args);
        assert!(!out.status.success(), "kw {args:?} succeeded");
        String::from_utf8(out.stderr).unwrap()
    }

    /// Id at the start of the printed line.
    fn id(&self, dir: &str, args: &[&str]) -> String {
        self.kw(dir, args).split_whitespace().next().unwrap().to_owned()
    }

    fn until_shown(&self, terminal: &str, text: &str) {
        let until = Instant::now() + Duration::from_secs(20);
        while !self.kw("", &["terminal", "read", terminal]).contains(text) {
            assert!(Instant::now() < until, "{terminal} never showed {text}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn client(&self) -> Client {
        Client::connect(&Endpoint::new(self.path("kw")), Caller { session: None, cwd: None }).unwrap()
    }

    fn daemon_pid(&self) -> i32 {
        let text = self.kw("", &["daemon", "status"]);
        text.rsplit(' ').next().unwrap().parse().unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.command(&self.path(""), &["daemon", "stop", "--force"]).output();
    }
}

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
    assert!(String::from_utf8_lossy(&answer).contains(r#""protocol":1"#));
    assert!(world.kw("", &["daemon", "status"]).starts_with("running"));
}

#[test]
fn given_unreadable_request_when_received_then_it_is_refused_and_the_connection_stays_usable() {
    // Given
    let world = World::new();
    world.kw("", &["daemon", "start"]);
    let mut socket = UnixStream::connect(Endpoint::new(world.path("kw")).socket()).unwrap();
    receive(&mut socket);
    send(&mut socket, br#"{"protocol":1,"caller":{"session":null,"cwd":null}}"#);

    // When
    send(&mut socket, br#"{"do":"no_such_thing"}"#);
    let refused = receive(&mut socket);
    send(&mut socket, br#"{"do":"ping"}"#);
    let pong = receive(&mut socket);

    // Then
    assert!(refused.contains("unreadable request"), "{refused}");
    assert!(pong.contains("pid"), "{pong}");
}

#[test]
fn given_worktree_created_by_an_agent_when_starting_a_terminal_in_its_subfolder_then_it_belongs_there() {
    // Given
    let world = World::new();
    world.kw("app", &["project", "add"]);
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    let added = git.current_dir(world.path("app")).args(["worktree", "add", "-q", ".claude/worktrees/task"]).status();

    // When
    let current = world.kw("app/.claude/worktrees/task/packages/web", &["worktree", "current"]);

    // Then
    assert!(added.unwrap().success());
    assert!(current.contains(".claude/worktrees/task"), "{current}");
}
