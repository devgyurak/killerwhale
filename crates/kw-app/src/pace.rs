//! Whose turn it is to be looked at.

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

/// A look rests this many times as long as it took.
const REST: u32 = 20;

/// All looks together use only a small part of the computer, however many there are to look at.
pub struct Pace<T> {
    /// Shortest time between two looks at the same one.
    pause: Duration,
    looked: HashMap<T, Instant>,
    rests_until: Option<Instant>,
}

impl<T: Clone + Eq + Hash> Pace<T> {
    pub fn new(pause: Duration) -> Self {
        Self { pause, looked: HashMap::new(), rests_until: None }
    }

    /// The one nobody has looked at for the longest time.
    pub fn next(&self, all: Vec<T>, now: Instant) -> Option<T> {
        if self.rests_until.is_some_and(|until| now < until) {
            return None;
        }
        let looked = |one: &T| self.looked.get(one).copied();
        let is_due = |one: &T| looked(one).is_none_or(|at| now.saturating_duration_since(at) >= self.pause);
        all.into_iter().filter(is_due).min_by_key(looked)
    }

    pub fn looked(&mut self, one: &T, took: Duration, now: Instant) {
        self.looked.insert(one.clone(), now);
        self.rests_until = Some(now + took * REST);
    }

    pub fn keep(&mut self, is_known: impl Fn(&T) -> bool) {
        self.looked.retain(|one, _| is_known(one));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_several_to_look_at_when_time_passes_then_all_have_their_turn_and_the_computer_a_rest() {
        // Given
        let start = Instant::now();
        let after = |seconds: u64| start + Duration::from_secs(seconds);
        let mut pace = Pace::new(Duration::from_secs(15));

        // When
        pace.looked(&"a", Duration::from_secs(2), start);
        let too_soon = pace.next(vec!["a", "b"], after(39));
        let second = pace.next(vec!["a", "b"], after(40));
        pace.looked(&"b", Duration::from_millis(100), after(40));
        let third = pace.next(vec!["a", "b"], after(42));
        pace.looked(&"a", Duration::from_millis(100), after(42));
        let nobody = pace.next(vec!["a", "b"], after(54));

        // Then
        assert_eq!([too_soon, second, third, nobody], [None, Some("b"), Some("a"), None]);
    }
}
