//! The real program with a real daemon, in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use rstest::rstest;

use kw_app::api::{Caller, StreamEvent};
use kw_core::id::SessionId;
use kw_ipc::{Client, ClientError, Endpoint, TerminalMessage, TerminalStream};

struct World {
    dir: tempfile::TempDir,
    /// Waits for a line. When this test is killed, which runs no `drop`, it hears the end of it and ends the daemon. Those
    /// that were left behind looked for agents all the time, and slowed down the next run until it was killed, too.
    guard: std::process::Child,
}

const GUARD: &str = r#"read -r line || exec "$0" daemon stop --force"#;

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
        let dir = tempfile::tempdir().unwrap();
        let mut guard = Command::new("/bin/sh");
        isolated(&mut guard, dir.path());
        guard.args(["-c", GUARD, env!("CARGO_BIN_EXE_kw")]).current_dir(dir.path()).process_group(0);
        let guard = guard.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let world = Self { dir, guard };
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

    fn git(&self, dir: &str, args: &[&str]) {
        let mut git = Command::new("git");
        isolated(&mut git, &self.path(""));
        assert!(git.current_dir(self.path(dir)).args(args).status().unwrap().success());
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

    fn until_ended(&self, terminal: &str) {
        let until = Instant::now() + Duration::from_secs(60);
        let is_running = || {
            let state: serde_json::Value = serde_json::from_str(&self.kw("", &["--json", "status"])).unwrap();
            find(&state["sessions"], |s| s["id"] == terminal)["state"].to_string().contains("running")
        };
        while is_running() {
            assert!(Instant::now() < until, "{terminal} never ended");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn until_shown(&self, terminal: &str, text: &str) {
        let until = Instant::now() + Duration::from_secs(60);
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
        let _ = self.guard.stdin.take().map(|mut input| input.write_all(b"done\n"));
        let _ = self.guard.wait();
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
    assert!(String::from_utf8_lossy(&answer).contains(r#""protocol":1"#));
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

#[test]
fn given_daemon_started_by_an_agent_when_git_runs_a_hook_then_the_hook_does_not_see_the_agents_settings() {
    // Given
    let world = World::new();
    let hook = world.path("app/.git/hooks/post-checkout");
    let seen = world.path("seen");
    std::fs::write(&hook, format!("#!/bin/sh\nenv > {}\n", seen.display())).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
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

#[test]
fn given_checkout_hook_that_starts_a_terminal_when_creating_a_worktree_then_both_are_made() {
    // Given
    let world = World::new();
    let project = world.id("app", &["project", "add", "."]);
    let hook = world.path("app/.git/hooks/post-checkout");
    let (program, home) = (env!("CARGO_BIN_EXE_kw"), world.path("kw"));
    let start = format!("KILLERWHALE_HOME='{}' '{program}' terminal create -- sleep 60", home.display());
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\ncd packages/web && {start}\n")).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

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
    send(&mut socket, br#"{"protocol":1,"caller":{"session":null,"cwd":null}}"#);
    send(&mut socket, format!(r#"{{"do":"attach","session":"{id}","size":null}}"#).as_bytes());

    // When
    world.kw("", &["terminal", "send", &id, "--enter", "bye"]);
    let mut everything = Vec::new();
    let ended = socket.read_to_end(&mut everything);

    // Then
    assert!(ended.is_ok(), "{ended:?}");
    assert!(String::from_utf8_lossy(&everything).contains("exited"));
}
