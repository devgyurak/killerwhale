//! The computer stays awake while agents work, and only then.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::io::{Error, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use kw_app::awake::{Wakefulness, is_at_work};
use kw_app::ports::{Hold, Power};
use kw_core::agent::Agent;
use kw_core::awake::{Awake, AwakeMode};
use kw_core::project::Millis;
use rstest::rstest;
use serde_json::{Value, json};

#[derive(Default)]
struct FakePower {
    is_broken: AtomicBool,
    tries: AtomicUsize,
    held: Arc<AtomicUsize>,
    /// Somebody has ended it.
    is_lost: Arc<AtomicBool>,
}

struct FakeHold(Arc<AtomicUsize>, Arc<AtomicBool>);

impl Hold for FakeHold {
    fn is_held(&mut self) -> bool {
        !self.1.load(Ordering::SeqCst)
    }
}

impl Drop for FakeHold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Power for FakePower {
    fn hold(&self) -> Result<Box<dyn Hold>> {
        self.tries.fetch_add(1, Ordering::SeqCst);
        if self.is_broken.load(Ordering::SeqCst) {
            return Err(Error::other("no such program"));
        }
        self.held.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeHold(self.held.clone(), self.is_lost.clone())))
    }
}

fn opened(mode: AwakeMode) -> (Wakefulness, Arc<FakePower>) {
    let power = Arc::new(FakePower::default());
    let awake = Wakefulness::new(power.clone());
    awake.set(mode);
    (awake, power)
}

fn held(power: &FakePower) -> usize {
    power.held.load(Ordering::SeqCst)
}

/// Looks every second. Returns after how many of them it was tried again.
fn tries(awake: &Wakefulness, power: &FakePower, from: Instant, seconds: u64) -> Vec<u64> {
    let mut all = Vec::new();
    for second in 0..seconds {
        let before = power.tries.load(Ordering::SeqCst);
        awake.follow(true, from + Duration::from_secs(second));
        if power.tries.load(Ordering::SeqCst) > before {
            all.push(second);
        }
    }
    all
}

#[rstest]
#[case::off(AwakeMode::Off, true, 0)]
#[case::at_work(AwakeMode::Agents, true, 1)]
#[case::at_rest(AwakeMode::Agents, false, 0)]
#[case::always(AwakeMode::Always, false, 1)]
fn given_mode_when_looking_twice_then_the_computer_is_kept_awake_once_or_not_at_all(
    #[case] mode: AwakeMode,
    #[case] is_working: bool,
    #[case] expected: usize,
) {
    // Given
    let (awake, power) = opened(mode);

    // When
    let changes = [(); 3].map(|()| awake.follow(is_working, Instant::now()));

    // Then
    // It is sure only when the program is still there at the second look.
    assert_eq!((held(&power), changes), (expected, [false, expected == 1, false]));
    assert_eq!(awake.state(), Awake { mode, is_held: expected == 1 });
}

#[test]
fn given_program_that_ends_at_once_when_looking_then_nobody_is_told_that_the_computer_stays_awake() {
    // Given
    let (awake, power) = opened(AwakeMode::Always);
    power.is_lost.store(true, Ordering::SeqCst);

    // When
    let start = Instant::now();
    let changes = [0, 2, 32, 34].map(|second| awake.follow(true, start + Duration::from_secs(second)));

    // Then
    assert_eq!((changes, awake.state().is_held), ([false; 4], false));
}

const HOUR: Millis = 60 * 60 * 1000;

#[rstest]
#[case::at_work(json!("se_1"), "working", false, 0, true)]
#[case::working_for_too_long(json!("se_1"), "working", false, 2 * HOUR, false)]
#[case::background_recent(json!("se_1"), "background", false, HOUR, true)]
#[case::background_for_too_long(json!("se_1"), "background", false, 2 * HOUR, false)]
#[case::silent_for_long(json!("se_1"), "unknown", true, HOUR, true)]
#[case::silent_for_too_long(json!("se_1"), "unknown", true, 2 * HOUR, false)]
#[case::never_heard(json!("se_1"), "unknown", false, 0, false)]
#[case::at_rest(json!("se_1"), "idle", false, 0, false)]
#[case::of_another_application(Value::Null, "working", false, 0, false)]
fn given_agent_when_asking_whether_it_works_then_long_silence_counts_and_other_applications_do_not(
    #[case] session: Value,
    #[case] activity: &str,
    #[case] was_working: bool,
    #[case] silent: Millis,
    #[case] expected: bool,
) {
    // Given
    let heard = 1_000_000;
    let agent: Agent = serde_json::from_value(json!({
        "id": "ag_1", "kind": "claude", "session": session, "workspace": null, "cwd": "/code", "conversation": null,
        "pid": 1, "task": null, "started_at": 1, "ended_at": null, "crew": [],
        "status": {"activity": activity, "source": "hook", "since": heard, "seen": true, "updated": heard,
            "was_working": was_working},
    }))
    .unwrap();

    // When
    let is_working = is_at_work(&agent, heard + silent);

    // Then
    assert_eq!(is_working, expected);
}

#[test]
fn given_working_agent_with_working_title_when_silent_for_long_then_it_stays_awake() {
    // Given
    let heard = 1_000_000;
    let agent: Agent = serde_json::from_value(json!({
        "id": "ag_1", "kind": "claude", "session": "se_1", "workspace": null, "cwd": "/code", "conversation": null,
        "pid": 1, "task": null, "started_at": 1, "ended_at": null, "crew": [],
        "status": {"activity": "working", "source": "title", "since": heard, "seen": true, "updated": heard,
            "title_worked": true, "title_rested": null},
    }))
    .unwrap();

    // When
    let is_working = is_at_work(&agent, heard + 3 * HOUR);

    // Then
    assert!(is_working);
}

#[test]
fn given_finished_agent_with_background_doubt_when_recent_then_it_stays_awake() {
    // Given
    let heard = 1_000_000;
    let agent: Agent = serde_json::from_value(json!({
        "id": "ag_1", "kind": "claude", "session": "se_1", "workspace": null, "cwd": "/code", "conversation": null,
        "pid": 1, "task": null, "started_at": 1, "ended_at": null, "crew": [],
        "status": {"activity": {"done": "interrupted"}, "source": "hook", "since": heard, "seen": true,
            "updated": heard, "background_maybe": true},
    }))
    .unwrap();

    // When
    let recent = is_at_work(&agent, heard + HOUR);
    let stale = is_at_work(&agent, heard + 2 * HOUR);

    // Then
    assert!(recent);
    assert!(!stale);
}

#[test]
fn given_agent_that_has_finished_when_time_passes_then_the_computer_may_sleep_a_moment_later() {
    // Given
    let (awake, power) = opened(AwakeMode::Agents);
    let start = Instant::now();
    awake.follow(true, start);

    // When
    awake.follow(false, start + Duration::from_secs(59));
    let soon = held(&power);
    awake.follow(false, start + Duration::from_secs(60));

    // Then
    assert_eq!((soon, held(&power)), (1, 0));
}

#[test]
fn given_computer_that_is_kept_awake_when_switching_it_off_then_it_may_sleep() {
    // Given
    let (awake, power) = opened(AwakeMode::Agents);
    awake.follow(true, Instant::now());
    awake.follow(true, Instant::now());

    // When
    awake.set(AwakeMode::Off);
    let has_changed = awake.follow(true, Instant::now());

    // Then
    assert_eq!((has_changed, held(&power)), (true, 0));
}

#[test]
fn given_system_that_refuses_when_agents_go_on_then_it_is_tried_less_and_less_often() {
    // Given
    let (awake, power) = opened(AwakeMode::Agents);
    power.is_broken.store(true, Ordering::SeqCst);

    // When
    let all = tries(&awake, &power, Instant::now(), 1000);

    // Then
    assert_eq!(all, [0, 30, 90, 210, 450, 930]);
}

#[test]
fn given_system_that_has_refused_when_the_user_asks_again_then_nobody_waits_for_the_next_try() {
    // Given
    let (awake, power) = opened(AwakeMode::Always);
    power.is_broken.store(true, Ordering::SeqCst);
    let start = Instant::now();
    tries(&awake, &power, start, 40);

    // When
    awake.set(AwakeMode::Always);
    let same = tries(&awake, &power, start + Duration::from_secs(40), 1);
    awake.hurry();
    let asked = tries(&awake, &power, start + Duration::from_secs(41), 1);

    // Then
    assert_eq!((same, asked), (vec![], vec![0]));
}

#[test]
fn given_hold_that_somebody_has_ended_when_looking_then_it_is_taken_again_after_a_while() {
    // Given
    let (awake, power) = opened(AwakeMode::Agents);
    let start = Instant::now();
    awake.follow(true, start);
    awake.follow(true, start);
    power.is_lost.store(true, Ordering::SeqCst);
    awake.follow(true, start);
    let meanwhile = held(&power);
    power.is_lost.store(false, Ordering::SeqCst);

    // When
    let again = tries(&awake, &power, start, 40);

    // Then
    assert_eq!((meanwhile, held(&power), again), (0, 1, vec![30]));
}
