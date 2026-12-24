//! The computer stays awake while agents work, and only then.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]
#![allow(dead_code, reason = "shared fakes")]

mod support;

use std::io::{Error, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use kw_app::awake::Wakefulness;
use kw_app::ports::{Hold, Power};
use kw_core::awake::{Awake, AwakeMode};
use rstest::rstest;
use support::MemoryStore;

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
    let awake = Wakefulness::open(Arc::new(MemoryStore::default()), power.clone());
    awake.set(mode).unwrap();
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
    let changes = [awake.follow(is_working, Instant::now()), awake.follow(is_working, Instant::now())];

    // Then
    assert_eq!((held(&power), changes), (expected, [expected == 1, false]));
    assert_eq!(awake.state(), Awake { mode, is_held: expected == 1 });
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
fn given_computer_that_is_kept_awake_when_switching_it_off_then_it_may_sleep_also_after_a_restart() {
    // Given
    let store = Arc::new(MemoryStore::default());
    let power = Arc::new(FakePower::default());
    let awake = Wakefulness::open(store.clone(), power.clone());
    awake.follow(true, Instant::now());

    // When
    awake.set(AwakeMode::Off).unwrap();
    let has_changed = awake.follow(true, Instant::now());

    // Then
    assert_eq!((has_changed, held(&power)), (true, 0));
    assert_eq!(Wakefulness::open(store, power).state().mode, AwakeMode::Off);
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
fn given_hold_that_somebody_has_ended_when_looking_then_it_is_taken_again_after_a_while() {
    // Given
    let (awake, power) = opened(AwakeMode::Agents);
    let start = Instant::now();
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
