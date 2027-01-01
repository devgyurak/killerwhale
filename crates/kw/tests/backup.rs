//! `sr settings`, with the password typed into a terminal.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kw_app::api::{Caller, Request};
use kw_app::backup::BackUp;
use kw_core::backup::Secret;
use kw_core::id::SessionId;
use kw_ipc::{Client, Endpoint};
use support::{World, isolated};

const PASSWORD: &str = "blue otter plays chess";
const MINE: &str = "# mine\ntext_size = 115\nfrom_the_future = 7\n";

/// The side of the window, and that of the program.
fn terminal() -> (File, File) {
    let outer = rustix::pty::openpt(rustix::pty::OpenptFlags::RDWR | rustix::pty::OpenptFlags::NOCTTY).unwrap();
    // A program that keeps it would never hear that this test has ended.
    rustix::io::fcntl_setfd(&outer, rustix::io::FdFlags::CLOEXEC).unwrap();
    rustix::pty::grantpt(&outer).unwrap();
    rustix::pty::unlockpt(&outer).unwrap();
    let name = rustix::pty::ptsname(&outer, Vec::new()).unwrap();
    let inner = File::options().read(true).write(true).open(Path::new(name.to_str().unwrap())).unwrap();
    (File::from(outer), inner)
}

/// Runs `sr` in a terminal and types an answer after each question. Returns all that was to be seen, and whether it went well.
fn type_into(world: &World, args: &[&str], answers: &[(&str, &str)]) -> (String, bool) {
    let (mut outer, inner) = terminal();
    let mut command = world.command(&world.path(""), args);
    let end = |file: &File| Stdio::from(file.try_clone().unwrap());
    command.stdin(end(&inner)).stdout(end(&inner)).stderr(end(&inner)).process_group(0);
    let mut child = command.spawn().unwrap();
    drop((command, inner));
    let (send, seen) = std::sync::mpsc::channel();
    let mut reading = outer.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut buffer = [0; 1024];
        while let Ok(size @ 1..) = reading.read(&mut buffer) {
            send.send(buffer[..size].to_vec()).unwrap();
        }
    });
    let (mut text, mut from) = (String::new(), 0);
    let until = Instant::now() + Duration::from_secs(60);
    for (question, answer) in answers {
        while !text[from..].contains(question) {
            let more = seen.recv_timeout(until.saturating_duration_since(Instant::now()));
            let more = more.unwrap_or_else(|_| panic!("{question} was not asked: {text}"));
            text.push_str(&String::from_utf8_lossy(&more));
        }
        from = text.len();
        outer.write_all(format!("{answer}\r").as_bytes()).unwrap();
    }
    let is_done = child.wait().unwrap().success();
    drop(outer);
    while let Ok(more) = seen.recv_timeout(Duration::from_millis(200)) {
        text.push_str(&String::from_utf8_lossy(&more));
    }
    (text, is_done)
}

fn branches(world: &World) -> String {
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    let out = git.current_dir(world.path("settings.git")).args(["branch", "--list"]).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn world(settings: &str) -> World {
    let world = World::new();
    std::fs::create_dir_all(world.path("kw")).unwrap();
    std::fs::write(world.path("kw/settings.toml"), settings).unwrap();
    world.git("", &["init", "-q", "--bare", "settings.git"]);
    world
}

/// As after Ctrl+S.
#[test]
fn given_terminal_that_shows_nothing_just_now_when_it_is_asked_for_a_password_then_that_does_not_wait() {
    // Given
    let world = world(MINE);
    let (outer, mut inner) = terminal();
    inner.write_all(b"nobody reads this").unwrap();
    let repository = world.path("settings.git").display().to_string();
    let mut command = world.command(&world.path(""), &["settings", "backup", "--to", &repository]);
    command.stdin(inner.try_clone().unwrap()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);

    // When
    let mut child = command.spawn().unwrap();
    let echoes = || rustix::termios::tcgetattr(&inner).unwrap().local_modes.contains(rustix::termios::LocalModes::ECHO);
    world.until("nothing is shown that is typed", || !echoes());
    rustix::process::kill_process(rustix::process::Pid::from_child(&child), rustix::process::Signal::TERM).unwrap();
    let is_done = child.wait().unwrap().success();

    // Then
    assert_eq!((is_done, echoes()), (false, true));
    drop(outer);
}

#[test]
fn given_backup_made_in_a_terminal_when_restoring_it_then_the_file_is_back_and_the_password_was_never_seen() {
    // Given
    let world = world(MINE);
    let repository = world.path("settings.git").display().to_string();
    let backup = ["settings", "backup", "--to", &repository];
    let (made, is_made) =
        type_into(&world, &backup, &[("Password for the backups:", PASSWORD), ("once more:", PASSWORD)]);
    std::fs::write(world.path("kw/settings.toml"), "text_size = 150\n").unwrap();

    // When
    let restore = ["settings", "restore"];
    let (restored, is_restored) =
        type_into(&world, &restore, &[("Password for the backups:", PASSWORD), ("[y/N]", "y")]);

    // Then
    assert!(is_made && is_restored, "{made}\n{restored}");
    assert!(restored.contains("text_size: 150 \u{2192} 115"), "{restored}");
    assert_eq!(std::fs::read_to_string(world.path("kw/settings.toml")).unwrap(), MINE);
    let log = std::fs::read_to_string(world.path("kw/daemon.log")).unwrap();
    assert!(![made, restored, log].iter().any(|text| text.contains("otter")));
}

/// Whether the terminal shows what is typed.
fn has_echo(terminal: &File) -> bool {
    let modes = rustix::termios::tcgetattr(terminal).unwrap().local_modes;
    modes.contains(rustix::termios::LocalModes::ECHO | rustix::termios::LocalModes::ICANON)
}

#[test]
fn given_question_for_the_password_when_somebody_ends_the_program_then_the_terminal_is_as_before() {
    // Given
    let world = world(MINE);
    let repository = world.path("settings.git").display().to_string();
    let (mut outer, inner) = terminal();
    // A terminal that nobody reads from does not change.
    std::thread::spawn(move || std::io::copy(&mut outer, &mut std::io::sink()));
    let mut command = world.command(&world.path(""), &["settings", "backup", "--to", &repository]);
    let end = |file: &File| Stdio::from(file.try_clone().unwrap());
    command.stdin(end(&inner)).stdout(end(&inner)).stderr(end(&inner)).process_group(0);
    let before = has_echo(&inner);
    let mut child = command.spawn().unwrap();
    world.until("the question", || !has_echo(&inner));

    // When
    let pid = rustix::process::Pid::from_child(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let ended = child.wait().unwrap();

    // Then
    assert_eq!((before, has_echo(&inner), ended.signal()), (true, true, Some(15)));
}

#[test]
fn given_two_different_passwords_when_backing_up_for_the_first_time_then_nothing_is_pushed() {
    // Given
    let world = world(MINE);
    let repository = world.path("settings.git").display().to_string();

    // When
    let answers = [("Password for the backups:", PASSWORD), ("once more:", "blue otter plays chests")];
    let (text, is_done) = type_into(&world, &["settings", "backup", "--to", &repository], &answers);

    // Then
    assert!(!is_done && text.contains("nothing was changed"), "{text}");
    assert_eq!(branches(&world), "");
}

#[test]
fn given_no_terminal_when_backing_up_then_the_password_is_not_taken_from_a_pipe() {
    // Given
    let world = world(MINE);
    let repository = world.path("settings.git").display().to_string();

    // When
    let refused = world.refusal("", &["settings", "backup", "--to", &repository]);

    // Then
    assert!(refused.contains("only read from a terminal"), "{refused}");
}

/// Reads until the other side has ended, or for so long that git itself would give up.
fn is_closed_soon(mut stream: std::net::TcpStream) -> bool {
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    std::io::copy(&mut stream, &mut std::io::sink()).is_ok()
}

/// Whoever asks this server first. Not for ever, because the daemon may have refused before it asks.
fn asked_soon(server: &std::net::TcpListener) -> std::net::TcpStream {
    server.set_nonblocking(true).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok((asked, _)) = server.accept() {
            asked.set_nonblocking(false).unwrap();
            return asked;
        }
        assert!(std::time::Instant::now() < until, "nobody has asked the server");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn given_server_that_does_not_answer_when_the_daemon_stops_then_git_ends_with_it() {
    // Given
    let world = world(MINE);
    world.kw("", &["daemon", "start"]);
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let repository = format!("http://{}/settings.git", server.local_addr().unwrap());
    let endpoint = Endpoint::new(world.path("kw"));
    let mut client = Client::connect(&endpoint, Caller { session: None, cwd: None }).unwrap();
    let password = Some(Secret::new(PASSWORD.to_owned()));
    let ask = BackUp { repository: Some(repository), password, ..BackUp::default() };
    // Its answer is lost with the daemon.
    std::thread::spawn(move || drop(client.request(&Request::BackUpSettings(ask))));
    let asked = asked_soon(&server);

    // When
    world.kw("", &["daemon", "stop"]);

    // Then
    assert!(is_closed_soon(asked));
}

/// The way the window goes, which has no command.
#[test]
fn given_terminal_of_an_agent_when_it_asks_for_backups_or_tries_to_restore_then_it_is_refused() {
    // Given
    let world = world(MINE);
    world.tool("claude", "#!/bin/sh\necho ready\nread -r line\n");
    world.kw("app", &["project", "add"]);
    let terminal = world.id("app", &["agent", "start", "claude"]);
    world.until_shown(&terminal, "ready");
    let caller = Caller { session: Some(SessionId::new(terminal)), cwd: None };
    let mut client = Client::connect(&Endpoint::new(world.path("kw")), caller).unwrap();
    let repository = world.path("settings.git").display().to_string();
    let password = Secret::new(PASSWORD.to_owned());
    let requests = [
        Request::ListBackups { repository: Some(repository.clone()), password: password.clone() },
        Request::BackUpSettings(BackUp { repository: Some(repository), password: Some(password), ..BackUp::default() }),
        Request::StopBackups { forgets: true },
        Request::UndoRestore,
    ];

    // When
    let refused = requests.map(|request| client.request(&request).map(|_| ()).unwrap_err().to_string());

    // Then
    let why = "only the user can back up or restore the settings";
    assert_eq!(refused, [why, why, why, why]);
    assert_eq!(branches(&world), "");
}
