//! Waits until a window shows something, so that agents need not sleep and look again.

use std::time::Duration;

use kw_core::computer::{Answer, Ask, Code, Look, Refusal, Target};
use kw_core::project::Millis;

use crate::ports::Clock;

const POLL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Condition {
    /// An element has this in its line.
    Text(String),
    /// An element has this in its line, and none of those that have it is disabled.
    Enabled(String),
    /// A window has this in its title.
    WindowTitle(String),
}

impl Condition {
    fn ask(&self, target: &Target) -> Ask {
        match self {
            Self::Text(text) | Self::Enabled(text) => {
                let look = Look { query: Some(text.clone()), ..Look::default() };
                Ask::State { target: target.clone(), look }
            }
            Self::WindowTitle(_) => Ask::Windows { app: target.app.clone() },
        }
    }

    /// The part of the answer that shows it, or what is there instead.
    fn check(&self, answer: Answer) -> Result<Answer, String> {
        match (self, answer) {
            (Self::WindowTitle(title), Answer::Windows { app, mut windows }) => {
                let title = title.to_lowercase();
                let count = windows.len();
                windows.retain(|window| window.title.to_lowercase().contains(&title));
                if windows.is_empty() {
                    return Err(format!("none of its {count} windows has that title"));
                }
                Ok(Answer::Windows { app, windows })
            }
            (Self::Text(_) | Self::Enabled(_), Answer::State(state)) => {
                if state.matches.is_empty() {
                    return Err("no element has that text".to_owned());
                }
                let is_disabled = |index: &usize| state.disabled.contains(index);
                if matches!(self, Self::Enabled(_)) && state.matches.iter().any(is_disabled) {
                    return Err("an element with that text is disabled".to_owned());
                }
                Ok(Answer::State(state))
            }
            _ => Err("the answer was about something else".to_owned()),
        }
    }
}

/// Asks until the condition holds. An application or window that is not there yet may still come.
pub fn wait(
    clock: &dyn Clock,
    target: &Target,
    condition: &Condition,
    longest: Duration,
    mut ask: impl FnMut(Ask) -> Result<Answer, Refusal>,
) -> Result<Answer, Refusal> {
    let started = clock.ticks();
    let longest = Millis::try_from(longest.as_millis()).unwrap_or(Millis::MAX);
    loop {
        let last = match ask(condition.ask(target)) {
            Ok(answer) => match condition.check(answer) {
                Ok(answer) => return Ok(answer),
                Err(why) => why,
            },
            Err(why) if matches!(why.code, Code::AppNotFound | Code::WindowNotFound | Code::WindowStale) => why.message,
            Err(why) => return Err(why),
        };
        if clock.ticks().saturating_sub(started) >= longest {
            let message = format!("nothing of the kind after {longest} ms: {last}");
            return Err(Refusal::new(Code::WaitTimeout, message));
        }
        clock.wait(POLL);
    }
}
