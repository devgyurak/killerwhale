//! How much of their plan's usage the agents have left. Read from what the agents themselves report. Their tokens stay with
//! them.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::AgentKind;
use crate::project::Millis;

const SESSION_MINUTES: u32 = 300;
const WEEK_MINUTES: u32 = 10_080;
/// Plans say "month", whatever its length is.
const MONTH_MINUTES: u32 = 43_200;
/// From here on a limit is about to stop an agent.
const URGENT: u8 = 90;
/// How long nobody asks again after the user did, so that no provider takes us for a flood.
pub const HOLD: Millis = 30_000;
/// How often an agent that runs is asked without the user.
pub const INTERVAL: Millis = 300_000;
/// More models with a limit of their own than anybody can keep apart in the status bar.
const MOST_MODELS: usize = 4;
/// Reports of the same window differ slightly in when it resets.
const SAME_RESET: Millis = 60_000;
/// More accounts than anybody uses side by side.
const MOST_LEFT: usize = 32;
/// How long the account of an agent at work counts for more than the one a new program gets.
const HEARD: Millis = 3 * INTERVAL;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitWindow {
    pub minutes: u32,
    /// 0 to 100.
    pub used_percent: u8,
    pub resets_at: Option<Millis>,
    /// What the provider calls the only model it counts, such as `Fable`. None when it counts all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub kind: AgentKind,
    /// Shortest first.
    pub windows: Vec<LimitWindow>,
    pub plan: Option<String>,
    pub updated: Millis,
    /// Nothing is known about models with a limit of their own, which is not the same as that there are none.
    #[serde(skip)]
    pub omits_models: bool,
    /// When an agent at work has last told about these windows by itself.
    #[serde(skip)]
    pub heard: Option<Millis>,
    /// What was shown before and gave way, because it was about another account, or about windows the provider has ended
    /// early. Idle sessions go on repeating it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<LimitWindow>,
}

impl LimitWindow {
    /// Is it about to stop an agent?
    pub fn is_urgent(&self) -> bool {
        self.used_percent >= URGENT
    }

    pub fn label(&self) -> String {
        let model = self.model.as_ref().map(|model| format!("{model} ")).unwrap_or_default();
        model + &self.length()
    }

    fn length(&self) -> String {
        match self.minutes {
            WEEK_MINUTES => t!("week").into(),
            MONTH_MINUTES => t!("month").into(),
            minutes if minutes % 1440 == 0 => t!("{days}d", days = minutes / 1440),
            minutes if minutes % 60 == 0 => t!("{hours}h", hours = minutes / 60),
            minutes => t!("{minutes}m", minutes = minutes),
        }
    }

    /// How long until it is empty again, such as `2d 1h`. Always in whole hours.
    pub fn left(&self, now: Millis) -> Option<String> {
        let hours = self.resets_at?.saturating_sub(now) / 3_600_000;
        Some(match (hours / 24, hours % 24) {
            (0, 0) => t!("<1h").to_owned(),
            (0, hours) => t!("{hours}h", hours = hours),
            (days, 0) => t!("{days}d", days = days),
            (days, hours) => t!("{days}d {hours}h", days = days, hours = hours),
        })
    }

    fn read(value: &Value, minutes: u32, percent: &str, reset: &str) -> Option<Self> {
        Self::used(value.get(percent)?.as_f64()?, minutes, value.get(reset))
    }

    fn used(percent: f64, minutes: u32, reset: Option<&Value>) -> Option<Self> {
        let used = Some(percent).filter(|used| used.is_finite())?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=100")]
        let used_percent = used.clamp(0.0, 100.0).round() as u8;
        Some(Self { minutes, used_percent, resets_at: reset.and_then(moment), model: None })
    }

    /// Two reports are about the same one.
    fn is_same(&self, other: &Self) -> bool {
        (self.minutes, &self.model) == (other.minutes, &other.model)
    }

    /// They end at the same time, or neither has an end.
    fn ends_with(&self, other: &Self) -> bool {
        match (self.resets_at, other.resets_at) {
            (Some(own), Some(other)) => own.abs_diff(other) <= SAME_RESET,
            (own, other) => own == other,
        }
    }

    /// Shortest first, and the ones of a single model behind those of all.
    fn sort(windows: &mut [Self]) {
        windows.sort_by(|one, other| (one.minutes, &one.model).cmp(&(other.minutes, &other.model)));
    }
}

/// Seconds, except where an agent already gives milliseconds, or a date such as `2026-12-08T01:56:22.5Z`.
fn moment(value: &Value) -> Option<Millis> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a part of a second does not matter")]
    let whole = || value.as_f64().filter(|at| (0.0..1e15).contains(at)).map(|at| at as u64);
    if let Some(at) = value.as_u64().or_else(whole) {
        return if at > 10_000_000_000 { Some(at) } else { at.checked_mul(1000) };
    }
    let (date, time) = value.as_str()?.split_once(['T', ' '])?;
    let number = |text: &str| {
        let is_number = text.bytes().all(|byte| byte.is_ascii_digit());
        text.parse::<u32>().ok().filter(|_| is_number).map(i64::from)
    };
    let mut date = date.splitn(3, '-').map(number);
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    let zone = time.find(['Z', 'z', '+', '-']).unwrap_or(time.len());
    let (time, zone) = time.split_at(zone);
    let mut time = time.split('.').next()?.splitn(3, ':').map(number);
    let (hour, minute, second) = (time.next()??, time.next()??, time.next().unwrap_or(Some(0))?);
    let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match month {
        2 => 28 + i64::from(is_leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let is_date = (1970..=9999).contains(&year) && (1..=12).contains(&month) && (1..=longest).contains(&day);
    // 60 is a leap second.
    if !is_date || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let east = match zone.split_at_checked(1) {
        None | Some(("Z" | "z", "")) => 0,
        Some((sign @ ("+" | "-"), offset)) => {
            let (hours, minutes) = match offset.split_once(':') {
                Some(parts) => parts,
                // `+0900`
                None => offset.split_at_checked(2)?,
            };
            let minutes = if minutes.is_empty() { 0 } else { number(minutes)? };
            let hours = number(hours).filter(|hours| *hours <= 14 && minutes <= 59)?;
            (hours * 60 + minutes) * if sign == "+" { 60 } else { -60 }
        }
        _ => return None,
    };
    // Days since 1970, with years that begin in March, so that the odd day is the last one.
    let (years, months) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = years * 365 + years / 4 - years / 100 + years / 400 + (months * 153 + 2) / 5 + day - 1 - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - east;
    Millis::try_from(seconds).ok()?.checked_mul(1000)
}

/// `PT5H`, `P1W`, `P1M`.
fn minutes_of(duration: &str) -> Option<u32> {
    let (length, is_time) = match duration.strip_prefix('P')? {
        rest if rest.starts_with('T') => (&rest[1..], true),
        rest => (rest, false),
    };
    let (count, unit) = length.split_at_checked(length.len().checked_sub(1)?)?;
    let minutes = match (unit, is_time) {
        ("M", true) => 1,
        ("H", true) => 60,
        ("D", false) => 1440,
        ("W", false) => WEEK_MINUTES,
        ("M", false) => MONTH_MINUTES,
        _ => return None,
    };
    count.parse::<u32>().ok()?.checked_mul(minutes).filter(|minutes| *minutes > 0)
}

/// Why the limits of an agent are not known, or not anew.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Untold {
    pub kind: AgentKind,
    pub why: String,
}

/// When the agents are asked. The user may ask at any time, but then nobody does for a while.
#[derive(Debug, Default)]
pub struct Turns {
    held_until: Option<Millis>,
    asked: BTreeMap<AgentKind, Millis>,
    /// Those that have not answered yet. An answer can take longer than the user has to wait.
    pending: BTreeSet<AgentKind>,
}

impl Turns {
    /// Until when nobody may ask.
    pub fn held_until(&self, now: Millis) -> Option<Millis> {
        // The clock may have been set back.
        self.held_until.filter(|until| (now + 1..=now + HOLD).contains(until))
    }

    /// The user asks. Fails with the time when they may again.
    pub fn by_user(&mut self, now: Millis) -> Result<(), Millis> {
        if let Some(until) = self.held_until(now) {
            return Err(until);
        }
        self.held_until = Some(now + HOLD);
        Ok(())
    }

    /// Is it time to ask this one, which runs, without the user?
    pub fn is_due(&self, kind: AgentKind, now: Millis) -> bool {
        let is_recent = self.asked.get(&kind).is_some_and(|asked| now.abs_diff(*asked) < INTERVAL);
        !is_recent && self.held_until(now).is_none()
    }

    /// Whoever gets true asks this one, and calls `ended` afterwards. False while its last answer is still awaited.
    pub fn begin(&mut self, kind: AgentKind, now: Millis) -> bool {
        let is_free = self.pending.insert(kind);
        if is_free {
            self.asked.insert(kind, now);
        }
        is_free
    }

    pub fn ended(&mut self, kind: AgentKind) {
        self.pending.remove(&kind);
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
        (!windows.is_empty()).then_some(Self {
            kind: AgentKind::Claude,
            windows,
            plan: None,
            updated: now,
            omits_models: true,
            heard: Some(now),
            left: Vec::new(),
        })
    }

    /// From the answer of Claude Code to `get_usage`. Only this has the models with a limit of their own.
    pub fn from_claude_usage(answer: &Value, now: Millis) -> Option<Self> {
        let limits = answer.get("rate_limits")?;
        let read = |value: &Value, minutes| LimitWindow::read(value, minutes, "utilization", "resets_at");
        let window = |name: &str, minutes| read(limits.get(name)?, minutes);
        let mut windows: Vec<_> =
            [window("five_hour", SESSION_MINUTES), window("seven_day", WEEK_MINUTES)].into_iter().flatten().collect();
        let scoped = limits.get("model_scoped").and_then(Value::as_array);
        let named =
            scoped.into_iter().flatten().filter_map(|value| Some((value.get("display_name")?.as_str()?, value)));
        // Older versions have a name for each.
        let older = [("Opus", "seven_day_opus"), ("Sonnet", "seven_day_sonnet")];
        let older = older.into_iter().filter(|_| scoped.is_none());
        let older = older.filter_map(|(model, name)| Some((model, limits.get(name)?)));
        let mut models: Vec<LimitWindow> = Vec::new();
        for (name, value) in named.chain(older) {
            let name: String = name.trim().chars().filter(|c| !c.is_control()).take(24).collect();
            let window = read(value, WEEK_MINUTES).map(|window| LimitWindow { model: Some(name.clone()), ..window });
            let is_known = name.is_empty() || models.iter().any(|known| known.model.as_ref() == Some(&name));
            models.extend(window.filter(|_| !is_known));
        }
        models.truncate(MOST_MODELS);
        windows.extend(models);
        LimitWindow::sort(&mut windows);
        let plan = answer.get("subscription_type").and_then(Value::as_str).map(str::to_owned);
        (!windows.is_empty()).then_some(Self {
            kind: AgentKind::Claude,
            windows,
            plan,
            updated: now,
            omits_models: scoped.is_none(),
            heard: None,
            left: Vec::new(),
        })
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
            omits_models: false,
            heard: None,
            left: Vec::new(),
        })
    }

    /// From `grok usage --json`. None when there is no plan.
    pub fn from_grok(answer: &Value, now: Millis) -> Option<Self> {
        let minutes = match answer.get("period").and_then(Value::as_str) {
            Some("monthly") => MONTH_MINUTES,
            Some("daily") => 1440,
            Some("weekly") | None => WEEK_MINUTES,
            // Better nothing than another length than it has.
            Some(_) => return None,
        };
        let is_plan = answer.get("status").and_then(Value::as_str) == Some("ok");
        let window = LimitWindow::read(answer, minutes, "usedPercent", "resetsAt").filter(|_| is_plan)?;
        let plan = answer.get("plan").and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            kind: AgentKind::Grok,
            windows: vec![window],
            plan,
            updated: now,
            omits_models: false,
            heard: None,
            left: Vec::new(),
        })
    }

    /// From `opencode api get /api/experimental/usage/limits`. Only the plan of OpenCode itself is in it.
    pub fn from_opencode(answer: &Value, now: Millis) -> Option<Self> {
        let plan = answer.get("data").unwrap_or(answer).get("go")?;
        let window = |name: &str, minutes| LimitWindow::read(plan.get(name)?, minutes, "percent", "resetsAt");
        let windows =
            [window("rolling", SESSION_MINUTES), window("weekly", WEEK_MINUTES), window("monthly", MONTH_MINUTES)];
        let windows: Vec<_> = windows.into_iter().flatten().collect();
        let plan = Some("Go".to_owned());
        (!windows.is_empty()).then_some(Self {
            kind: AgentKind::Opencode,
            windows,
            plan,
            updated: now,
            omits_models: false,
            heard: None,
            left: Vec::new(),
        })
    }

    /// From the answer of Copilot to `account.getQuota`. It counts several things in the same time, and the one that is
    /// used up first matters. None when nothing is limited.
    pub fn from_copilot(answer: &Value, now: Millis) -> Option<Self> {
        let is = |value: &Value, name: &str| value.get(name).and_then(Value::as_bool) == Some(true);
        let left = |value: &Value, name: &str| value.get(name).and_then(Value::as_f64);
        let meters = answer.get("meters").and_then(Value::as_array).into_iter().flatten();
        let meters = meters.filter(|meter| !is(meter, "unlimited")).filter_map(|meter| {
            let minutes = minutes_of(meter.get("windowDuration")?.as_str()?)?;
            LimitWindow::used(100.0 - left(meter, "percentRemaining")?, minutes, meter.get("resetsAt"))
        });
        let mut found: Vec<_> = meters.collect();
        if found.is_empty() {
            // Older versions.
            let quotas =
                answer.get("quotaSnapshots").and_then(Value::as_object).into_iter().flat_map(|all| all.values());
            let quotas = quotas.filter(|quota| !is(quota, "isUnlimitedEntitlement"));
            found.extend(quotas.filter_map(|quota| {
                LimitWindow::used(100.0 - left(quota, "remainingPercentage")?, MONTH_MINUTES, quota.get("resetDate"))
            }));
        }
        found.sort_by_key(|window| (window.minutes, std::cmp::Reverse(window.used_percent)));
        found.dedup_by_key(|window| window.minutes);
        (!found.is_empty()).then_some(Self {
            kind: AgentKind::Copilot,
            windows: found,
            plan: None,
            updated: now,
            omits_models: false,
            heard: None,
            left: Vec::new(),
        })
    }

    /// Takes the answer to a question, which is right even when it says less than before, as after a change of the
    /// account. Tells whether anything is different.
    pub fn replace(&mut self, mut answer: Self) -> bool {
        let now = answer.updated;
        // An agent in a terminal can have another account than a program that is started anew, and it is what will stop.
        let is_parted = self.parted(&answer, now).is_some();
        if is_parted && self.is_heard(now) {
            return false;
        }
        answer.heard = self.heard;
        // After that nothing of another account is left to stay.
        answer.left = if is_parted { self.leave(now) } else { std::mem::take(&mut self.left) };
        if is_parted {
            self.windows.clear();
        }
        let is_same_plan = self.plan.is_none() || answer.plan.is_none() || self.plan == answer.plan;
        if answer.omits_models && is_same_plan {
            let goes_on = |own: &LimitWindow| answer.windows.iter().any(|new| new.is_same(own) && new.ends_with(own));
            let is_same_time = self.windows.iter().any(|own| own.model.is_none() && goes_on(own));
            let is_left = |own: &&LimitWindow| {
                own.model.is_some()
                    // A model nobody has used yet has no end.
                    && own.resets_at.map_or(is_same_time, |at| at > now)
                    && !answer.windows.iter().any(|window| window.is_same(own))
            };
            let left: Vec<_> = self.windows.iter().filter(is_left).cloned().collect();
            answer.windows.extend(left);
            LimitWindow::sort(&mut answer.windows);
        }
        let is_new = (&self.windows, &self.plan) != (&answer.windows, &answer.plan);
        *self = answer;
        is_new
    }

    /// Whether an agent at work has told about these windows lately.
    fn is_heard(&self, now: Millis) -> bool {
        self.heard.is_some_and(|heard| now.abs_diff(heard) < HEARD)
    }

    /// Whether the longest window that both have open ends at another time: they are about two accounts then, or the
    /// provider has begun it anew. Tells whether the one of `other` ends sooner or later.
    fn parted(&self, other: &Self, now: Millis) -> Option<Ordering> {
        let (own, other) = self.windows.iter().rev().filter(|own| own.model.is_none()).find_map(|own| {
            let same = other.windows.iter().find(|window| window.is_same(own))?;
            own.resets_at.zip(same.resets_at).filter(|(own, other)| *own > now && *other > now)
        })?;
        (own.abs_diff(other) > SAME_RESET).then(|| other.cmp(&own))
    }

    /// Everything that has given way until now, with what is shown.
    fn leave(&self, now: Millis) -> Vec<LimitWindow> {
        let mut left = self.windows.clone();
        let is_new = |old: &&LimitWindow| !self.windows.iter().any(|own| own.is_same(old) && own.ends_with(old));
        let is_open = |window: &LimitWindow| window.resets_at.is_none_or(|at| at > now);
        left.extend(self.left.iter().filter(is_new).cloned());
        left.retain(is_open);
        left.truncate(MOST_LEFT);
        left
    }

    /// Does it say no more than what has given way before?
    fn is_left_behind(&self, report: &Self) -> bool {
        let is_told = |window: &LimitWindow| {
            let is_over = window.resets_at.is_some_and(|at| at <= report.updated);
            let is_known = |left: &LimitWindow| {
                left.is_same(window) && left.ends_with(window) && window.used_percent <= left.used_percent
            };
            is_over || self.left.iter().any(is_known)
        };
        report.windows.iter().all(is_told)
    }

    /// Combines with a newer report. Several sessions report, and an idle one repeats what it saw long ago.
    pub fn merge(&mut self, newer: Self) -> bool {
        match self.parted(&newer, newer.updated) {
            Some(_) if self.is_left_behind(&newer) => return false,
            // Of two accounts at work one is shown, and not both in turn.
            Some(Ordering::Less) if self.is_heard(newer.updated) => return false,
            // Nothing of the other account may stay.
            Some(_) => {
                let left = self.leave(newer.updated);
                *self = Self { left, ..newer };
                return true;
            }
            None => {}
        }
        let before = self.windows.clone();
        self.windows.retain(|own| own.model.is_none() || own.resets_at.is_none_or(|at| at > newer.updated));
        for window in newer.windows {
            let Some(own) = self.windows.iter_mut().find(|own| own.is_same(&window)) else {
                self.windows.push(window);
                continue;
            };
            let is_stale = match (own.resets_at, window.resets_at) {
                (Some(own_reset), Some(reset)) if reset.abs_diff(own_reset) <= SAME_RESET => {
                    window.used_percent < own.used_percent
                }
                (Some(own_reset), Some(reset)) => reset < own_reset,
                _ => false,
            };
            if !is_stale {
                *own = window;
            }
        }
        LimitWindow::sort(&mut self.windows);
        self.plan = newer.plan.or(self.plan.take());
        self.updated = newer.updated;
        let is_new = before != self.windows;
        if is_new {
            // An idle session that repeats itself says nothing about who is at work.
            self.heard = newer.heard.or(self.heard);
        }
        is_new
    }

    /// Windows as of `now`: one that has reset since the report is empty again.
    pub fn current(&self, now: Millis) -> Vec<LimitWindow> {
        let refresh = |window: &LimitWindow| match window.resets_at {
            Some(at) if at <= now => LimitWindow { used_percent: 0, resets_at: None, ..window.clone() },
            _ => window.clone(),
        };
        self.windows.iter().map(refresh).collect()
    }

    /// Those that matter while an agent works: the fullest one of all models, because it stops the agent next, and those of
    /// single models that are nearly used up, because they stop only these.
    pub fn next(&self, now: Millis) -> Vec<LimitWindow> {
        let (models, all): (Vec<_>, Vec<_>) = self.current(now).into_iter().partition(|window| window.model.is_some());
        let fullest = all.into_iter().max_by_key(|window| window.used_percent);
        fullest.into_iter().chain(models.into_iter().filter(LimitWindow::is_urgent)).collect()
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

    fn shown(limits: &Limits) -> Vec<(String, u8)> {
        limits.windows.iter().map(|window| (window.label(), window.used_percent)).collect()
    }

    /// What Claude Code answers to `get_usage`, with this about the models.
    fn usage(models: Value) -> Limits {
        let mut answer = json!({"subscription_type": "max", "rate_limits_available": true, "rate_limits": {
            "five_hour": {"utilization": 12, "resets_at": "2027-01-15T08:00:00.123456+00:00"},
            "seven_day": {"utilization": 41, "resets_at": "2027-01-15T08:00:00.123456+00:00"},
            "seven_day_opus": null,
            "extra_usage": {"is_enabled": false, "monthly_limit": null, "used_credits": null, "utilization": null}
        }});
        let limits = answer["rate_limits"].as_object_mut().unwrap();
        limits.extend(models.as_object().unwrap().clone());
        Limits::from_claude_usage(&answer, 5).unwrap()
    }

    fn fable(used: u8) -> Value {
        json!({"model_scoped": [{"display_name": "Fable", "utilization": used, "resets_at": "2027-01-15T08:00:00Z"}]})
    }

    #[rstest]
    #[case::one_by_name(fable(72), &[("Fable week", 72)])]
    #[case::older_version(json!({"seven_day_sonnet": {"utilization": 8, "resets_at": null}}), &[("Sonnet week", 8)])]
    #[case::told_in_both_ways(
        json!({
            "model_scoped": [{"display_name": "Opus", "utilization": 30, "resets_at": null}],
            "seven_day_opus": {"utilization": 31, "resets_at": null}
        }),
        &[("Opus week", 30)]
    )]
    #[case::unknown_amount(json!({"model_scoped": [{"display_name": "Fable", "utilization": null}]}), &[])]
    #[case::without_a_name(json!({"model_scoped": [{"display_name": " \n", "utilization": 5}]}), &[])]
    #[case::none(json!({"model_scoped": []}), &[])]
    fn given_usage_of_claude_when_reading_then_models_with_a_limit_of_their_own_are_named(
        #[case] models: Value,
        #[case] expected: &[(&str, u8)],
    ) {
        // Given
        let all = [("5h", 12), ("week", 41)];

        // When
        let limits = usage(models);

        // Then
        let expected: Vec<_> = all.iter().chain(expected).map(|(label, used)| ((*label).to_owned(), *used)).collect();
        assert_eq!((shown(&limits), limits.plan.as_deref()), (expected, Some("max")));
        assert_eq!(limits.windows[0].resets_at, Some(1_800_000_000_000));
    }

    #[rstest]
    #[case::with_room_left(89, &["week"])]
    #[case::nearly_used_up(90, &["week", "Fable week"])]
    fn given_limit_of_a_single_model_when_asking_what_stops_an_agent_next_then_it_counts_near_its_end(
        #[case] used: u8,
        #[case] expected: &[&str],
    ) {
        // Given
        let limits = usage(fable(used));

        // When
        let next = limits.next(1);

        // Then
        let next: Vec<_> = next.iter().map(LimitWindow::label).collect();
        assert_eq!(next, expected);
    }

    #[test]
    fn given_status_line_that_knows_no_models_when_merging_then_theirs_stay() {
        // Given
        let mut limits = usage(fable(72));

        // When
        limits.merge(claude(15, 1_800_000_000, 6));

        // Then
        assert_eq!(shown(&limits), [("5h".to_owned(), 15), ("week".to_owned(), 41), ("Fable week".to_owned(), 72)]);
    }

    #[rstest]
    #[case::says_nothing_about_them(json!({}), Some(72))]
    #[case::tells_another_in_the_older_way(json!({"seven_day_sonnet": {"utilization": 8, "resets_at": null}}), Some(72))]
    #[case::has_none_any_more(json!({"model_scoped": []}), None)]
    #[case::has_a_new_number(fable(80), Some(80))]
    fn given_model_with_a_limit_when_asking_again_then_only_an_answer_about_models_changes_it(
        #[case] models: Value,
        #[case] expected: Option<u8>,
    ) {
        // Given
        let mut limits = usage(fable(72));

        // When
        limits.replace(usage(models));

        // Then
        let found = limits.windows.iter().find(|window| window.model.as_deref() == Some("Fable"));
        assert_eq!(found.map(|window| window.used_percent), expected);
    }

    const HOUR: Millis = 3_600_000;

    /// The windows of an account at `now`, and of Fable where it is known.
    fn account(plan: &str, used: u8, ends_in: Millis, fable: Option<u8>, now: Millis) -> Limits {
        let ends = now + ends_in;
        let models = fable.map(|used| json!([{"display_name": "Fable", "utilization": used, "resets_at": ends}]));
        let mut limits = json!({"seven_day": {"utilization": used, "resets_at": ends}});
        limits.as_object_mut().unwrap().extend(models.map(|models| ("model_scoped".to_owned(), models)));
        Limits::from_claude_usage(&json!({"subscription_type": plan, "rate_limits": limits}), now).unwrap()
    }

    fn told_by_agent(used: u8, ends_in: Millis, now: Millis) -> Limits {
        let week = json!({"used_percentage": used, "resets_at": now + ends_in});
        Limits::from_claude_status(&json!({"rate_limits": {"seven_day": week}}), now).unwrap()
    }

    const START: Millis = 1_800_000_000_000;

    #[rstest]
    #[case::ends_later(50 * HOUR)]
    #[case::ends_sooner(10 * HOUR)]
    fn given_agent_at_work_with_another_account_when_asking_then_only_its_own_is_shown(#[case] ends_in: Millis) {
        // Given
        let mut limits = told_by_agent(97, 30 * HOUR, START);

        // When
        limits.replace(account("pro", 5, ends_in, Some(1), START + 60_000));

        // Then
        assert_eq!(shown(&limits), [("week".to_owned(), 97)]);
    }

    #[test]
    fn given_agent_that_works_again_with_another_account_when_it_tells_then_nothing_of_the_first_account_stays() {
        // Given
        let mut limits = told_by_agent(97, 30 * HOUR, START);
        limits.replace(account("pro", 5, 50 * HOUR, Some(1), START + HOUR));
        let at_rest = shown(&limits);

        // When
        limits.merge(told_by_agent(98, 28 * HOUR, START + 2 * HOUR));

        // Then
        assert_eq!(at_rest, [("week".to_owned(), 5), ("Fable week".to_owned(), 1)]);
        assert_eq!(shown(&limits), [("week".to_owned(), 98)]);
    }

    /// The provider has ended a week early, and a session that rests still tells how it was before.
    #[test]
    fn given_week_that_began_anew_when_an_idle_session_repeats_the_old_one_then_the_new_one_stays() {
        // Given
        let old = |minutes: Millis| told_by_agent(90, 30 * HOUR - minutes * 60_000, START + minutes * 60_000);
        let mut limits = old(0);
        limits.merge(told_by_agent(1, 168 * HOUR, START + 60_000));

        // When
        let changed = limits.merge(old(17));
        let shown_then = shown(&limits);
        let is_another_at_work = limits.merge(told_by_agent(91, 29 * HOUR, START + HOUR));

        // Then
        assert_eq!((changed, shown_then), (false, vec![("week".to_owned(), 1)]));
        assert_eq!((is_another_at_work, shown(&limits)), (true, vec![("week".to_owned(), 91)]));
    }

    /// What is shown every minute for two hours, while `told` says who tells something then.
    fn followed(first: Limits, told: impl Fn(Millis) -> Vec<Limits>) -> Vec<u8> {
        let mut limits = first;
        let minute = |minute: Millis| {
            told(minute).into_iter().for_each(|report| {
                limits.merge(report);
            });
            limits.windows[0].used_percent
        };
        (1..=120).map(minute).collect()
    }

    fn at(minute: Millis, used: u8, ends_in_hours: Millis) -> Limits {
        told_by_agent(used, ends_in_hours * HOUR - minute * 60_000, START + minute * 60_000)
    }

    #[test]
    fn given_idle_session_of_an_account_that_ends_later_when_it_repeats_itself_then_the_one_at_work_stays() {
        // Given
        let at_work = |minute: Millis| at(minute, 80 + u8::try_from(minute / 8).unwrap(), 30);
        let idle = |minute: Millis| minute.is_multiple_of(7).then(|| at(minute, 6, 50));

        // When
        let shown = followed(at_work(0), |minute| idle(minute).into_iter().chain([at_work(minute)]).collect());

        // Then
        let of_the_idle_one = shown.iter().filter(|used| **used == 6).count();
        assert!(of_the_idle_one <= 20, "{shown:?}");
        assert!(!shown[30..].contains(&6), "{shown:?}");
    }

    #[test]
    fn given_several_idle_sessions_when_an_account_that_ends_first_is_at_work_then_it_is_shown() {
        // Given
        let idle = |minute: Millis| [at(minute, 6, 50), at(minute, 40, 40)];
        let at_work = |minute: Millis| at(minute, 60 + u8::try_from(minute / 10).unwrap(), 20);

        // When
        let shown = followed(at(0, 6, 50), |minute| idle(minute).into_iter().chain([at_work(minute)]).collect());

        // Then
        assert!(shown[40..].iter().all(|used| *used >= 60), "{shown:?}");
    }

    #[test]
    fn given_only_an_idle_session_that_repeats_itself_when_asking_then_the_answer_counts_after_a_while() {
        // Given
        let old = |minutes: Millis| told_by_agent(90, 30 * HOUR - minutes * 60_000, START + minutes * 60_000);
        let mut limits = old(0);
        limits.merge(old(8));
        limits.merge(old(16));

        // When
        limits.replace(account("max", 1, 168 * HOUR, None, START + 17 * 60_000));
        limits.merge(old(18));

        // Then
        assert_eq!(shown(&limits), [("week".to_owned(), 1)]);
    }

    /// Only the shorter window began anew, so it is one account.
    #[test]
    fn given_two_reports_with_the_same_week_when_the_shorter_window_differs_then_they_are_combined() {
        // Given
        let report = |used: u8, ends: Millis, now: Millis| {
            let week = json!({"used_percentage": 40, "resets_at": START + 30 * HOUR});
            let session = json!({"used_percentage": used, "resets_at": ends});
            Limits::from_claude_status(&json!({"rate_limits": {"five_hour": session, "seven_day": week}}), now).unwrap()
        };
        let mut limits = report(70, START + HOUR, START);
        limits.replace(account("max", 40, 30 * HOUR, Some(72), START));

        // When
        limits.merge(report(80, START + HOUR, START + 1));
        limits.merge(report(2, START + 5 * HOUR, START + 2));

        // Then
        assert_eq!(shown(&limits), [("5h".to_owned(), 2), ("week".to_owned(), 40), ("Fable week".to_owned(), 72)]);
    }

    #[test]
    fn given_model_nobody_has_used_when_an_answer_leaves_it_out_then_it_stays_for_the_same_week() {
        // Given
        let mut limits = account("max", 40, 30 * HOUR, Some(0), START);
        limits.windows.iter_mut().filter(|window| window.model.is_some()).for_each(|window| window.resets_at = None);

        // When
        limits.replace(account("max", 41, 30 * HOUR, None, START + 1));

        // Then
        assert_eq!(shown(&limits), [("week".to_owned(), 41), ("Fable week".to_owned(), 0)]);
    }

    #[test]
    fn given_model_whose_week_is_over_when_an_agent_tells_of_the_next_then_it_is_not_shown_beside_it() {
        // Given
        let mut limits = account("max", 40, 30 * HOUR, Some(72), START);

        // When
        limits.merge(told_by_agent(2, 100 * HOUR, START + 31 * HOUR));

        // Then
        assert_eq!(shown(&limits), [("week".to_owned(), 2)]);
    }

    #[rstest]
    #[case::other_plan("pro", START + HOUR)]
    #[case::same_plan_but_another_week("max", START + HOUR)]
    #[case::its_end_has_passed("max", START + 31 * HOUR)]
    fn given_model_with_a_limit_when_an_answer_leaves_it_out_then_it_stays_only_as_long_as_it_can_be_true(
        #[case] plan: &str,
        #[case] now: Millis,
    ) {
        // Given
        let mut limits = account("max", 40, 30 * HOUR, Some(72), START);

        // When
        limits.replace(account(plan, 2, 60 * HOUR, None, now));

        // Then
        assert_eq!(shown(&limits), [("week".to_owned(), 2)]);
    }

    #[test]
    fn given_limits_an_older_version_has_stored_when_reading_then_they_count_for_all_models() {
        // Given
        let stored = r#"{"kind":"claude","windows":[{"minutes":300,"used_percent":5,"resets_at":null}],"plan":null,"updated":1}"#;

        // When
        let limits: Limits = serde_json::from_str(stored).unwrap();

        // Then
        assert_eq!(shown(&limits), [("5h".to_owned(), 5)]);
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
    #[case::soon(59, "<1h")]
    #[case::one_hour(119, "1h")]
    #[case::hours(23 * 60 + 59, "23h")]
    #[case::one_day(24 * 60, "1d")]
    #[case::days_and_hours(49 * 60 + 30, "2d 1h")]
    #[case::whole_week(7 * 24 * 60 - 1, "6d 23h")]
    fn given_time_until_a_reset_when_showing_it_then_long_ones_have_days(#[case] minutes: u64, #[case] expected: &str) {
        // Given
        let window = LimitWindow {
            minutes: 10_080,
            used_percent: 50,
            resets_at: Some(1_000_000 + minutes * 60_000),
            model: None,
        };

        // When
        let left = window.left(1_000_000);

        // Then
        assert_eq!(left.as_deref(), Some(expected));
    }

    #[rstest]
    #[case::seconds(json!(1_800_000_000), Some(1_800_000_000_000))]
    #[case::milliseconds(json!(1_800_000_000_000_u64), Some(1_800_000_000_000))]
    #[case::date(json!("2026-12-08T01:56:22Z"), Some(1_796_694_982_000))]
    #[case::parts_of_a_second(json!("2026-12-08T01:56:22.999Z"), Some(1_796_694_982_000))]
    #[case::other_zone(json!("2026-12-08T10:56:22+09:00"), Some(1_796_694_982_000))]
    #[case::zone_in_the_west(json!("2026-12-07T20:26:22-05:30"), Some(1_796_694_982_000))]
    #[case::leap_day(json!("2028-02-29T00:00:00Z"), Some(1_835_395_200_000))]
    #[case::first_day(json!("1970-01-01T00:00:00Z"), Some(0))]
    #[case::before_that(json!("1969-01-01T00:00:00Z"), None)]
    #[case::no_such_month(json!("2026-13-01T00:00:00Z"), None)]
    #[case::no_such_day(json!("2026-02-29T00:00:00Z"), None)]
    #[case::no_such_minute(json!("2026-12-08T01:99:00Z"), None)]
    #[case::no_such_hour(json!("2026-12-08T24:59:59Z"), None)]
    #[case::more_after_the_zone(json!("2026-12-08T01:56:22Zjunk"), None)]
    #[case::signs(json!("+2026-+12-+08T+01:56:22Z"), None)]
    #[case::zone_without_colon(json!("2026-12-08T10:56:22+0900"), Some(1_796_694_982_000))]
    #[case::zone_of_hours(json!("2026-12-08T10:56:22+09"), Some(1_796_694_982_000))]
    #[case::seconds_with_a_part(json!(1_796_694_982.5), Some(1_796_694_982_000))]
    #[case::negative(json!(-5.0), None)]
    #[case::words(json!("tomorrow"), None)]
    #[case::letters_of_many_bytes(json!("2026-12-08T01:56:22+\u{ac00}"), None)]
    #[case::huge(json!(u64::MAX), Some(u64::MAX))]
    fn given_time_of_a_reset_when_reading_then_every_form_is_the_same_moment(
        #[case] value: Value,
        #[case] expected: Option<Millis>,
    ) {
        // Given
        let value = &value;

        // When
        let moment = moment(value);

        // Then
        assert_eq!(moment, expected);
    }

    #[rstest]
    #[case("PT5H", Some(300))]
    #[case("P1W", Some(10_080))]
    #[case("P1M", Some(43_200))]
    #[case("PT30M", Some(30))]
    #[case("P1D", Some(1440))]
    #[case("P", None)]
    #[case("PT0H", None)]
    #[case("P99999999W", None)]
    #[case("P1\u{ac00}", None)]
    #[case("5h", None)]
    fn given_length_of_a_window_when_reading_then_a_month_is_no_minute(
        #[case] text: &str,
        #[case] expected: Option<u32>,
    ) {
        // Given
        let text = text.to_owned();

        // When
        let minutes = minutes_of(&text);

        // Then
        assert_eq!(minutes, expected);
    }

    #[test]
    fn given_meters_of_copilot_when_reading_then_the_one_used_up_first_counts_for_each_time() {
        // Given
        let answer = json!({"meters": [
            {"id": "a", "windowDuration": "P1W", "percentRemaining": 80, "resetsAt": "2026-12-08T01:56:22Z"},
            {"id": "b", "windowDuration": "P1W", "percentRemaining": 15.5},
            {"id": "c", "windowDuration": "PT5H", "percentRemaining": 100},
            {"id": "d", "windowDuration": "P1M", "percentRemaining": null},
            {"id": "e", "windowDuration": "P1M", "percentRemaining": 1, "unlimited": true},
        ], "quotaSnapshots": {"chat": {"remainingPercentage": 1}}});

        // When
        let limits = Limits::from_copilot(&answer, 5).unwrap();

        // Then
        let used: Vec<_> = limits.windows.iter().map(|w| (w.label(), w.used_percent)).collect();
        assert_eq!(used, [("5h".to_owned(), 0), ("week".to_owned(), 85)]);
    }

    #[rstest]
    #[case::key_of_ones_own(json!({"status": "modelEndpoint"}))]
    #[case::failure(json!({"status": "error", "usedPercent": 3}))]
    #[case::nothing(json!({"status": "ok"}))]
    fn given_grok_without_a_plan_when_reading_then_there_are_no_limits(#[case] answer: Value) {
        // Given
        let now = 5;

        // When
        let limits = Limits::from_grok(&answer, now);

        // Then
        assert_eq!(limits, None);
    }

    #[test]
    fn given_user_who_asked_when_time_passes_then_nobody_asks_for_half_a_minute() {
        // Given
        let mut turns = Turns::default();
        let before = turns.is_due(AgentKind::Codex, 1_000_000);

        // When
        let asked = turns.by_user(1_100_000);

        // Then
        assert_eq!((before, asked), (true, Ok(())));
        assert_eq!(turns.by_user(1_129_999), Err(1_130_000));
        assert!(!turns.is_due(AgentKind::Grok, 1_129_999), "another agent is not asked either");
        assert_eq!(turns.held_until(1_130_000), None);
        assert!(turns.is_due(AgentKind::Grok, 1_130_000));
        assert_eq!(turns.by_user(1_130_000), Ok(()));
    }

    #[test]
    fn given_agent_that_was_asked_when_asking_in_turn_then_the_interval_begins_with_the_last_question() {
        // Given
        let mut turns = Turns::default();
        turns.by_user(1_200_000).unwrap();
        turns.begin(AgentKind::Codex, 1_200_000);
        turns.ended(AgentKind::Codex);

        // When
        let due = [1_231_000, 1_499_999, 1_500_000].map(|now| turns.is_due(AgentKind::Codex, now));

        // Then
        assert_eq!(due, [false, false, true]);
    }

    #[test]
    fn given_agent_that_the_user_did_not_reach_when_it_runs_later_then_it_is_asked_after_the_pause() {
        // Given
        let mut turns = Turns::default();
        turns.begin(AgentKind::Grok, 1_000_000);
        turns.ended(AgentKind::Grok);

        // When
        turns.by_user(1_400_000).unwrap();

        // Then
        assert!(turns.is_due(AgentKind::Grok, 1_430_000));
    }

    #[test]
    fn given_agent_that_has_not_answered_when_asking_again_then_it_is_left_out_until_it_has() {
        // Given
        let mut turns = Turns::default();
        let first = turns.begin(AgentKind::Codex, 1_000_000);

        // When
        let second = turns.begin(AgentKind::Codex, 1_040_000);
        turns.ended(AgentKind::Codex);
        let third = turns.begin(AgentKind::Codex, 1_050_000);

        // Then
        assert_eq!([first, second, third], [true, false, true]);
    }

    #[test]
    fn given_other_account_when_it_answers_then_nothing_of_the_old_one_stays() {
        // Given
        let answer = |used: u8, reset: &str| {
            let answer = json!({"status": "ok", "usedPercent": used, "period": "weekly", "resetsAt": reset});
            Limits::from_grok(&answer, 5).unwrap()
        };
        let mut known = answer(90, "2026-12-08T01:56:22Z");

        // When
        let changed = known.replace(answer(3, "2026-12-05T01:56:22Z"));
        let changed_again = known.replace(answer(3, "2026-12-05T01:56:22Z"));

        // Then
        assert_eq!((known.windows[0].used_percent, changed, changed_again), (3, true, false));
    }

    #[test]
    fn given_period_that_nobody_knows_when_reading_then_it_is_not_called_a_week() {
        // Given
        let answer = json!({"status": "ok", "usedPercent": 5, "period": "yearly"});

        // When
        let limits = Limits::from_grok(&answer, 5);

        // Then
        assert_eq!(limits, None);
    }

    #[test]
    fn given_clock_that_was_set_back_when_the_user_asks_then_they_need_not_wait_until_it_was() {
        // Given
        let mut turns = Turns::default();
        turns.by_user(9_000_000).unwrap();

        // When
        let asked = turns.by_user(1_000_000);

        // Then
        assert_eq!(asked, Ok(()));
    }
}
