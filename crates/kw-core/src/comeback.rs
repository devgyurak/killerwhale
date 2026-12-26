//! Agents that a usage limit has stopped, and when they go on.

use serde::{Deserialize, Serialize};

use crate::agent::{Activity, Agent, Outcome};
use crate::id::AgentId;
use crate::limits::Limits;
use crate::project::Millis;

/// Providers round what is used.
const FULL: u8 = 99;
/// Clocks differ, and the provider may be a little late.
const GRACE: Millis = 60_000;
/// The computer stays awake for somebody who goes on this soon. A week would be too long.
const SOON: Millis = 6 * 60 * 60 * 1000;
/// How long it stays awake for one that should have gone on, but asks something or has a draft on its line.
const LATE: Millis = 10 * 60 * 1000;
/// Said to an agent whose limit is over. It begins like every line that comes from us.
pub const GO_ON: &str = "[killerwhale] The usage limit has been reset. Continue with what you were doing.";

/// An agent that goes on by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comeback {
    pub agent: AgentId,
    pub at: Millis,
    /// Why it was not told when the time had come. It is tried again.
    pub trouble: Option<String>,
}

impl Comeback {
    /// Does it have to find the computer awake?
    pub fn keeps_awake(&self, now: Millis) -> bool {
        self.at < now.saturating_add(SOON) && now < self.at.saturating_add(LATE)
    }
}

/// Since when a usage limit keeps it from working. None when anything has happened after that.
pub fn stopped_since(agent: &Agent) -> Option<Millis> {
    let is_stopped = agent.is_alive() && agent.status.activity == Activity::Done(Outcome::Failed);
    agent.limited.filter(|since| is_stopped && *since == agent.status.since)
}

/// When an agent that was stopped at `since` can go on. None when no limit is known to be used up: a provider that is only
/// busy says the same.
pub fn time_of(limits: &Limits, since: Millis) -> Option<Millis> {
    let is_full = |is_of_model: bool| {
        let full = limits.windows.iter().filter(move |window| window.used_percent >= FULL);
        full.filter(move |window| window.model.is_some() == is_of_model).filter_map(|window| window.resets_at)
    };
    // The limit of a model stops only those that use it, and which one an agent uses is not known.
    let end = is_full(false).filter(|at| *at > since).max().or_else(|| is_full(true).filter(|at| *at > since).max())?;
    Some(end + GRACE)
}

/// Is there something on the screen that Enter would choose from? Agents ask in such lists whether to buy more usage.
pub fn shows_choice(screen: &str) -> bool {
    const SIGNS: &[&str] = &["esc to cancel", "enter to confirm", "enter to select", "stop and wait for limit"];
    let screen = screen.to_lowercase();
    SIGNS.iter().any(|sign| screen.contains(sign))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    #[rstest]
    #[case::far_away(0, false)]
    #[case::this_night(5, true)]
    #[case::just_now(10, true)]
    #[case::cannot_go_on(11, false)]
    fn given_agent_that_goes_on_after_ten_hours_when_time_passes_then_the_computer_waits_awake_only_around_that(
        #[case] hours: Millis,
        #[case] expected: bool,
    ) {
        // Given
        let hour = 3_600_000;
        let comeback =
            Comeback { agent: AgentId::new("ag_1"), at: 10 * hour, trouble: Some("it asks something".into()) };

        // When
        let is_awake = comeback.keeps_awake(hours * hour);

        // Then
        assert_eq!(is_awake, expected);
    }

    fn limits(windows: &[(u8, Option<Millis>, Option<&str>)]) -> Limits {
        let window = |(used, resets_at, model): &(u8, Option<Millis>, Option<&str>)| json!({"minutes": 300, "used_percent": used, "resets_at": resets_at, "model": model});
        let windows: Vec<_> = windows.iter().map(window).collect();
        serde_json::from_value(json!({"kind": "claude", "windows": windows, "plan": null, "updated": 0})).unwrap()
    }

    #[rstest]
    #[case::session(&[(100, Some(900), None), (40, Some(5000), None)], Some(60_900))]
    #[case::session_and_week(&[(100, Some(900), None), (100, Some(5000), None)], Some(65_000))]
    #[case::one_model(&[(60, Some(900), None), (100, Some(5000), Some("Fable"))], Some(65_000))]
    #[case::model_may_be_another(&[(100, Some(900), None), (100, Some(5000), Some("Fable"))], Some(60_900))]
    #[case::provider_is_busy(&[(60, Some(900), None)], None)]
    #[case::was_over_before(&[(100, Some(50), None)], None)]
    #[case::nobody_knows_when(&[(100, None, None)], None)]
    fn given_limits_of_a_plan_when_an_agent_was_stopped_then_it_goes_on_after_the_last_that_is_used_up(
        #[case] windows: &[(u8, Option<Millis>, Option<&str>)],
        #[case] expected: Option<Millis>,
    ) {
        // Given
        let limits = limits(windows);

        // When
        let at = time_of(&limits, 100);

        // Then
        assert_eq!(at, expected);
    }

    #[rstest]
    #[case::menu("What do you want to do?\n > 1. Stop and wait for limit to reset\n   2. Add funds", true)]
    #[case::any_list("  1. Yes\n  Enter to confirm \u{b7} Esc to cancel", true)]
    #[case::notice("You've hit your session limit \u{b7} resets 3pm\n\n> ", false)]
    fn given_screen_of_an_agent_when_it_asks_with_a_list_then_nothing_must_be_typed(
        #[case] screen: &str,
        #[case] expected: bool,
    ) {
        // Given
        let screen = screen.to_owned();

        // When
        let is_choice = shows_choice(&screen);

        // Then
        assert_eq!(is_choice, expected);
    }
}
