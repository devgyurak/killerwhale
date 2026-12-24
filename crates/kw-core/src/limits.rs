//! How much of their plan's usage the agents have left. Read from what the agents themselves report.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::AgentKind;
use crate::project::Millis;

const SESSION_MINUTES: u32 = 300;
const WEEK_MINUTES: u32 = 10_080;
/// Reports of the same window differ slightly in when it resets.
const SAME_RESET: Millis = 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitWindow {
    pub minutes: u32,
    /// 0 to 100.
    pub used_percent: u8,
    pub resets_at: Option<Millis>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub kind: AgentKind,
    /// Shortest first.
    pub windows: Vec<LimitWindow>,
    pub plan: Option<String>,
    pub updated: Millis,
}

impl LimitWindow {
    pub fn label(&self) -> String {
        match self.minutes {
            WEEK_MINUTES => "week".into(),
            minutes if minutes % 1440 == 0 => format!("{}d", minutes / 1440),
            minutes if minutes % 60 == 0 => format!("{}h", minutes / 60),
            minutes => format!("{minutes}m"),
        }
    }

    /// How long until it is empty again, such as `2d 1h`. In whole hours, except shortly before.
    pub fn left(&self, now: Millis) -> Option<String> {
        let minutes = self.resets_at?.saturating_sub(now) / 60_000;
        let (days, hours) = (minutes / 1440, minutes / 60 % 24);
        Some(match (days, hours) {
            (0, 0 | 1) => format!("{minutes}m"),
            (0, hours) => format!("{hours}h"),
            (days, 0) => format!("{days}d"),
            (days, hours) => format!("{days}d {hours}h"),
        })
    }

    fn read(value: &Value, minutes: u32, percent: &str, reset: &str) -> Option<Self> {
        let used = value.get(percent)?.as_f64().filter(|used| used.is_finite())?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=100")]
        let used_percent = used.clamp(0.0, 100.0).round() as u8;
        let seconds = value.get(reset).and_then(Value::as_u64);
        // Seconds, except where an agent already gives milliseconds.
        let resets_at = seconds.map(|at| if at > 10_000_000_000 { at } else { at * 1000 });
        Some(Self { minutes, used_percent, resets_at })
    }
}

impl Limits {
    /// From the JSON Claude Code gives its status line. None when it has no plan limits, as with an API key.
    pub fn from_claude_status(status: &Value, now: Millis) -> Option<Self> {
        let limits = status.get("rate_limits")?;
        let window =
            |name: &str, minutes| LimitWindow::read(limits.get(name)?, minutes, "used_percentage", "resets_at");
        let windows: Vec<_> =
            [window("five_hour", SESSION_MINUTES), window("seven_day", WEEK_MINUTES)].into_iter().flatten().collect();
        (!windows.is_empty()).then_some(Self { kind: AgentKind::Claude, windows, plan: None, updated: now })
    }

    /// From the answer of `codex app-server` to `account/rateLimits/read`.
    pub fn from_codex(answer: &Value, now: Millis) -> Option<Self> {
        let limits = answer.get("rateLimits")?;
        let window = |name: &str, default| {
            let value = limits.get(name)?;
            let minutes = value.get("windowDurationMins").and_then(Value::as_u64);
            let minutes = minutes.and_then(|m| u32::try_from(m).ok()).filter(|m| *m > 0).unwrap_or(default);
            LimitWindow::read(value, minutes, "usedPercent", "resetsAt")
        };
        let mut windows: Vec<_> =
            [window("primary", SESSION_MINUTES), window("secondary", WEEK_MINUTES)].into_iter().flatten().collect();
        windows.sort_by_key(|window| window.minutes);
        let plan = limits.get("planType").and_then(Value::as_str).filter(|plan| *plan != "unknown");
        (!windows.is_empty()).then(|| Self {
            kind: AgentKind::Codex,
            windows,
            plan: plan.map(str::to_owned),
            updated: now,
        })
    }

    /// Combines with a newer report. Several sessions report, and an idle one repeats what it saw long ago.
    pub fn merge(&mut self, newer: Self) -> bool {
        let before = self.windows.clone();
        for window in newer.windows {
            let Some(own) = self.windows.iter_mut().find(|own| own.minutes == window.minutes) else {
                self.windows.push(window);
                continue;
            };
            let stale = match (own.resets_at, window.resets_at) {
                (Some(own_reset), Some(reset)) if reset.abs_diff(own_reset) <= SAME_RESET => {
                    window.used_percent < own.used_percent
                }
                (Some(own_reset), Some(reset)) => reset < own_reset,
                _ => false,
            };
            if !stale {
                *own = window;
            }
        }
        self.windows.sort_by_key(|window| window.minutes);
        self.plan = newer.plan.or(self.plan.take());
        self.updated = newer.updated;
        before != self.windows
    }

    /// Windows as of `now`: one that has reset since the report is empty again.
    pub fn current(&self, now: Millis) -> Vec<LimitWindow> {
        let refresh = |window: &LimitWindow| match window.resets_at {
            Some(at) if at <= now => LimitWindow { used_percent: 0, resets_at: None, ..window.clone() },
            _ => window.clone(),
        };
        self.windows.iter().map(refresh).collect()
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    fn claude(five_hour: u8, resets_at: u64, now: Millis) -> Limits {
        let status = json!({"rate_limits": {"five_hour": {"used_percentage": five_hour, "resets_at": resets_at}}});
        Limits::from_claude_status(&status, now).unwrap()
    }

    #[test]
    fn given_claude_status_when_reading_then_both_windows_are_known() {
        // Given
        let status = json!({"rate_limits": {
            "seven_day": {"used_percentage": 41.6, "resets_at": 1_800_000_000},
            "five_hour": {"used_percentage": 140, "resets_at": 1_799_000_000}
        }});

        // When
        let limits = Limits::from_claude_status(&status, 5).unwrap();

        // Then
        let used: Vec<_> = limits.windows.iter().map(|w| (w.label(), w.used_percent, w.resets_at)).collect();
        assert_eq!(
            used,
            [("5h".to_owned(), 100, Some(1_799_000_000_000)), ("week".to_owned(), 42, Some(1_800_000_000_000))]
        );
    }

    #[test]
    fn given_codex_answer_when_reading_then_windows_are_told_apart_by_length() {
        // Given
        let answer = json!({"rateLimits": {
            "primary": {"usedPercent": 12, "windowDurationMins": 10080, "resetsAt": 1_800_000_000},
            "secondary": {"usedPercent": 30, "windowDurationMins": 300, "resetsAt": null},
            "planType": "pro"
        }});

        // When
        let limits = Limits::from_codex(&answer, 5).unwrap();

        // Then
        assert_eq!(
            limits.windows.iter().map(|w| (w.minutes, w.used_percent)).collect::<Vec<_>>(),
            [(300, 30), (10080, 12)]
        );
        assert_eq!(limits.plan.as_deref(), Some("pro"));
    }

    #[test]
    fn given_no_plan_limits_when_reading_then_there_is_nothing_to_show() {
        // Given
        let empty = json!({"model": {"id": "x"}});

        // When
        let results = [Limits::from_claude_status(&empty, 1), Limits::from_codex(&empty, 1)];

        // Then
        assert_eq!(results, [None, None]);
    }

    #[test]
    fn given_idle_session_repeating_old_numbers_when_merging_then_newer_ones_stay() {
        // Given
        let mut limits = claude(50, 2_000_000, 1);

        // When
        limits.merge(claude(20, 2_000_010, 2));
        limits.merge(claude(90, 1_900_000, 3));
        let kept = limits.windows[0].used_percent;
        limits.merge(claude(3, 2_018_000, 4));

        // Then
        assert_eq!((kept, limits.windows[0].used_percent), (50, 3));
    }

    #[test]
    fn given_window_that_has_reset_when_showing_then_it_is_empty() {
        // Given
        let limits = claude(80, 2_000, 1);

        // When
        let shown = [limits.current(1_999_999), limits.current(2_000_000)].map(|w| w[0].used_percent);

        // Then
        assert_eq!(shown, [80, 0]);
    }

    #[rstest]
    #[case::over(0, "0m")]
    #[case::soon(119, "119m")]
    #[case::hours(23 * 60 + 59, "23h")]
    #[case::one_day(24 * 60, "1d")]
    #[case::days_and_hours(49 * 60 + 30, "2d 1h")]
    #[case::whole_week(7 * 24 * 60 - 1, "6d 23h")]
    fn given_time_until_a_reset_when_showing_it_then_long_ones_have_days(#[case] minutes: u64, #[case] expected: &str) {
        // Given
        let window = LimitWindow { minutes: 10_080, used_percent: 50, resets_at: Some(1_000_000 + minutes * 60_000) };

        // When
        let left = window.left(1_000_000);

        // Then
        assert_eq!(left.as_deref(), Some(expected));
    }
}
