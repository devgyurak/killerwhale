//! macOS: the accessibility interface, events of Core Graphics, and ScreenCaptureKit.

mod apps;
mod ax;
mod capture;
mod identity;
mod input;
mod permissions;
mod tree;

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use kw_app::computer::{Aim, Desktop, FieldText, Gesture, Installed, Limits, Reading};
use kw_core::computer::keys::{Chord, Platform};
use kw_core::computer::tree::Node;
use kw_core::computer::{
    App, Capabilities, Code, Direction, Permission, Permissions, Picture, PictureWish, Point, Refusal, Window,
};
use objc2_app_kit::NSApplicationActivationOptions;

use self::ax::{Element, Value, frame};
pub use self::identity::stand_alone;
use self::tree::{Known, PRESSES};

/// Browsers and what is built with them build their elements only when somebody asks for them this way.
const CHROMIUM: &[&str] = &[
    "com.google.chrome",
    "org.chromium.",
    "com.microsoft.edgemac",
    "com.brave.browser",
    "com.operasoftware.",
    "com.vivaldi.",
    "com.electron.",
    "com.github.electron",
    "com.tinyspeck.slackmacgap",
    "com.spotify.client",
    "com.hnc.discord",
    "com.microsoft.teams2",
    "notion.id",
];
/// Until a browser has built its elements.
const WAKING: Duration = Duration::from_millis(500);
const RESTORING: Duration = Duration::from_millis(100);
const RESTORE_TRIES: u32 = 10;
/// Menus lie at this height and above it.
const MENUS: i64 = 101;
/// How far above a row its list may be.
const ROW_PARENTS: usize = 4;

#[derive(Default)]
pub struct Mac {
    known: RefCell<Known>,
    /// Applications that were asked to build their elements.
    awake: RefCell<HashSet<u32>>,
}

/// Units of UTF-16, as macOS counts, as characters.
fn chars_before(text: &str, units: usize) -> usize {
    let mut seen = 0;
    text.chars()
        .take_while(|char| {
            seen += char.len_utf16();
            seen <= units
        })
        .count()
}

fn gone() -> Refusal {
    Refusal::new(Code::ElementNotFound, "the element no longer exists; run get-app-state again")
}

fn not_settable(why: &str) -> Refusal {
    Refusal::new(Code::ValueNotSettable, why)
}

fn is_chromium(pid: u32) -> bool {
    let id = apps::application(pid).and_then(|app| app.bundleIdentifier()).map(|id| id.to_string().to_lowercase());
    id.is_some_and(|id| CHROMIUM.iter().any(|known| id.starts_with(known)))
}

/// Firefox and its relatives.
fn is_gecko(pid: u32) -> bool {
    let place = apps::application(pid).and_then(|app| app.bundleURL()).and_then(|url| url.path());
    place.is_some_and(|place| Path::new(&place.to_string()).join("Contents/MacOS/XUL").exists())
}

impl Mac {
    fn element_of(&self, number: u64) -> Result<Element, Refusal> {
        self.known.borrow().get(number).cloned().ok_or_else(gone)
    }

    fn application(&self, pid: u32) -> Result<Element, Refusal> {
        permissions::check()?;
        let app = Element::application(pid);
        if self.awake.borrow_mut().insert(pid) {
            let asked = if is_chromium(pid) {
                app.set_switch("AXManualAccessibility", true)
            } else if is_gecko(pid) {
                app.set_switch("AXEnhancedUserInterface", true)
            } else {
                return Ok(app);
            };
            // Without it there is less to see, but no reason to give up.
            if asked.is_ok() {
                sleep(WAKING);
            }
        }
        Ok(app)
    }

    fn windows_of(&self, pid: u32) -> Result<Vec<(Element, Window)>, Refusal> {
        let app = self.application(pid)?;
        let main = app.element("AXMainWindow");
        let shown: HashSet<u64> =
            apps::on_screen().into_iter().filter(|shown| shown.pid == pid).map(|shown| shown.id).collect();
        let mut windows = Vec::new();
        for (index, element) in app.elements("AXWindows")?.into_iter().enumerate() {
            // One that is being closed.
            let Ok(values) = element.get_all(&["AXTitle", "AXPosition", "AXSize", "AXMinimized"]) else { continue };
            let [title, position, size, minimized] = values.try_into().unwrap_or_default();
            let id = element.window_id();
            let window = Window {
                id,
                index,
                title: title.and_then(Value::into_text).unwrap_or_default(),
                frame: frame(position, size).unwrap_or_default(),
                is_main: main.as_ref() == Some(&element),
                is_minimized: minimized == Some(Value::Switch(true)),
                is_off_screen: id.is_none_or(|id| !shown.contains(&id)),
            };
            windows.push((element, window));
        }
        Ok(windows)
    }

    fn window_element(&self, pid: u32, wanted: &Window) -> Result<Element, Refusal> {
        let is_wanted = |window: &Window| match wanted.id {
            Some(id) => window.id == Some(id),
            None => window.index == wanted.index && window.title == wanted.title,
        };
        let found = self.windows_of(pid)?.into_iter().find(|(_, window)| is_wanted(window));
        found.map(|(element, _)| element).ok_or_else(|| Refusal::new(Code::WindowStale, "the window no longer exists"))
    }

    /// Input for an application goes to the window that it takes keys for.
    fn check_keys(&self, aim: Aim<'_>) -> Result<(), Refusal> {
        let window = self.window_element(aim.pid, aim.window)?;
        let app = Element::application(aim.pid);
        // The main window gets them only while no panel has taken them.
        let taker = app.element("AXFocusedWindow").or_else(|| app.element("AXMainWindow"));
        // A sheet belongs to its window.
        let has_keys = taker.is_some_and(|taker| taker == window || taker.window() == window);
        if aim.is_in_front {
            return Self::check_front(aim, has_keys);
        }
        if has_keys {
            return Ok(());
        }
        let message = "the application takes keys for another of its windows, so nothing was sent";
        Err(Refusal::new(Code::BackgroundUnavailable, message))
    }

    /// Whether the pointer would reach this window there. What nobody can tell counts as covered.
    fn is_reached(&self, aim: Aim<'_>, at: Point) -> bool {
        let is_it = apps::window_at(at).is_some_and(|top| {
            // A menu that is open belongs to the window that was used last, which is in front.
            Some(top.id) == aim.window.id || top.pid == aim.pid && top.layer >= MENUS
        });
        // Some programs lay a window over everything that lets the pointer through.
        is_it
            || Element::at(at)
                .filter(|hit| hit.pid() == Some(aim.pid))
                .is_some_and(|hit| self.window_element(aim.pid, aim.window).is_ok_and(|window| hit.window() == window))
    }

    fn check_front(aim: Aim<'_>, has_window: bool) -> Result<(), Refusal> {
        if apps::in_front() == Some(aim.pid) && has_window {
            return Ok(());
        }
        Err(Refusal::new(Code::WindowNotFocused, "another window has come to the front, so nothing was sent"))
    }
}

impl Desktop for Mac {
    fn platform(&self) -> Platform {
        Platform::MacOs
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            platform: "macos".to_owned(),
            provider: "accessibility".to_owned(),
            launch: true,
            window_ids: true,
            screenshots: true,
            background_input: true,
            pointer: true,
            keyboard: true,
            clipboard: true,
            notes: vec![
                "Keys reach the window with the focus of an app that is not in front. The pointer needs --restore-window."
                    .to_owned(),
            ],
        }
    }

    fn permissions(&self) -> Permissions {
        permissions::all()
    }

    fn request(&self, permission: Permission) -> Result<(), Refusal> {
        permissions::request(permission);
        Ok(())
    }

    fn apps(&self) -> Result<Vec<App>, Refusal> {
        Ok(apps::running())
    }

    fn installed(&self, app: &str) -> Option<Installed> {
        apps::installed(app)
    }

    fn launch(&self, app: &str, activate: bool) -> Result<App, Refusal> {
        apps::launch(app, activate)
    }

    fn app_in_front(&self) -> Option<u32> {
        apps::in_front()
    }

    fn windows(&self, pid: u32) -> Result<Vec<Window>, Refusal> {
        Ok(self.windows_of(pid)?.into_iter().map(|(_, window)| window).collect())
    }

    fn restore(&self, pid: u32, window: &Window) -> Result<(), Refusal> {
        let element = self.window_element(pid, window)?;
        let app = Element::application(pid);
        let running =
            apps::application(pid).ok_or_else(|| Refusal::new(Code::AppNotFound, "the application has ended"))?;
        running.unhide();
        // Each of these helps with some applications, and whether it worked is looked at below.
        let _ = element.set_switch("AXMinimized", false);
        running.activateWithOptions(NSApplicationActivationOptions::empty());
        let _ = app.set_switch("AXFrontmost", true);
        let _ = element.perform("AXRaise");
        let _ = element.set_switch("AXMain", true);
        let _ = element.set_switch("AXFocused", true);
        for _ in 0..RESTORE_TRIES {
            sleep(RESTORING);
            let has_window =
                ["AXFocusedWindow", "AXMainWindow"].iter().any(|name| app.element(name).as_ref() == Some(&element));
            if apps::in_front() == Some(pid) && has_window {
                return Ok(());
            }
        }
        Err(Refusal::new(Code::WindowNotFocused, "the window did not come to the front, so nothing was sent"))
    }

    fn read(&self, pid: u32, window: &Window, root: Option<u64>, limits: Limits) -> Result<Reading, Refusal> {
        let root = match root {
            Some(root) => self.element_of(root)?,
            None => self.window_element(pid, window)?,
        };
        let mut reading = tree::read(&mut self.known.borrow_mut(), &root, limits)?;
        let focused = Element::application(pid).element("AXFocusedUIElement");
        let known = self.known.borrow();
        let is_focused = |node: &&Node| known.get(node.element) == focused.as_ref();
        reading.focused = focused.as_ref().and_then(|_| reading.nodes.iter().find(is_focused)).map(|node| node.element);
        Ok(reading)
    }

    fn element(&self, element: u64) -> Result<Option<Node>, Refusal> {
        tree::read_again(&self.known.borrow(), element)
    }

    fn keep_only(&self, elements: &HashSet<u64>) {
        self.known.borrow_mut().keep_only(elements);
    }

    fn focused(&self, pid: u32, window: &Window) -> Option<u64> {
        let element = Element::application(pid).element("AXFocusedUIElement")?;
        if self.window_element(pid, window).ok()? != element.window() {
            return None;
        }
        Some(self.known.borrow_mut().number(&element))
    }

    fn press(&self, element: u64) -> Result<(), Refusal> {
        let element = self.element_of(element)?;
        let actions = element.actions();
        let press = PRESSES.iter().find(|press| actions.iter().any(|action| action == *press));
        element.perform(press.ok_or_else(|| Refusal::new(Code::ActionNotSupported, "the element cannot be pressed"))?)
    }

    fn perform(&self, element: u64, action: &str) -> Result<(), Refusal> {
        let element = self.element_of(element)?;
        let own = tree::own_actions(&element).into_iter().find(|(name, _)| name == action);
        let (_, action) =
            own.ok_or_else(|| Refusal::new(Code::ActionNotSupported, "the element has no such action"))?;
        element.perform(&action)
    }

    fn select(&self, element: u64) -> Result<bool, Refusal> {
        let row = self.element_of(element)?;
        let parents = std::iter::successors(row.element("AXParent"), |above| above.element("AXParent"));
        let list = parents.take(ROW_PARENTS).find(|above| above.is_settable("AXSelectedRows"));
        if let Some(list) = list {
            // Others are not selected any more, as after a click.
            return list.set_elements("AXSelectedRows", &[&row]).map(|()| true);
        }
        if row.is_settable("AXSelected") {
            return row.set_switch("AXSelected", true).map(|()| true);
        }
        Ok(false)
    }

    fn scroll_into_view(&self, element: u64) -> Result<(), Refusal> {
        self.element_of(element)?.perform("AXScrollToVisible")
    }

    fn set_value(&self, element: u64, value: &str) -> Result<(), Refusal> {
        let element = self.element_of(element)?;
        let invalid = |what: &str| Refusal::new(Code::InvalidArgument, format!("this element takes {what}"));
        match element.get("AXValue")? {
            Some(Value::Number(_)) => {
                let number = match value.trim() {
                    "true" => 1.0,
                    "false" => 0.0,
                    value => value
                        .parse()
                        .ok()
                        .filter(|number: &f64| number.is_finite())
                        .ok_or_else(|| invalid("a number"))?,
                };
                element.set_number("AXValue", number)
            }
            Some(Value::Switch(_)) => {
                let is_on = match value.trim() {
                    "1" | "true" => true,
                    "0" | "false" => false,
                    _ => return Err(invalid("true or false")),
                };
                element.set_switch("AXValue", is_on)
            }
            Some(Value::Text(_)) | None => element.set_text("AXValue", value),
            Some(_) => Err(not_settable("this value cannot be written")),
        }
    }

    fn field_text(&self, element: u64) -> Option<FieldText> {
        let element = self.element_of(element).ok()?;
        let Some(Value::Text(text)) = element.get("AXValue").ok()? else { return None };
        let selection = match element.get("AXSelectedTextRange").ok()? {
            Some(Value::Range(start, end)) => Some(chars_before(&text, start)..chars_before(&text, end)),
            _ => None,
        };
        Some(FieldText { text, selection })
    }

    fn insert_text(&self, element: u64, text: &str) -> Result<(), Refusal> {
        let element = self.element_of(element)?;
        // Chromium says that it did, and does nothing.
        if element.pid().is_none_or(is_chromium) || !element.is_settable("AXSelectedText") {
            return Err(not_settable(
                "text can only be typed there; click the element first, then use type-text without it",
            ));
        }
        if !element.is_on("AXFocused") && element.is_settable("AXFocused") {
            element.set_switch("AXFocused", true)?;
        }
        element.set_text("AXSelectedText", text)
    }

    fn scroll_position(&self, element: u64, is_vertical: bool) -> Option<f64> {
        let area = self.element_of(element).ok()?;
        match scroll_bar(&area, is_vertical)?.get("AXValue").ok()? {
            Some(Value::Number(position)) => Some(position),
            _ => None,
        }
    }

    fn scroll(&self, element: u64, direction: Direction, pages: f64) -> Result<bool, Refusal> {
        let area = self.element_of(element)?;
        let is_vertical = matches!(direction, Direction::Up | Direction::Down);
        let is_forward = matches!(direction, Direction::Down | Direction::Right);
        if let Some(bar) = scroll_bar(&area, is_vertical)
            && let Some(Value::Number(now)) = bar.get("AXValue")?
            && let Some(page) = page(&area, is_vertical)
            && bar.is_settable("AXValue")
        {
            let way = if is_forward { pages * page } else { -pages * page };
            bar.set_number("AXValue", (now + way).clamp(0.0, 1.0))?;
            return Ok(true);
        }
        let action = match direction {
            Direction::Up => "AXScrollUpByPage",
            Direction::Down => "AXScrollDownByPage",
            Direction::Left => "AXScrollLeftByPage",
            Direction::Right => "AXScrollRightByPage",
        };
        if !area.actions().iter().any(|own| own == action) {
            return Ok(false);
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "the flow allows up to 100 pages")]
        let times = pages.round().max(1.0) as u32;
        for time in 0..times {
            area.perform(action).map_err(|why| if time > 0 { why.after_input() } else { why })?;
        }
        Ok(true)
    }

    fn point(&self, aim: Aim<'_>, gesture: &Gesture) -> Result<(), Refusal> {
        permissions::check()?;
        if !aim.is_in_front {
            let message = "the pointer reaches only a window in front, so nothing was sent";
            return Err(Refusal::new(Code::BackgroundUnavailable, message));
        }
        Self::check_front(aim, true)?;
        if !gesture.places().all(|at| self.is_reached(aim, at)) {
            let message = "another window covers that place, so nothing was sent";
            return Err(Refusal::new(Code::WindowNotFocused, message));
        }
        input::point(gesture)
    }

    fn keys(&self, aim: Aim<'_>, chord: &Chord) -> Result<(), Refusal> {
        self.check_keys(aim)?;
        input::keys(aim.pid, chord)
    }

    fn type_text(&self, aim: Aim<'_>, text: &str) -> Result<(), Refusal> {
        self.check_keys(aim)?;
        input::text(aim.pid, text, || self.check_keys(aim))
    }

    fn paste(&self, aim: Aim<'_>, text: &str) -> Result<(), Refusal> {
        self.check_keys(aim)?;
        input::paste(aim.pid, text)
    }

    fn picture(&self, window: &Window, wish: PictureWish, file: &Path) -> Result<Picture, Refusal> {
        let id = window.id.ok_or_else(|| Refusal::new(Code::ScreenshotFailed, "the window has no number"))?;
        let is_own = apps::on_screen().iter().any(|shown| shown.id == id && shown.pid == std::process::id());
        if !is_own && !permissions::has_screenshots() {
            let message = "macOS does not allow killerwhale to take pictures of windows yet";
            return Err(Refusal::new(Code::PermissionDenied, message));
        }
        crate::picture::save(&capture::take(id, is_own)?, window.frame.width, wish, file)
    }
}

fn scroll_bar(area: &Element, is_vertical: bool) -> Option<Element> {
    area.element(if is_vertical { "AXVerticalScrollBar" } else { "AXHorizontalScrollBar" })
}

/// How far the bar moves for one page. None when all of it is shown, or nobody tells how long it is.
fn page(area: &Element, is_vertical: bool) -> Option<f64> {
    let length = |element: &Element| match element.get("AXSize").ok()? {
        Some(Value::Size(size)) => Some(if is_vertical { size.height } else { size.width }),
        _ => None,
    };
    let (shown, all) = (length(area)?, length(&area.element("AXContents")?)?);
    (all > shown).then(|| shown / (all - shown))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::start(0, 0)]
    #[case::after_a_pair(3, 2)]
    #[case::end(4, 3)]
    #[case::beyond(9, 3)]
    fn given_position_in_utf_16_when_counting_then_it_is_in_characters(#[case] units: usize, #[case] expected: usize) {
        // Given
        let text = "a😀b";
        // When
        let chars = chars_before(text, units);
        // Then
        assert_eq!(chars, expected);
    }
}
