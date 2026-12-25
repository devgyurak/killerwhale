//! Why something was not done, with a code for programs and next steps for agents.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    AppNotFound,
    AppBlocked,
    AppLaunchFailed,
    SystemShortcutBlocked,
    WindowNotFound,
    WindowNotFocused,
    BackgroundUnavailable,
    WindowStale,
    UnsupportedCapability,
    PermissionDenied,
    ScreenLocked,
    ElementNotFound,
    ElementNotClickable,
    ElementNotEnabled,
    ActionNotSupported,
    ValueNotSettable,
    InvalidArgument,
    ActionTimeout,
    VerificationFailed,
    ScreenshotFailed,
    AccessibilityError,
    WaitTimeout,
    /// Something of killerwhale itself is in the way.
    NotReady,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct Refusal {
    pub code: Code,
    pub message: String,
    /// The input may have arrived although something went wrong afterwards.
    #[serde(default)]
    pub may_have_happened: bool,
}

/// Agents follow what they are told here, so taking the user's screen must stay a decision of the user.
const WITH_CONSENT: &str = "If only input in the foreground can do it, stop and tell the user what needs it. Ask before \
    you retry with `--restore-window`: it brings the app forward and takes over screen, keyboard, and pointer. Never \
    add it on your own.";
const LOOK_AGAIN: &str =
    "Run `kw computer get-app-state --app <app> --json` and use an element index from the fresh tree.";

impl Refusal {
    #[must_use]
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), may_have_happened: false }
    }

    #[must_use]
    pub fn after_input(mut self) -> Self {
        self.may_have_happened = true;
        self
    }

    /// What an agent should do now.
    #[must_use]
    pub fn next_steps(&self) -> Vec<&'static str> {
        let mut steps = Vec::new();
        if self.may_have_happened {
            steps.push(
                "The input may already have been delivered. Run `kw computer get-app-state --app <app> --json` and check \
                 whether it took effect before you retry.",
            );
        }
        steps.extend_from_slice(match self.code {
            Code::AppNotFound => &[
                "Run `kw computer list-apps --json` and retry with the exact name or bundle ID.",
                "For a website or web app, choose the browser window that shows it: `--app` names applications of the desktop.",
                "If the app is not running, start it with `kw computer launch-app <app>` on macOS; on Linux ask the user to.",
            ],
            Code::AppBlocked => &["Do not go on with this app. Choose another one, or ask the user to do it."],
            Code::AppLaunchFailed => &["Check the name with the user. Do not start it with `open`, which takes the focus."],
            Code::SystemShortcutBlocked => &[
                "Do not retry it. Reach the goal with a button or a menu item, or ask the user to do it.",
                "Add `--allow-system-shortcut` only when the user has asked for this very shortcut.",
            ],
            Code::WindowNotFound => &[
                "Run `kw computer list-windows --app <app> --json` and choose one of the listed windows.",
                "If there is none, ask the user to open one. Do not add `--restore-window` on your own.",
            ],
            Code::WindowNotFocused if self.may_have_happened => &[],
            Code::WindowNotFocused => &[
                "The window did not come to the front, so do not retry with `--restore-window`. Ask the user to bring it \
                 forward, or use `set-value` or `type-text --element-index`.",
            ],
            Code::BackgroundUnavailable => &[
                "Nothing was sent. Use `set-value`, `type-text --element-index`, `click --element-index`, or \
                 `perform-secondary-action` if one fits.",
                WITH_CONSENT,
            ],
            Code::WindowStale => &["Run `kw computer list-windows --app <app> --json` and choose a current window."],
            Code::UnsupportedCapability => {
                &["Run `kw computer capabilities --json` and choose something this desktop can do."]
            }
            Code::PermissionDenied => &[
                "Run `kw computer permissions` and ask the user to allow what is missing, then retry.",
                "Do not retry before that.",
            ],
            Code::ScreenLocked => &["Nothing is missing. Ask the user to unlock the screen, then look again before you act."],
            Code::ElementNotFound => {
                &[LOOK_AGAIN, "Do not guess indexes, and do not keep them after the window has changed."]
            }
            Code::ElementNotClickable => &[
                "Nothing was sent. Answer or close what covers the element, or scroll it into view, then look again.",
                "Otherwise choose its parent or a child with a place on the screen.",
            ],
            Code::ElementNotEnabled => &[
                "Nothing was sent. Do what enables the element first, and act once its line no longer says `disabled`.",
                "Do not click it by coordinates instead.",
            ],
            Code::ActionNotSupported => &[
                "Use one of the actions that the element lists in a fresh `get-app-state`, or `click` or `set-value`.",
            ],
            Code::ValueNotSettable => {
                &["Choose an element that takes text, or click it and type once it has the focus."]
            }
            Code::InvalidArgument => &["Fix the arguments as the message says. Do not retry the same command."],
            Code::ActionTimeout => &["Wait a few seconds, then look again. If the app stays unresponsive, tell the user."],
            Code::VerificationFailed => &[
                "Look again and check which element holds the value. Do not repeat the same `set-value`.",
                "For text, click the field, select all, and use `type-text`.",
            ],
            Code::ScreenshotFailed => &["Go on with `--no-screenshot` if the tree is enough."],
            Code::AccessibilityError => &[
                "Run `kw computer capabilities --json` to see whether this desktop can be used.",
                "Do not repeat the same action while nothing has changed.",
            ],
            Code::NotReady => &["Stop and tell the user what the message says. Do not retry before the user has set it right."],
            Code::WaitTimeout => &[
                "Run `kw computer get-app-state --app <app> --json` to see what the app shows now.",
                "Wait again only if it is still working. Otherwise wait for text that the tree really shows.",
            ],
        });
        steps
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::before_it_was_sent(Refusal::new(Code::WindowNotFocused, "it stayed behind"), "The window did not come")]
    #[case::afterwards(Refusal::new(Code::WindowNotFocused, "it went away").after_input(), "The input may already")]
    #[case::no_focus(Refusal::new(Code::BackgroundUnavailable, "needs keys"), "Nothing was sent")]
    fn given_refusal_when_an_agent_asks_what_next_then_the_first_step_fits(
        #[case] given: Refusal,
        #[case] start: &str,
    ) {
        // Given
        let refusal = given;
        // When
        let steps = refusal.next_steps();
        // Then
        assert!(steps[0].starts_with(start), "{steps:?}");
    }

    #[test]
    fn given_code_when_written_then_it_is_the_name_orca_uses() {
        // Given
        let code = Code::BackgroundUnavailable;
        // When
        let written = serde_json::to_string(&code).unwrap();
        // Then
        assert_eq!(written, "\"background_unavailable\"");
    }
}
