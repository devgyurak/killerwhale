//! How the daemon gets along with the process that reads windows, whatever that one does.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use kw_app::ports::ComputerUse as _;
use kw_core::computer::{Act, Answer, Ask, Code, Look, Refusal, Target};
use kw_desktop::Helper;
use rstest::rstest;

const LONG: Duration = Duration::from_secs(30);

struct Setup {
    folder: tempfile::TempDir,
    program: PathBuf,
}

/// A shell script takes the part of the process.
fn setup(script: &str) -> Setup {
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("fake");
    let text = format!("#!/bin/sh\necho started >> '{}/log'\n{script}\n", folder.path().display());
    // Another program writes it. Linux runs no file that is open for writing, and a process that another test starts
    // right now would have ours open for a moment.
    let write = r#"printf %s "$1" > "$2" && chmod 700 "$2""#;
    let written = Command::new("/bin/sh").args(["-c", write, "sh", &text]).arg(&program).status().unwrap();
    assert!(written.success());
    Setup { folder, program }
}

impl Setup {
    fn helper(&self, patience: Duration) -> Helper {
        Helper::with_patience(self.program.clone(), self.folder.path().join("pictures"), patience)
    }

    fn starts(&self) -> usize {
        std::fs::read_to_string(self.folder.path().join("log")).unwrap_or_default().lines().count()
    }
}

/// Whether a process ends in time. One that nobody has waited for yet still has its number.
fn ends(pid: &str) -> bool {
    let is_there = || Command::new("/bin/kill").args(["-0", pid.trim()]).output().unwrap().status.success();
    let until = Instant::now() + LONG;
    while is_there() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    !is_there()
}

fn act() -> Ask {
    let target = Target { app: "Notes".to_owned(), window: None };
    Ask::Act { target, act: Act::Paste { text: "x".to_owned() }, look: Look::default() }
}

#[test]
fn given_process_that_answers_when_asked_twice_then_it_was_started_once() {
    // Given
    let s = setup(r#"while read -r line; do echo '{"Ok":{"apps":[]}}'; done"#);
    let helper = s.helper(LONG);

    // When
    let answers = [helper.ask("a", &Ask::Apps), helper.ask("b", &Ask::Apps)];

    // Then
    assert_eq!(answers, [Ok(Answer::Apps(vec![])), Ok(Answer::Apps(vec![]))]);
    assert_eq!(s.starts(), 1);
}

#[rstest]
#[case::reading(Ask::Apps, false)]
#[case::acting(act(), true)]
fn given_process_that_hangs_when_asked_then_it_is_ended_and_the_answer_says_what_may_have_happened(
    #[case] ask: Ask,
    #[case] expected: bool,
) {
    // Given
    let s = setup(r#"echo $$ > "$1.pid"; exec sleep 600"#);
    let helper = s.helper(Duration::from_secs(2));
    let before = Instant::now();

    // When
    let refusal = helper.ask("a", &ask).unwrap_err();

    // Then
    assert_eq!((refusal.code, refusal.may_have_happened), (Code::ActionTimeout, expected));
    assert!(before.elapsed() < LONG);
    let pid = std::fs::read_to_string(s.folder.path().join("pictures.pid")).unwrap();
    assert!(ends(&pid));
}

#[test]
fn given_process_that_waits_for_another_when_it_is_ended_then_the_other_one_ends_as_well() {
    // Given
    let s = setup(r#"sleep 600 & echo $! > "$1.pid"; wait"#);
    let helper = s.helper(Duration::from_secs(2));

    // When
    helper.ask("a", &Ask::Apps).unwrap_err();

    // Then
    assert!(ends(&std::fs::read_to_string(s.folder.path().join("pictures.pid")).unwrap()));
}

#[test]
fn given_process_that_ended_when_asked_again_then_a_new_one_answers() {
    // Given
    let s = setup(r#"read -r line; test -e "$1" && echo '{"Ok":{"apps":[]}}'; mkdir "$1""#);
    let helper = s.helper(LONG);

    // When
    let first = helper.ask("a", &Ask::Apps);
    let second = helper.ask("a", &Ask::Apps);

    // Then
    assert_eq!(first.unwrap_err().code, Code::AccessibilityError);
    assert_eq!(second, Ok(Answer::Apps(vec![])));
}

#[test]
fn given_refusal_and_nonsense_when_asked_then_both_are_told_as_refusals() {
    // Given
    let refused = r#"{"Err":{"code":"app_not_found","message":"no"}}"#;
    let s = setup(&format!("read -r line; echo '{refused}'; read -r line; echo nonsense"));
    let helper = s.helper(LONG);

    // When
    let answers = [helper.ask("a", &Ask::Apps), helper.ask("a", &Ask::Apps)];

    // Then
    let codes = answers.map(|answer| answer.unwrap_err().code);
    assert_eq!(codes, [Code::AppNotFound, Code::AccessibilityError]);
}

#[test]
fn given_no_such_program_when_asked_then_it_is_named() {
    // Given
    let helper = Helper::new(PathBuf::from("/nowhere/kw-computer"), PathBuf::from("/nowhere/pictures"));
    // When
    let refusal: Refusal = helper.ask("a", &Ask::Capabilities).unwrap_err();
    // Then
    assert_eq!(refusal.code, Code::UnsupportedCapability);
    assert!(refusal.message.contains("/nowhere/kw-computer"), "{refusal}");
}
