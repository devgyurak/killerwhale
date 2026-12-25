//! What a desktop has to offer. One implementation per system.

use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use std::collections::BTreeSet;

use kw_core::computer::keys::{Chord, Modifier, Platform};
use kw_core::computer::tree::Node;
use kw_core::computer::{
    App, Button, Capabilities, Direction, Permission, Permissions, Picture, PictureWish, Point, Refusal, Window,
};

/// At most so much of a window is read at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub nodes: usize,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reading {
    /// Parents before their children.
    pub nodes: Vec<Node>,
    pub focused: Option<u64>,
}

/// The text of a field. Positions count characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldText {
    pub text: String,
    /// None when the system does not tell where the caret is.
    pub selection: Option<Range<usize>>,
}

/// An application that does not run yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub id: Option<String>,
}

/// What the pointer does, in points of the screen.
#[derive(Debug, Clone, PartialEq)]
pub enum Gesture {
    Click { at: Point, button: Button, count: u8, modifiers: BTreeSet<Modifier> },
    Drag { from: Point, to: Point },
    Wheel { at: Point, direction: Direction, pages: f64 },
}

impl Gesture {
    /// Where the button goes down and up.
    pub fn places(&self) -> impl Iterator<Item = Point> {
        let (first, last) = match self {
            Self::Click { at, .. } | Self::Wheel { at, .. } => (*at, None),
            Self::Drag { from, to } => (*from, Some(*to)),
        };
        std::iter::once(first).chain(last)
    }
}

/// Where the input goes, and whether the user has agreed that this window is in front.
#[derive(Debug, Clone, Copy)]
pub struct Aim<'a> {
    pub pid: u32,
    pub window: &'a Window,
    pub is_in_front: bool,
}

/// Every call may talk to another application, and gives up by itself when that one hangs.
///
/// Input for a window that is not in front is refused with `BackgroundUnavailable` before anything is sent when this
/// desktop cannot deliver it there.
pub trait Desktop {
    fn platform(&self) -> Platform;
    fn capabilities(&self) -> Capabilities;
    fn permissions(&self) -> Permissions;
    /// Asks the user, or opens the settings where they can allow it.
    fn request(&self, permission: Permission) -> Result<(), Refusal>;

    /// The one in front comes first.
    fn apps(&self) -> Result<Vec<App>, Refusal>;
    /// Which application a name or path would start. None when there is no such one.
    fn installed(&self, app: &str) -> Option<Installed>;
    /// Returns when it runs.
    fn launch(&self, app: &str, activate: bool) -> Result<App, Refusal>;
    fn app_in_front(&self) -> Option<u32>;
    fn windows(&self, pid: u32) -> Result<Vec<Window>, Refusal>;
    /// Brings it to the front and gives it the keys.
    fn restore(&self, pid: u32, window: &Window) -> Result<(), Refusal>;

    /// All of a window, or an element and what is in it.
    fn read(&self, pid: u32, window: &Window, root: Option<u64>, limits: Limits) -> Result<Reading, Refusal>;
    /// The element as it is now, without what is in it. None when it is gone.
    fn element(&self, element: u64) -> Result<Option<Node>, Refusal>;
    /// Elements that nobody asks for any more.
    fn keep_only(&self, elements: &HashSet<u64>);
    /// The element that takes the keys of the application, when it is in this window. There is one focus for all windows.
    fn focused(&self, pid: u32, window: &Window) -> Option<u64>;

    fn press(&self, element: u64) -> Result<(), Refusal>;
    /// By the name in `Node::actions`.
    fn perform(&self, element: u64, action: &str) -> Result<(), Refusal>;
    /// Selects a row. False when its list has no such thing.
    fn select(&self, element: u64) -> Result<bool, Refusal>;
    fn scroll_into_view(&self, element: u64) -> Result<(), Refusal>;
    fn set_value(&self, element: u64, value: &str) -> Result<(), Refusal>;
    /// None when it does not tell.
    fn field_text(&self, element: u64) -> Option<FieldText>;
    /// In place of what is selected. `ValueNotSettable` when only keys work there.
    fn insert_text(&self, element: u64, text: &str) -> Result<(), Refusal>;
    /// Between 0 and 1.
    fn scroll_position(&self, element: u64, is_vertical: bool) -> Option<f64>;
    /// False when only the wheel would do.
    fn scroll(&self, element: u64, direction: Direction, pages: f64) -> Result<bool, Refusal>;

    fn point(&self, aim: Aim<'_>, gesture: &Gesture) -> Result<(), Refusal>;
    fn keys(&self, aim: Aim<'_>, chord: &Chord) -> Result<(), Refusal>;
    fn type_text(&self, aim: Aim<'_>, text: &str) -> Result<(), Refusal>;
    /// Through the clipboard, which holds afterwards what it held before.
    fn paste(&self, aim: Aim<'_>, text: &str) -> Result<(), Refusal>;

    fn picture(&self, window: &Window, wish: PictureWish, file: &Path) -> Result<Picture, Refusal>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_drag_when_asked_for_its_places_then_the_end_counts_as_well() {
        // Given
        let (from, to) = (Point { x: 1.0, y: 2.0 }, Point { x: 30.0, y: 40.0 });
        // When
        let places: Vec<_> = Gesture::Drag { from, to }.places().collect();
        // Then
        assert_eq!(places, [Point { x: 1.0, y: 2.0 }, Point { x: 30.0, y: 40.0 }]);
    }
}
