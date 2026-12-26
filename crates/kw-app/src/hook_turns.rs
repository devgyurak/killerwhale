//! When agents get our hooks without having been asked about it.

use std::collections::BTreeSet;

use kw_core::agent::AgentKind;
use kw_core::project::Millis;

/// How long nothing is tried after it did not work, for the first time and at most. Each time a shell may be started.
const FIRST_WAIT: Millis = 2 * 60_000;
const LONGEST_WAIT: Millis = 60 * 60_000;

#[derive(Debug, Default)]
pub struct HookTurns {
    /// Agents that ran and were looked at. None before the installed ones were.
    given: Option<BTreeSet<AgentKind>>,
    /// Since when it does not work, and how long to wait.
    failed: Option<(Millis, Millis)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Round {
    pub running: Vec<AgentKind>,
    /// Then all that are installed get them, too.
    pub is_first: bool,
}

impl HookTurns {
    /// Whoever gets a round does it, and calls `end`.
    pub fn begin(
        &mut self,
        is_wanted: bool,
        running: impl IntoIterator<Item = AgentKind>,
        now: Millis,
    ) -> Option<Round> {
        if !is_wanted {
            // All get them again when that changes.
            *self = Self::default();
            return None;
        }
        // The clock may have been set back.
        if self.failed.is_some_and(|(at, wait)| now.abs_diff(at) < wait) {
            return None;
        }
        let is_first = self.given.is_none();
        let is_new = |kind: &AgentKind| self.given.as_ref().is_none_or(|given| !given.contains(kind));
        let running: Vec<_> = running.into_iter().filter(is_new).collect();
        (is_first || !running.is_empty()).then_some(Round { running, is_first })
    }

    /// Returns whether [`Self::is_working`] has changed.
    pub fn end(&mut self, round: Round, is_done: bool, now: Millis) -> bool {
        let was_working = self.is_working();
        if is_done {
            self.failed = None;
            self.given.get_or_insert_default().extend(round.running);
        } else {
            let wait = self.failed.map_or(FIRST_WAIT, |(_, wait)| (wait * 2).min(LONGEST_WAIT));
            self.failed = Some((now, wait));
        }
        was_working != self.is_working()
    }

    pub fn is_working(&self) -> bool {
        self.failed.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: AgentKind = AgentKind::Claude;
    const CODEX: AgentKind = AgentKind::Codex;

    fn round(running: &[AgentKind], is_first: bool) -> Option<Round> {
        Some(Round { running: running.to_vec(), is_first })
    }

    /// Everybody had their turn while Claude Code ran.
    fn settled() -> HookTurns {
        let mut turns = HookTurns::default();
        turns.end(Round { running: vec![CLAUDE], is_first: true }, true, 0);
        turns
    }

    #[test]
    fn given_agents_that_had_their_turn_when_another_one_runs_then_only_that_one_gets_hooks() {
        // Given
        let mut turns = HookTurns::default();
        let first = turns.begin(true, vec![CLAUDE], 0);
        turns.end(Round { running: vec![CLAUDE], is_first: true }, true, 0);

        // When
        let later = [turns.begin(true, vec![CLAUDE], 1), turns.begin(true, vec![CLAUDE, CODEX], 2)];

        // Then
        assert_eq!((first, later), (round(&[CLAUDE], true), [None, round(&[CODEX], false)]));
    }

    #[test]
    fn given_hooks_that_are_not_wanted_when_they_are_later_then_all_get_them_and_none_before() {
        // Given
        let mut turns = settled();

        // When
        let unwanted = turns.begin(false, vec![CLAUDE, CODEX], 1);
        let wanted = turns.begin(true, vec![CLAUDE], 2);

        // Then
        assert_eq!((unwanted, wanted), (None, round(&[CLAUDE], true)));
    }

    #[test]
    fn given_round_that_failed_when_time_passes_then_it_is_tried_again_less_and_less_often() {
        // Given
        let mut turns = HookTurns::default();
        let failed = |turns: &mut HookTurns, now| turns.end(Round { running: vec![], is_first: true }, false, now);
        let has_changed = [failed(&mut turns, 0), failed(&mut turns, 120_000)];

        // When
        let tries = [359_999, 360_000].map(|now| turns.begin(true, vec![], now));

        // Then
        assert_eq!((has_changed, tries), ([true, false], [None, round(&[], true)]));
        assert!(!turns.is_working());
    }
}
