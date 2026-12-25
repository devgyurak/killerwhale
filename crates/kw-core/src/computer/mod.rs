//! Computer use: agents read and operate the windows of other applications, in the background where that is possible.
//! What is asked and answered is here; `kw_app::computer` decides, and an adapter talks to the desktop.

pub mod keys;
pub mod refusal;
pub mod safety;
pub mod tree;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use refusal::{Code, Refusal};

/// In points of the screen, from its upper left corner.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Rect {
    #[must_use]
    pub fn center(&self) -> Point {
        Point { x: self.x + self.width / 2.0, y: self.y + self.height / 2.0 }
    }

    #[must_use]
    pub fn contains(&self, point: Point) -> bool {
        let within = |at: f64, start: f64, length: f64| at >= start && at < start + length;
        within(point.x, self.x, self.width) && within(point.y, self.y, self.height)
    }

    /// None when an application has answered something that is no number.
    #[must_use]
    pub fn read(x: f64, y: f64, width: f64, height: f64) -> Option<Self> {
        [x, y, width, height].iter().all(|side| side.is_finite()).then_some(Self { x, y, width, height })
    }

    /// The part both have, if there is any.
    #[must_use]
    pub fn common(&self, other: &Self) -> Option<Self> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let width = (self.x + self.width).min(other.x + other.width) - x;
        let height = (self.y + self.height).min(other.y + other.height) - y;
        (width > 0.0 && height > 0.0).then_some(Self { x, y, width, height })
    }
}

/// Text of an application on one line, without anything that a terminal would obey.
#[must_use]
pub fn plain(text: &str) -> String {
    text.chars().map(|char| if char.is_control() { ' ' } else { char }).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub name: String,
    /// The bundle identifier. Linux has none.
    pub id: Option<String>,
    pub pid: u32,
    /// Without an icon in the Dock.
    #[serde(default)]
    pub is_accessory: bool,
    #[serde(default)]
    pub is_in_front: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// Linux has none.
    pub id: Option<u64>,
    pub index: usize,
    pub title: String,
    pub frame: Rect,
    /// The one its application takes keys for.
    pub is_main: bool,
    pub is_minimized: bool,
    /// Not to be seen now: minimized, hidden, or on another desktop.
    pub is_off_screen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowChoice {
    Id(u64),
    Index(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// A bundle identifier, a name, or `pid:<number>`.
    pub app: String,
    pub window: Option<WindowChoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PictureFormat {
    #[default]
    Png,
    Jpeg,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PictureWish {
    pub format: PictureFormat,
    /// At most so many pixels per point.
    pub scale: Option<f64>,
    pub longest_edge: Option<u32>,
}

/// What to tell about the window, after an action as well.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Look {
    /// Only this element and what is in it.
    pub element: Option<usize>,
    pub query: Option<String>,
    pub most: Option<usize>,
    pub picture: Option<PictureWish>,
    /// Everything, even if little has changed.
    pub full_tree: bool,
    /// Brings the window to the front, which the user has to agree to.
    pub restore: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Element(usize),
    /// In points from the upper left corner of the window.
    Point(Point),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Click {
        place: Place,
        button: Button,
        count: u8,
        modifiers: Option<String>,
    },
    /// One of the actions the element lists.
    Perform {
        element: usize,
        action: String,
    },
    SetValue {
        element: usize,
        value: String,
    },
    /// Into an element, or where the application has its focus.
    Type {
        element: Option<usize>,
        text: String,
    },
    Press {
        key: String,
        allow_system: bool,
    },
    Hotkey {
        keys: String,
        allow_system: bool,
    },
    Paste {
        text: String,
    },
    Scroll {
        place: Place,
        direction: Direction,
        pages: f64,
    },
    Drag {
        from: Place,
        to: Place,
    },
}

/// Names only: what agents type may be secret.
impl std::fmt::Debug for Act {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl Act {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Click { .. } => "click",
            Self::Perform { .. } => "perform-secondary-action",
            Self::SetValue { .. } => "set-value",
            Self::Type { .. } => "type-text",
            Self::Press { .. } => "press-key",
            Self::Hotkey { .. } => "hotkey",
            Self::Paste { .. } => "paste-text",
            Self::Scroll { .. } => "scroll",
            Self::Drag { .. } => "drag",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Accessibility,
    Screenshots,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    Capabilities,
    Permissions {
        /// Asks the user for those that are missing.
        request: bool,
        only: Option<Permission>,
    },
    Apps,
    Launch {
        app: String,
        activate: bool,
    },
    Windows {
        app: String,
    },
    State {
        target: Target,
        look: Look,
    },
    Act {
        target: Target,
        act: Act,
        look: Look,
    },
}

/// What this desktop lets us do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools, reason = "independent abilities, listed for agents")]
pub struct Capabilities {
    pub platform: String,
    pub provider: String,
    pub launch: bool,
    pub window_ids: bool,
    pub screenshots: bool,
    /// Keys and clicks reach a window that is not in front.
    pub background_input: bool,
    /// With the window in front.
    pub pointer: bool,
    pub keyboard: bool,
    pub clipboard: bool,
    /// Why something is missing and what would help.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Grant {
    Granted,
    NotGranted,
    /// This system does not ask for it.
    NotNeeded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    pub accessibility: Grant,
    pub screenshots: Grant,
    /// The program the user has to allow.
    pub program: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    /// The application the user works in has stayed in front.
    Background,
    Foreground,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    Accessibility,
    Synthetic,
    Clipboard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Property {
    FocusedText,
    ElementText,
    Selection,
    Value,
    ScrollPosition,
}

/// Why nobody can say that it worked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Doubt {
    SyntheticInput,
    ClipboardPaste,
    AccessibilityActionUnasserted,
    ReadbackUnsupported,
    WindowChanged,
    /// Everything looked the same a second later.
    SuspectedNoop,
    TextMismatch,
    ScrollDirectionMismatch,
    /// A list, tab, or button had the focus.
    FocusNotTextField,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Verification {
    Verified { property: Property },
    Unverified { reason: Doubt },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Scrolled {
    /// Between 0 and 1.
    pub before: f64,
    pub after: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub way: Way,
    pub action: String,
    pub delivery: Delivery,
    pub verification: Verification,
    pub scrolled: Option<Scrolled>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    pub path: PathBuf,
    pub format: PictureFormat,
    pub width: u32,
    pub height: u32,
    /// Pixels per point of the window: divide by this to get the place for a click.
    pub scale: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Pictured {
    Captured(Picture),
    /// The caller did not want one.
    Skipped,
    /// The rest is still right.
    Failed(Refusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub changed: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub app: App,
    pub window: Window,
    /// One element per line, with its index in front.
    pub tree: String,
    pub element_count: usize,
    pub focused: Option<usize>,
    pub disabled: Vec<usize>,
    /// Those that the query was looking for.
    #[serde(default)]
    pub matches: Vec<usize>,
    /// The tree is only this element and what is in it.
    pub root: Option<usize>,
    /// The tree lists only what has changed since the last time.
    pub changes: Option<Changes>,
    /// Some elements are missing because there are too many.
    pub is_truncated: bool,
    pub picture: Pictured,
    /// After an action.
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Capabilities(Capabilities),
    Permissions(Permissions),
    Apps(Vec<App>),
    Launched {
        app: App,
        /// False when it was running already.
        is_new: bool,
        delivery: Delivery,
    },
    Windows {
        app: App,
        windows: Vec<Window>,
    },
    State(Box<State>),
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const ROOM: Rect = Rect { x: 10.0, y: 20.0, width: 100.0, height: 50.0 };

    #[rstest]
    #[case::numbers(100.0, Some(ROOM))]
    #[case::no_number(f64::NAN, None)]
    #[case::endless(f64::INFINITY, None)]
    fn given_sides_from_an_application_when_read_then_only_numbers_make_a_rectangle(
        #[case] width: f64,
        #[case] expected: Option<Rect>,
    ) {
        // Given
        let (x, y, height) = (10.0, 20.0, 50.0);
        // When
        let read = Rect::read(x, y, width, height);
        // Then
        assert_eq!(read, expected);
    }

    #[rstest]
    #[case::corner(10.0, 20.0, true)]
    #[case::inside(60.0, 45.0, true)]
    #[case::right_edge(110.0, 45.0, false)]
    #[case::above(60.0, 19.9, false)]
    fn given_rectangle_when_asked_for_a_point_then_its_far_edges_are_outside(
        #[case] x: f64,
        #[case] y: f64,
        #[case] expected: bool,
    ) {
        // Given
        let point = Point { x, y };
        // When
        let is_inside = ROOM.contains(point);
        // Then
        assert_eq!(is_inside, expected);
    }

    #[test]
    fn given_two_rectangles_when_they_overlap_then_the_common_part_is_known() {
        // Given
        let beside = Rect { x: 110.0, ..ROOM };
        let over = Rect { x: 60.0, y: 0.0, width: 100.0, height: 30.0 };
        // When
        let common = (ROOM.common(&beside), ROOM.common(&over));
        // Then
        assert_eq!(common, (None, Some(Rect { x: 60.0, y: 20.0, width: 50.0, height: 10.0 })));
    }

    #[test]
    fn given_text_to_type_when_an_action_is_logged_then_the_text_is_not_in_it() {
        // Given
        let act = Act::Type { element: Some(3), text: "hunter2".to_owned() };
        // When
        let logged = format!("{act:?}");
        // Then
        assert_eq!(logged, "type-text");
    }
}
