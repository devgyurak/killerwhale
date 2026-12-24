//! Programs that keep the computer awake. The tests use others, which do nothing.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::path::Path;
use std::time::{Duration, Instant};

use kw_app::ports::Power;
use kw_host::SystemPower;

fn waits_for(what: impl Fn() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(20);
    while !what() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    what()
}

/// Writes down that it has begun, and that its input has ended.
fn program(dir: &Path) -> SystemPower {
    let script = format!("cd '{}' && echo $1 > begun && cat && echo > ended", dir.display());
    SystemPower::new(&["/bin/sh", "-c", &format!("({script})"), "sh", "{pid}"])
}

#[test]
fn given_program_that_keeps_the_computer_awake_when_letting_go_then_it_and_what_it_runs_end() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let mut hold = program(dir.path()).hold().unwrap();
    let begun = waits_for(|| std::fs::read_to_string(dir.path().join("begun")).is_ok_and(|text| text.ends_with('\n')));
    let is_held = hold.is_held();

    // When
    drop(hold);

    // Then
    assert_eq!((begun, is_held), (true, true));
    let pid = std::fs::read_to_string(dir.path().join("begun")).unwrap();
    assert_eq!(pid.trim(), std::process::id().to_string());
    assert!(waits_for(|| dir.path().join("ended").exists()));
}

#[test]
fn given_program_that_ends_at_once_or_is_missing_when_holding_then_that_is_noticed() {
    // Given
    let ends = SystemPower::new(&["/bin/sh", "-c", "exit 1"]);
    let missing = SystemPower::new(&["/nowhere/caffeinate"]);

    // When
    let mut hold = ends.hold().unwrap();

    // Then
    let hold = std::cell::RefCell::new(&mut hold);
    assert!(waits_for(|| !hold.borrow_mut().is_held()));
    assert!(missing.hold().is_err());
}
