//! What an agent is doing, how we know, and how reports of different reliability combine.

use serde::{Deserialize, Serialize};

use crate::project::Millis;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Need {
    Permission,
    Question,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Interrupted,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    /// It runs, and nothing has told us what it is doing.
    Unknown,
    /// Waiting for a first prompt.
    Idle,
    Working,
    NeedsYou(Need),
    Done(Outcome),
}

/// Where a report came from, the least reliable first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The program was found running.
    Process,
    /// The terminal title.
    Title,
    /// A status report of the program through the terminal (OSC 7501).
    Program,
    /// The agent's own hooks.
    Hook,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Started,
    NewTurn,
    Working,
    NeedsYou(Need),
    /// `background` work goes on after the answer.
    Finished {
        outcome: Outcome,
        background: bool,
    },
    ChildWorking,
    ChildFinished {
        background: bool,
    },
    /// It is not working. Whether it finished something depends on what it did before.
    Resting,
    Ended,
}

/// How long a better source must be silent before a lesser one is believed instead. Orca: `hook-precedence.ts`.
const YIELD: Millis = 120_000;
/// Hooks do not report every interruption. A title that rests this long after the last hook does.
const SETTLE: Millis = 3_000;
/// A title may show the last frame of its spinner after a question was asked.
const LATE_FRAME: Millis = 1_000;
/// Nobody can say what an agent does that has been silent for so long. Orca: `AGENT_STATUS_STALE_AFTER_MS`.
const STALE: Millis = 30 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub activity: Activity,
    pub source: Source,
    /// When the current activity began.
    pub since: Millis,
    /// Last report, also when nothing changed. Tells the user how old the information is.
    pub updated: Millis,
    /// The user has looked at the result.
    pub seen: bool,
    /// The turn is over but background work goes on.
    #[serde(default)]
    pub background: bool,
    /// Outcome to show once the background work ends.
    #[serde(default)]
    pending: Option<Outcome>,
    /// The title showed work in this turn, and has rested since then.
    #[serde(default)]
    title_worked: bool,
    #[serde(default)]
    title_rested: Option<Millis>,
    /// The user pressed a key that interrupts or closes a question, and nothing was reported since.
    #[serde(default)]
    escaped: Option<Millis>,
    /// Its hooks have reported before, so they would have told about a question.
    #[serde(default)]
    pub hooked: bool,
}

impl Status {
    pub fn found(now: Millis) -> Self {
        Self {
            activity: Activity::Unknown,
            source: Source::Process,
            since: now,
            updated: now,
            seen: true,
            background: false,
            pending: None,
            title_worked: false,
            title_rested: None,
            escaped: None,
            hooked: false,
        }
    }

    pub fn is_unseen(&self) -> bool {
        matches!(self.activity, Activity::Done(_)) && !self.seen
    }

    fn enter(&mut self, activity: Activity, now: Millis) {
        if self.activity != activity {
            self.since = now;
            self.seen = !matches!(activity, Activity::Done(_));
        }
        self.activity = activity;
        if activity != Activity::Working {
            (self.background, self.pending) = (false, None);
        }
    }

    fn finish(&mut self, outcome: Outcome, background: bool, now: Millis) {
        if background {
            self.enter(Activity::Working, now);
            (self.background, self.pending) = (true, Some(outcome));
        } else {
            self.enter(Activity::Done(outcome), now);
        }
    }

    fn rest(&mut self, now: Millis) {
        match self.activity {
            Activity::Unknown => self.enter(Activity::Idle, now),
            Activity::Working | Activity::NeedsYou(_) => self.finish(Outcome::Completed, false, now),
            Activity::Idle | Activity::Done(_) => {}
        }
    }

    /// Takes in a report. True when something visible changed.
    pub fn apply(&mut self, signal: Signal, source: Source, now: Millis) -> bool {
        let before = (self.activity, self.background, self.seen);
        let was_resting = self.title_rested.is_some();
        self.hooked |= source == Source::Hook;
        if source == Source::Title {
            let working = signal == Signal::Working;
            self.title_worked |= working;
            self.title_rested = if working { None } else { self.title_rested.or(Some(now)) };
        }
        if source < self.source && now.saturating_sub(self.updated) < YIELD {
            // It rested while it asked. Work means that the user has answered, which hooks tell only after the work.
            let answered = matches!(self.activity, Activity::NeedsYou(_))
                && signal == Signal::Working
                && was_resting
                && now.saturating_sub(self.since) >= LATE_FRAME;
            if answered {
                self.escaped = None;
                self.enter(Activity::Working, now);
                return true;
            }
            return self.settle(now, true);
        }
        if source < self.source
            && signal == Signal::Resting
            && matches!(self.activity, Activity::Idle | Activity::Done(_))
        {
            // Nothing new, so the better source still stands.
            return false;
        }
        self.escaped = None;
        self.source = source;
        self.updated = now;
        match signal {
            Signal::Started => {
                self.enter(Activity::Idle, now);
            }
            Signal::NewTurn => {
                (self.background, self.pending) = (false, None);
                (self.title_worked, self.title_rested) = (false, None);
                self.enter(Activity::Working, now);
            }
            Signal::Working => {
                (self.background, self.pending) = (false, None);
                self.enter(Activity::Working, now);
            }
            Signal::NeedsYou(need) => self.enter(Activity::NeedsYou(need), now),
            Signal::Finished { outcome, background } => self.finish(outcome, background, now),
            // Children work inside a turn and may outlive it. They never open a new one.
            Signal::ChildWorking => {
                if matches!(self.activity, Activity::NeedsYou(_)) {
                    self.enter(Activity::Working, now);
                }
            }
            Signal::ChildFinished { background } => {
                if let (false, Some(outcome)) = (background, self.pending) {
                    self.finish(outcome, false, now);
                }
            }
            Signal::Resting => self.rest(now),
            Signal::Ended => {}
        }
        before != (self.activity, self.background, self.seen)
    }

    /// The user pressed Escape or Ctrl-C in the terminal of the agent. Not every agent reports what that ended.
    pub fn interrupt(&mut self, now: Millis) {
        self.escaped = Some(now);
    }

    /// Ends what ended without a report. Call it now and then. `is_ours`: we see its terminal, so a question stays until
    /// it is answered there, however long that takes.
    pub fn settle(&mut self, now: Millis, is_ours: bool) -> bool {
        let long_ago = |at: Millis| now.saturating_sub(at) >= SETTLE;
        let rested = self.title_worked && self.title_rested.is_some_and(long_ago);
        let shows_work = self.title_worked && self.title_rested.is_none();
        let escaped = self.escaped.is_some_and(long_ago);
        let is_over = match self.activity {
            Activity::Working => !self.background && (rested || (escaped && !shows_work)),
            Activity::NeedsYou(_) => escaped,
            _ => false,
        };
        if is_over && long_ago(self.updated) {
            self.escaped = None;
            self.enter(Activity::Done(Outcome::Interrupted), now);
            return true;
        }
        let is_stale = match self.activity {
            Activity::Working => !shows_work,
            Activity::NeedsYou(_) => !is_ours,
            _ => false,
        };
        if is_stale && now.saturating_sub(self.updated.max(self.since)) >= STALE {
            self.enter(Activity::Unknown, now);
            return true;
        }
        false
    }

    /// The user looked at it.
    pub fn see(&mut self) -> bool {
        !std::mem::replace(&mut self.seen, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DONE: Signal = Signal::Finished { outcome: Outcome::Completed, background: false };
    const DONE_BUT_BUSY: Signal = Signal::Finished { outcome: Outcome::Completed, background: true };

    /// Status after reports given as (time, source, signal).
    fn after(reports: &[(Millis, Source, Signal)]) -> Status {
        let mut status = Status::found(0);
        for (now, source, signal) in reports {
            status.apply(*signal, *source, *now);
        }
        status
    }

    #[test]
    fn given_finished_turn_when_the_user_looks_then_it_no_longer_asks_for_attention() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (9, Source::Hook, DONE)]);
        let unseen = status.is_unseen();

        // When
        let changed = status.see();

        // Then
        assert!(unseen && changed && !status.is_unseen());
        assert_eq!((status.activity, status.since), (Activity::Done(Outcome::Completed), 9));
    }

    #[test]
    fn given_background_work_when_the_turn_stops_then_it_is_done_only_after_the_last_child() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        status.apply(Signal::ChildWorking, Source::Hook, 3);
        status.apply(Signal::ChildFinished { background: true }, Source::Hook, 4);
        let still = status.activity;
        status.apply(Signal::ChildFinished { background: false }, Source::Hook, 5);

        // Then
        assert_eq!(still, Activity::Working);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_child_activity_after_the_end_when_applied_then_the_turn_stays_finished() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE)]);

        // When
        let changed = status.apply(Signal::ChildWorking, Source::Hook, 3);

        // Then
        assert!(!changed);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_hooks_when_the_title_disagrees_then_hooks_win_until_they_are_silent_for_long() {
        // Given
        let permission = Signal::NeedsYou(Need::Permission);
        let mut status = after(&[(0, Source::Hook, permission)]);

        // When
        status.apply(Signal::Working, Source::Title, 1_000);
        let soon = status.activity;
        status.apply(Signal::Working, Source::Title, 121_000);

        // Then
        assert_eq!(soon, Activity::NeedsYou(Need::Permission));
        assert_eq!((status.activity, status.source), (Activity::Working, Source::Title));
    }

    #[test]
    fn given_finished_turn_when_the_title_rests_much_later_then_the_hooks_are_still_the_source() {
        // Given
        let mut status = Status::found(0);
        status.apply(Signal::Finished { outcome: Outcome::Completed, background: false }, Source::Hook, 0);

        // When
        let changed = status.apply(Signal::Resting, Source::Title, YIELD * 2);

        // Then
        assert_eq!((changed, status.source, status.updated), (false, Source::Hook, 0));
    }

    #[test]
    fn given_interrupt_without_a_hook_when_the_title_rests_then_the_turn_ends() {
        // Given
        let mut status = after(&[
            (0, Source::Hook, Signal::NewTurn),
            (100, Source::Title, Signal::Working),
            (5_000, Source::Title, Signal::Resting),
        ]);

        // When
        let early = status.settle(6_000, true);
        let later = status.settle(8_000, true);

        // Then
        assert_eq!((early, later), (false, true));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[test]
    fn given_title_that_never_showed_work_when_settling_then_the_turn_goes_on() {
        // Given
        let mut status = after(&[(0, Source::Hook, Signal::NewTurn), (10, Source::Title, Signal::Resting)]);

        // When
        let settled = status.settle(60_000, true);

        // Then
        assert!(!settled);
        assert_eq!(status.activity, Activity::Working);
    }

    #[test]
    fn given_only_titles_when_an_agent_works_and_rests_then_it_is_idle_first_and_done_later() {
        // Given
        let mut status = after(&[(1, Source::Title, Signal::Resting)]);
        let first = status.activity;

        // When
        status.apply(Signal::Working, Source::Title, 2);
        status.apply(Signal::Resting, Source::Title, 3);

        // Then
        assert_eq!((first, status.activity), (Activity::Idle, Activity::Done(Outcome::Completed)));
    }

    const ASKS: Signal = Signal::NeedsYou(Need::Permission);

    #[test]
    fn given_question_when_the_title_works_again_after_a_rest_then_it_was_answered() {
        // Given
        let mut status = after(&[
            (0, Source::Hook, Signal::NewTurn),
            (100, Source::Title, Signal::Working),
            (5_000, Source::Hook, ASKS),
            (5_100, Source::Title, Signal::Resting),
        ]);

        // When
        status.apply(Signal::Working, Source::Title, 5_200);
        let late_frame = status.activity;
        status.apply(Signal::Resting, Source::Title, 5_300);
        status.apply(Signal::Working, Source::Title, 9_000);

        // Then
        assert_eq!((late_frame, status.activity), (Activity::NeedsYou(Need::Permission), Activity::Working));
    }

    #[test]
    fn given_question_when_the_user_closes_it_and_nothing_follows_then_the_turn_was_interrupted() {
        // Given
        let mut closed = after(&[(0, Source::Hook, Signal::NewTurn), (5_000, Source::Hook, ASKS)]);
        let mut goes_on = closed.clone();
        closed.interrupt(9_000);
        goes_on.interrupt(9_000);
        goes_on.apply(ASKS, Source::Hook, 9_500);

        // When
        let settled = [closed.settle(11_000, true), closed.settle(12_000, true), goes_on.settle(60_000, true)];

        // Then
        assert_eq!(settled, [false, true, false]);
        assert_eq!(closed.activity, Activity::Done(Outcome::Interrupted));
        assert_eq!(goes_on.activity, Activity::NeedsYou(Need::Permission));
    }

    #[test]
    fn given_working_agent_when_escape_only_closes_a_menu_then_its_title_keeps_it_working() {
        // Given
        let mut shown = after(&[(0, Source::Hook, Signal::NewTurn), (100, Source::Title, Signal::Working)]);
        let mut without_title = after(&[(0, Source::Hook, Signal::NewTurn)]);
        shown.interrupt(10_000);
        without_title.interrupt(10_000);

        // When
        let settled = (shown.settle(20_000, true), without_title.settle(20_000, true));

        // Then
        assert_eq!(settled, (false, true));
        assert_eq!(shown.activity, Activity::Working);
    }

    #[test]
    fn given_agent_that_is_silent_for_long_when_settling_then_only_what_we_can_still_see_is_claimed() {
        // Given
        let half_an_hour = 30 * 60 * 1000;
        let mut working = after(&[(0, Source::Hook, Signal::NewTurn)]);
        let mut asks_here = after(&[(0, Source::Hook, ASKS)]);
        let mut asks_elsewhere = asks_here.clone();

        // When
        let early = working.settle(half_an_hour - 1, true);
        let late = [working.settle(half_an_hour, true), asks_here.settle(half_an_hour, true)];
        asks_elsewhere.settle(half_an_hour, false);

        // Then
        assert_eq!((early, late), (false, [true, false]));
        assert_eq!((working.activity, asks_elsewhere.activity), (Activity::Unknown, Activity::Unknown));
        assert_eq!(asks_here.activity, Activity::NeedsYou(Need::Permission));
    }
}
