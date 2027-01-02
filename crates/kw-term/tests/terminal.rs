//! Real programs on real pseudo-terminals.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use kw_app::ports::{
    Attachment, Delivered, Delivery, Terminal, TerminalError, TerminalEvent, TerminalNotice, TerminalSpec, Terminals,
};
use kw_core::agent::{Need, Signal};
use kw_core::session::GridSize;
use kw_term::PtyTerminals;

/// A computer that is busy with something else needs long for the largest output.
const PATIENCE: Duration = Duration::from_secs(60);

fn spec(script: &str) -> TerminalSpec {
    TerminalSpec {
        command: ["/bin/sh", "-c", script].map(str::to_owned).to_vec(),
        cwd: std::env::temp_dir(),
        env: vec![],
        size: GridSize { cols: 80, rows: 24 },
        previous: None,
    }
}

fn start(script: &str) -> (Arc<dyn Terminal>, Receiver<TerminalNotice>) {
    let (sender, notices) = mpsc::channel();
    let terminal = PtyTerminals.spawn(&spec(script), Box::new(move |notice| drop(sender.send(notice)))).unwrap();
    (terminal, notices)
}

fn exit_code(notices: &Receiver<TerminalNotice>) -> Option<i32> {
    let until = Instant::now() + PATIENCE;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if let TerminalNotice::Exited { code, .. } = notices.recv_timeout(left).expect("the program did not end") {
            return code;
        }
    }
}

fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let until = Instant::now() + PATIENCE;
    while !condition() {
        assert!(Instant::now() < until, "timed out waiting: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn shows(terminal: &dyn Terminal, text: &str) {
    eventually(text, || terminal.text().unwrap().contains(text));
}

/// What a client that follows an attachment to the end has on its screen.
fn replay(attachment: &Attachment) -> String {
    let mut copy = kw_term::decode(&attachment.snapshot).unwrap();
    for event in &attachment.events {
        if let TerminalEvent::Output(bytes) = event {
            copy.vt_write(&bytes);
        }
    }
    let text = libghostty_vt::fmt::Formatter::new(&copy).unwrap().format_alloc(None).unwrap().to_vec();
    String::from_utf8(text).unwrap()
}

fn alive(pid_file: &Path) -> bool {
    let pid = std::fs::read_to_string(pid_file).unwrap();
    let state = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().unwrap();
    let state = String::from_utf8(state.stdout).unwrap();
    !state.trim().is_empty() && !state.starts_with('Z')
}

#[test]
fn given_program_that_fails_when_it_ends_then_exit_code_is_reported() {
    // Given
    let (_terminal, notices) = start("exit 7");

    // When
    let code = exit_code(&notices);

    // Then
    assert_eq!(code, Some(7));
}

#[test]
fn given_typed_line_when_writing_then_program_receives_it() {
    // Given
    let (terminal, notices) = start("read -r line; echo \"got <$line>\"; read -r end");

    // When
    terminal.write("한글 input\r".as_bytes()).unwrap();

    // Then
    shows(&*terminal, "got <한글 input>");
    terminal.write(b"\r").unwrap();
    assert_eq!(exit_code(&notices), Some(0));
}

#[test]
fn given_new_size_when_resizing_then_program_is_told() {
    // Given
    let (terminal, _notices) = start("trap 'stty size' WINCH; echo ready; while :; do sleep 0.05; done");
    shows(&*terminal, "ready");

    // When
    terminal.resize(GridSize { cols: 100, rows: 30 }).unwrap();

    // Then
    shows(&*terminal, "30 100");
}

#[test]
fn given_output_in_progress_when_attaching_then_nothing_is_missing_or_repeated() {
    // Given
    let count = "while [ $i -lt $end ]; do echo \"line $i\"; i=$((i+1)); done";
    let script = format!("stty -echo; i=0; end=60; {count}; read -r go; end=3000; {count}; read -r go");
    let (terminal, notices) = start(&script);
    shows(&*terminal, "line 59");
    terminal.write(b"\r").unwrap();

    // When
    let attachment = terminal.attach().unwrap();
    terminal.write(b"\r").unwrap();
    let seen = replay(&attachment);

    // Then
    assert_eq!(exit_code(&notices), Some(0));
    let expected: Vec<_> = (0..3000).map(|i| format!("line {i}")).collect();
    assert_eq!(seen.lines().collect::<Vec<_>>(), expected);
}

#[test]
fn given_client_that_stops_reading_when_output_floods_then_only_that_client_is_cut_off() {
    // Given
    let (terminal, notices) = start("read -r go; head -c 60000000 /dev/zero | tr '\\0' x; echo; echo finished");
    let stuck = terminal.attach().unwrap();

    // When
    terminal.write(b"\r").unwrap();
    let code = exit_code(&notices);

    // Then
    assert_eq!(code, Some(0));
    assert!(!stuck.events.iter().any(|event| matches!(event, TerminalEvent::Exited(_))));
}

#[test]
fn given_program_that_ignores_input_when_flooding_it_then_writer_is_refused_and_screen_still_answers() {
    // Given
    let (terminal, _notices) = start("stty raw -echo; echo ready; sleep 600");
    shows(&*terminal, "ready");
    let chunk = vec![b'x'; 1 << 20];

    // When
    let refused = (0..20).find_map(|_| terminal.write(&chunk).err());

    // Then
    assert!(matches!(refused, Some(TerminalError::InputFull)));
    assert!(terminal.text().unwrap().contains("ready"));
}

struct Always;

impl Delivery for Always {
    fn allowed(&self) -> bool {
        true
    }
}

struct Once(AtomicBool);

impl Delivery for Once {
    fn allowed(&self) -> bool {
        !self.0.swap(true, Ordering::SeqCst)
    }
}

#[test]
fn given_guard_that_refuses_after_first_chunk_when_writing_bracketed_paste_then_program_gets_closed_prefix() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("got");
    let script =
        format!("stty raw -echo; echo ready; sleep 0.3; dd bs=1 of={} 2>/dev/null", quoted(out.to_str().unwrap()));
    let (terminal, _notices) = start(&script);
    shows(&*terminal, "ready");
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"\x1b[200~");
    bytes.extend(std::iter::repeat_n(b'x', 200_000));
    bytes.extend_from_slice(b"\x1b[201~");
    let delivery: Arc<dyn Delivery> = Arc::new(Once(AtomicBool::new(false)));

    // When
    let receipt = terminal.write_guarded(&bytes, delivery).unwrap();
    let outcome = receipt.wait(Duration::from_secs(10)).unwrap().unwrap();
    terminal.write(b"AFTER").unwrap();
    eventually("the closing marker and later input reach the program", || {
        std::fs::read(&out).is_ok_and(|got| got.ends_with(b"\x1b[201~AFTER"))
    });
    let got = std::fs::read(&out).unwrap();

    // Then
    assert_eq!(outcome, Delivered::Partial);
    assert!(got.starts_with(b"\x1b[200~"));
    let before_close = &got[..got.len() - 6 - 5];
    assert!(bytes.starts_with(before_close));
    assert_eq!(&got[before_close.len()..], b"\x1b[201~AFTER");
    assert!(got.len() < bytes.len());
}

/// The program takes nothing until it is told to, and what was typed before fills what the system holds for it.
#[test]
fn given_guarded_paste_behind_other_input_when_taking_it_back_then_the_program_never_gets_it() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let (go, out) = (dir.path().join("go"), dir.path().join("got"));
    let (go_name, out_name) = (quoted(go.to_str().unwrap()), quoted(out.to_str().unwrap()));
    let script = format!("stty raw -echo; echo ready; while [ ! -f {go_name} ]; do sleep 0.05; done; cat > {out_name}");
    let (terminal, _notices) = start(&script);
    shows(&*terminal, "ready");
    terminal.write(&[b'x'; 200_000]).unwrap();
    let delivery: Arc<dyn Delivery> = Arc::new(Always);

    // When
    let receipt = terminal.write_guarded(b"\x1b[200~note\x1b[201~", delivery).unwrap();
    let was_in_time = receipt.cancel();
    std::fs::write(&go, b"").unwrap();
    terminal.write(b"AFTER").unwrap();

    // Then
    assert!(was_in_time);
    eventually("the later input reaches the program", || {
        std::fs::read(&out).is_ok_and(|got| got.len() == 200_005 && got.ends_with(b"xxAFTER"))
    });
}

/// Counts how often the writer asked, which it does before each piece.
#[derive(Default)]
struct Counted(AtomicUsize);

impl Delivery for Counted {
    fn allowed(&self) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst);
        true
    }
}

/// A program that reads only once the file `go` is there, and then all of it into `got`.
fn late_reader(dir: &Path) -> Arc<dyn Terminal> {
    let (go, out) = (quoted(dir.join("go").to_str().unwrap()), quoted(dir.join("got").to_str().unwrap()));
    let script = format!("stty raw -echo; echo ready; while [ ! -f {go} ]; do sleep 0.05; done; cat > {out}");
    let (terminal, _notices) = start(&script);
    shows(&*terminal, "ready");
    terminal
}

#[test]
fn given_guarded_paste_whose_first_byte_does_not_fit_when_taking_it_back_then_the_program_never_gets_it() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let terminal = late_reader(dir.path());
    let typed = (0..).take_while(|_| terminal.press(b'x').is_ok()).count();
    let delivery = Arc::new(Counted::default());
    let receipt = terminal.write_guarded(b"\x1b[200~note\x1b[201~", delivery.clone()).unwrap();
    eventually("the writer tries", || delivery.0.load(Ordering::SeqCst) > 0);

    // When
    let outcome = receipt.wait(Duration::from_millis(300));
    let was_in_time = receipt.cancel();
    std::fs::write(dir.path().join("go"), b"").unwrap();
    terminal.write(b"AFTER").unwrap();

    // Then
    assert!(outcome.is_none());
    assert!(was_in_time);
    eventually("the later input reaches the program", || {
        std::fs::read(dir.path().join("got")).is_ok_and(|got| got.len() == typed + 5 && got.ends_with(b"xAFTER"))
    });
}

#[test]
fn given_guarded_paste_that_was_written_in_part_when_taking_it_back_then_it_says_so_and_the_paste_is_closed() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let terminal = late_reader(dir.path());
    let bytes = [b"\x1b[200~".as_slice(), &[b'x'; 200_000], b"\x1b[201~"].concat();
    let delivery = Arc::new(Counted::default());
    let receipt = terminal.write_guarded(&bytes, delivery.clone()).unwrap();
    eventually("the writer goes on after the first piece", || delivery.0.load(Ordering::SeqCst) > 1);

    // When
    let was_in_time = receipt.cancel();
    std::fs::write(dir.path().join("go"), b"").unwrap();
    let outcome = receipt.wait(PATIENCE).unwrap().unwrap();
    terminal.write(b"AFTER").unwrap();

    // Then
    assert!(!was_in_time);
    assert_eq!(outcome, Delivered::Partial);
    eventually("the closing marker and later input reach the program", || {
        std::fs::read(dir.path().join("got")).is_ok_and(|got| got.ends_with(b"x\x1b[201~AFTER"))
    });
    assert!(std::fs::read(dir.path().join("got")).unwrap().len() < bytes.len());
}

#[test]
fn given_program_that_reads_when_pressing_a_key_then_it_has_it() {
    // Given
    let (terminal, _notices) =
        start("stty raw -echo; echo ready; dd bs=1 count=1 2>/dev/null; echo ' read'; sleep 600");
    shows(&*terminal, "ready");

    // When
    terminal.press(b'k').unwrap();

    // Then
    shows(&*terminal, "k read");
}

#[test]
fn given_program_that_has_not_read_what_came_before_when_pressing_a_key_then_it_is_refused_and_does_not_wait() {
    // Given
    let (terminal, _notices) = start("stty raw -echo; echo ready; sleep 600");
    shows(&*terminal, "ready");
    terminal.write(&vec![b'x'; 1 << 20]).unwrap();

    // When
    let pressed = terminal.press(b'\r');

    // Then
    assert!(matches!(pressed, Err(TerminalError::InputFull)));
}

fn quoted(script: &str) -> String {
    format!("'{}'", script.replace('\'', r"'\''"))
}

#[test]
fn given_program_that_ignores_hangup_when_terminating_then_it_is_killed() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let (terminal, notices) =
        start(&format!("trap '' HUP TERM; echo $$ > {}; echo ready; while :; do sleep 1; done", pid_file.display()));
    shows(&*terminal, "ready");

    // When
    terminal.terminate();

    // Then
    assert_eq!(exit_code(&notices), None);
    assert!(!alive(&pid_file));
}

#[test]
fn given_foreground_job_that_outlives_the_shell_when_terminating_then_it_is_killed_too() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let job = format!("trap \"\" HUP; echo \\$\\$ > {}; echo ready; while :; do sleep 1; done", pid_file.display());
    let (terminal, _notices) = start(&format!("set -m; sh -c \"{}\"", job.replace('"', "'")));
    shows(&*terminal, "ready");

    // When
    terminal.terminate();
    kw_term::wait_for_terminations(PATIENCE);

    // Then
    eventually("job ends", || !alive(&pid_file));
}

#[test]
fn given_background_job_in_its_own_group_when_terminating_then_it_ends_too() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let (terminal, _notices) =
        start(&format!("set -m; sleep 600 & echo $! > {}; echo ready; wait", pid_file.display()));
    shows(&*terminal, "ready");

    // When
    terminal.terminate();
    kw_term::wait_for_terminations(PATIENCE);

    // Then
    eventually("job ends", || !alive(&pid_file));
}

#[test]
fn given_job_started_during_the_hangup_when_terminating_then_it_ends_too() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let late =
        format!("set -m; sh -c 'trap \"\" HUP; while :; do sleep 1; done' & echo $! > {}; exit", pid_file.display());
    let (terminal, _notices) = start(&format!("trap {} HUP; echo ready; while :; do sleep 0.1; done", quoted(&late)));
    shows(&*terminal, "ready");

    // When
    terminal.terminate();
    kw_term::wait_for_terminations(PATIENCE);

    // Then
    assert!(pid_file.exists());
    eventually("job ends", || !alive(&pid_file));
}

#[test]
fn given_folder_report_with_control_characters_when_received_then_only_the_plain_one_counts() {
    // Given
    let script = r"printf '\033]7;file:///x%%1b]0;evil%%07\007\033]7;file:///w/app\007'; sleep 600";

    // When
    let (_terminal, notices) = start(script);
    let first = notices.iter().find(|notice| matches!(notice, TerminalNotice::Cwd(_)));

    // Then
    assert_eq!(first, Some(TerminalNotice::Cwd("/w/app".into())));
}

#[test]
fn given_many_short_programs_when_they_end_then_no_thread_or_descriptor_is_left() {
    // Given
    let open = || std::fs::read_dir("/dev/fd").unwrap().count();
    let before = open();

    // When
    (0..20).for_each(|_| assert_eq!(exit_code(&start("true").1), Some(0)));

    // Then
    eventually("descriptors are closed", || open() <= before + 2);
}

#[test]
fn given_background_job_holding_the_terminal_when_shell_ends_then_session_still_ends() {
    // Given
    let (_terminal, notices) = start("trap '' HUP; sleep 30 & exit 3");

    // When
    let code = exit_code(&notices);

    // Then
    assert_eq!(code, Some(3));
}

/// Whoever hears about new titles is slow, and with that the screen.
fn start_slowly(script: &str) -> (Arc<dyn Terminal>, Receiver<TerminalNotice>) {
    let (sender, notices) = mpsc::channel();
    let hear = move |notice| {
        if matches!(notice, TerminalNotice::Title(_) | TerminalNotice::TitleAt { .. }) {
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(sender.send(notice));
    };
    (PtyTerminals.spawn(&spec(script), Box::new(hear)).unwrap(), notices)
}

fn last_screen(notice: TerminalNotice) -> Option<Vec<u8>> {
    if let TerminalNotice::Exited { screen, .. } = notice { screen } else { None }
}

#[test]
fn given_screen_that_falls_behind_when_the_program_ends_then_its_last_words_are_not_lost() {
    // Given
    let script = r"i=0; while [ $i -lt 100 ]; do printf '\033]2;%s\007' $i; i=$((i+1)); done; printf 'last words'";
    let (_terminal, notices) = start_slowly(script);

    // When
    let last = notices.iter().find_map(last_screen);

    // Then
    let screen = PtyTerminals.text_of(&last.unwrap()).unwrap();
    assert!(screen.contains("last words"), "{screen}");
}

#[test]
fn given_dropped_handle_when_program_runs_then_it_is_ended() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let (terminal, _notices) = start(&format!("echo $$ > {}; echo ready; sleep 600", pid_file.display()));
    shows(&*terminal, "ready");

    // When
    drop(terminal);

    // Then
    eventually("program ends", || !alive(&pid_file));
}

#[test]
fn given_ended_terminal_when_using_it_then_it_reports_the_end() {
    // Given
    let (terminal, notices) = start("true");
    exit_code(&notices);

    // When
    eventually("attach is refused", || matches!(terminal.attach(), Err(TerminalError::Ended)));
    let written = terminal.write(b"x");

    // Then
    assert!(matches!(written, Err(TerminalError::Ended)));
}

#[test]
fn given_missing_folder_or_program_when_spawning_then_reason_names_it() {
    // Given
    let no_folder = TerminalSpec { cwd: "/nonexistent/folder".into(), ..spec("true") };
    let no_program = TerminalSpec { command: vec!["/nonexistent/program".into()], ..spec("true") };

    // When
    let errors = [no_folder, no_program].map(|s| PtyTerminals.spawn(&s, Box::new(drop)).err().unwrap().to_string());

    // Then
    assert!(errors[0].contains("/nonexistent/folder"), "{}", errors[0]);
    assert!(errors[1].contains("/nonexistent/program"), "{}", errors[1]);
}

#[test]
fn given_program_when_it_runs_and_ends_then_its_leader_is_known_only_while_it_runs() {
    // Given
    let (terminal, notices) = start("echo pid $$; read -r go");
    shows(&*terminal, "pid");

    // When
    let leader = terminal.leader();
    terminal.write(b"\r").unwrap();
    exit_code(&notices);

    // Then
    assert_eq!(terminal.leader(), None);
    assert!(leader.is_some_and(|pid| pid > 1));
}

fn title_at(notice: TerminalNotice) -> (String, bool, Option<u32>, u64) {
    match notice {
        TerminalNotice::TitleAt { title, foreground, stable, at, .. } => (title, stable, foreground, at),
        other => panic!("unexpected notice: {other:?}"),
    }
}

fn program_signal(notice: TerminalNotice) -> (Signal, bool, bool) {
    match notice {
        TerminalNotice::ProgramAt { signal, foreground, stable, .. } => (signal, foreground.is_some(), stable),
        other => panic!("unexpected notice: {other:?}"),
    }
}

#[test]
fn given_program_that_reports_its_status_when_reading_then_only_reports_about_all_of_it_count() {
    // Given
    let report = |fields: &str| format!("printf '\\033]7501;{fields}\\007'");
    let script = [
        report("state=working"),
        report("state=done:id=tests"),
        report("state=blocked:kind=permission"),
        report("state=clear:id=tests"),
        report("state=clear"),
        // Linux names no group in front once the program has ended.
        "sleep 30".to_owned(),
    ];

    // When
    let (terminal, notices) = start(&script.join("; "));
    let signals: Vec<_> = std::iter::from_fn(|| notices.recv_timeout(PATIENCE).ok()).take(3).collect();
    terminal.terminate();
    kw_term::wait_for_terminations(Duration::from_secs(2));

    // Then
    let read: Vec<_> = signals.into_iter().map(program_signal).collect();
    assert_eq!(
        read,
        [
            (Signal::Working, true, true),
            (Signal::NeedsYou(Need::Permission), true, true),
            (Signal::Withdrawn, true, true),
        ]
    );
}

#[test]
fn given_title_written_by_the_program_when_read_then_its_group_is_the_program() {
    // Given
    let before =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis().try_into().unwrap();
    let (terminal, notices) = start("printf '\\033]2;hello\\007'; sleep 30");

    // When
    let leader = terminal.leader();
    let notice = notices.recv_timeout(PATIENCE).expect("a title notice");
    let after: u64 =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis().try_into().unwrap();
    terminal.terminate();
    kw_term::wait_for_terminations(Duration::from_secs(2));

    // Then
    let (title, stable, foreground, at) = title_at(notice);
    assert_eq!((title.as_str(), stable, foreground), ("hello", true, leader));
    assert!(at >= before && at <= after, "at={at} before={before} after={after}");
}
