//! Linux: elements through the accessibility bus, which works in the background and under Wayland. Pointer, keys, and
//! pictures need an X server, and input also the window in front.

mod bus;
mod clipboard;
mod tree;
mod x11;

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use kw_app::computer::{Aim, Desktop, FieldText, Gesture, Installed, Limits, Reading};
use kw_core::computer::keys::{Chord, Key, Modifier, Platform};
use kw_core::computer::tree::{Kind, Node};
use kw_core::computer::{
    App, Capabilities, Code, Direction, Grant, Permission, Permissions, Picture, PictureWish, Rect, Refusal, Window,
};

use self::bus::{Bus, Element, Origin, State};
use self::tree::{Known, PRESSES};
use self::x11::{Shown, X11};

const WINDOWS: &[&str] = &["frame", "window", "dialog", "alert", "file chooser", "color chooser", "font chooser"];
const RESTORING: Duration = Duration::from_millis(100);
const RESTORE_TRIES: u32 = 10;
const PASTE_TIME: Duration = Duration::from_millis(300);
/// To find the focus in a window that nobody has read yet.
const LIMITS: Limits = Limits { nodes: 1200, depth: 64 };
/// Between an element and its window.
const DEEPEST: usize = 64;

#[derive(Default)]
pub struct Linux {
    bus: OnceCell<Bus>,
    x11: OnceCell<Option<X11>>,
    known: RefCell<Known>,
}

fn unsupported(why: &str) -> Refusal {
    Refusal::new(Code::UnsupportedCapability, why)
}

fn gone() -> Refusal {
    Refusal::new(Code::ElementNotFound, "the element no longer exists; run get-app-state again")
}

/// Applications answer false to what they do not do.
fn done(answer: bool, why: &str) -> Result<(), Refusal> {
    if answer { Ok(()) } else { Err(Refusal::new(Code::ActionNotSupported, why)) }
}

impl Linux {
    fn bus(&self) -> Result<&Bus, Refusal> {
        if let Some(bus) = self.bus.get() {
            return Ok(bus);
        }
        let bus = Bus::connect()?;
        Ok(self.bus.get_or_init(|| bus))
    }

    fn x11(&self) -> Option<&X11> {
        self.x11.get_or_init(X11::connect).as_ref()
    }

    fn element_of(&self, number: u64) -> Result<Element, Refusal> {
        self.known.borrow().get(number).cloned().ok_or_else(gone)
    }

    fn application(&self, pid: u32) -> Result<Vec<Element>, Refusal> {
        let bus = self.bus()?;
        let found: Vec<_> = bus.applications()?.into_iter().filter(|app| bus.pid(app) == Some(pid)).collect();
        if found.is_empty() {
            return Err(Refusal::new(Code::AppNotFound, "the application has ended"));
        }
        Ok(found)
    }

    /// The same window as the X server knows it. None when it could be more than one.
    fn shown(&self, pid: u32, title: &str, frame: Rect) -> Option<Shown> {
        let far = |shown: &Shown| {
            let Rect { x, y, width, height } = shown.frame;
            (width - frame.width).abs() + (height - frame.height).abs() + (x - frame.x).abs() + (y - frame.y).abs()
        };
        let of_app = self.x11()?.windows().into_iter().filter(|shown| shown.pid.is_none_or(|own| own == pid));
        let mut same: Vec<_> = of_app.filter(|shown| shown.title == title).map(|shown| (far(&shown), shown)).collect();
        same.sort_by(|a, b| a.0.total_cmp(&b.0));
        let is_clear = same.len() == 1 || same.len() > 1 && same[0].0 < same[1].0;
        same.into_iter().next().filter(|_| is_clear).map(|(_, shown)| shown)
    }

    /// From where the elements of a window count their places.
    fn origin(&self, window: &Element) -> Origin {
        let find = || {
            let bus = self.bus().ok()?;
            if bus.knows_the_screen(window) {
                return Some(Origin::Screen);
            }
            let frame = bus.frame(window, Origin::Window { x: 0.0, y: 0.0 })?;
            let shown = self.shown(bus.pid(window)?, &bus.name(window).unwrap_or_default(), frame)?;
            Some(Origin::Window { x: shown.frame.x - frame.x, y: shown.frame.y - frame.y })
        };
        find().unwrap_or(Origin::Unknown)
    }

    fn origin_for(&self, element: &Element) -> Origin {
        let Ok(bus) = self.bus() else { return Origin::Unknown };
        if bus.knows_the_screen(element) {
            return Origin::Screen;
        }
        let is_window = |element: &Element| bus.role(element).is_ok_and(|role| WINDOWS.contains(&role.as_str()));
        let mut above = std::iter::successors(Some(element.clone()), |element| bus.parent(element)).take(DEEPEST);
        above.find(is_window).map_or(Origin::Unknown, |window| self.origin(&window))
    }

    fn windows_of(&self, pid: u32) -> Result<Vec<(Element, Window)>, Refusal> {
        let bus = self.bus()?;
        let mut windows = Vec::new();
        for app in self.application(pid)? {
            for element in bus.children(&app)? {
                // One that is being closed.
                let Ok((role, states)) = bus.role(&element).and_then(|role| Ok((role, bus.states(&element)?))) else {
                    continue;
                };
                if !WINDOWS.contains(&role.as_str()) {
                    continue;
                }
                let title = bus.name(&element).unwrap_or_default();
                let origin =
                    if bus.knows_the_screen(&element) { Origin::Screen } else { Origin::Window { x: 0.0, y: 0.0 } };
                let frame = bus.frame(&element, origin).unwrap_or_default();
                let shown = self.shown(pid, &title, frame);
                let is_shown = shown.as_ref().map_or(states.has(State::Showing), |shown| shown.is_seen);
                let window = Window {
                    id: None,
                    index: windows.len(),
                    title,
                    // Some count the borders that the window manager draws. A picture begins where the X server says.
                    frame: shown.as_ref().map_or(frame, |shown| shown.frame),
                    is_main: states.has(State::Active),
                    is_minimized: shown.as_ref().map_or(!is_shown, |shown| shown.is_minimized),
                    is_off_screen: !is_shown,
                };
                windows.push((element, window));
            }
        }
        Ok(windows)
    }

    fn window_element(&self, pid: u32, wanted: &Window) -> Result<Element, Refusal> {
        let found = self.windows_of(pid)?.into_iter().find(|(_, window)| window.index == wanted.index);
        let same = found.filter(|(_, window)| window.title == wanted.title).map(|(element, _)| element);
        same.ok_or_else(|| Refusal::new(Code::WindowStale, "the window has changed; run list-windows again"))
    }

    /// Input reaches whatever is in front, so it has to be this window.
    fn front(&self, aim: Aim<'_>) -> Result<(&X11, Shown), Refusal> {
        let message = "under Wayland no program can type or click in others; use an element index";
        let x11 = self.x11().ok_or_else(|| unsupported(message))?;
        let shown = self.shown(aim.pid, &aim.window.title, aim.window.frame);
        if let Some(shown) = shown.filter(|shown| x11.active() == Some(shown.window)) {
            return Ok((x11, shown));
        }
        Err(if aim.is_in_front {
            let message = "another window has come to the front, so nothing was sent";
            Refusal::new(Code::WindowNotFocused, message)
        } else {
            let message = "keys and pointer reach only the window in front, so nothing was sent";
            Refusal::new(Code::BackgroundUnavailable, message)
        })
    }

    /// An entry of one line does with this action what it does with Return, also in the background.
    fn confirm(&self, aim: Aim<'_>, chord: &Chord) -> Option<Result<(), Refusal>> {
        if chord.key != Key::Return || !chord.modifiers.is_empty() {
            return None;
        }
        let number = self.focused(aim.pid, aim.window)?;
        let element = self.element_of(number).ok()?;
        let bus = self.bus().ok()?;
        let node = self.element(number).ok()??;
        let number = bus.actions(&element).iter().position(|action| action == "activate")?;
        (node.kind == Kind::TextField).then(|| done(bus.act(&element, number)?, "the entry did not take Return"))
    }

    fn scroll_bar(&self, area: &Element, is_vertical: bool) -> Option<Element> {
        let bus = self.bus().ok()?;
        let way = if is_vertical { State::Vertical } else { State::Horizontal };
        let is_it = |child: &Element| {
            bus.role(child).is_ok_and(|role| matches!(role.as_str(), "scroll bar" | "scrollbar"))
                && bus.states(child).is_ok_and(|s| s.has(way))
        };
        bus.children(area).ok()?.into_iter().find(is_it)
    }

    /// Lowest, highest, and current value.
    fn range(&self, bar: &Element) -> Option<(f64, f64, f64)> {
        let bus = self.bus().ok()?;
        let number = |name| bus.number(bar, name);
        let (low, high, now) = (number("MinimumValue")?, number("MaximumValue")?, number("CurrentValue")?);
        (high > low).then_some((low, high, now))
    }
}

impl Desktop for Linux {
    fn platform(&self) -> Platform {
        Platform::Linux
    }

    fn capabilities(&self) -> Capabilities {
        let has_x11 = self.x11().is_some();
        let mut notes =
            vec!["Keys and pointer need the window in front, so use element indexes where you can.".to_owned()];
        if let Err(why) = self.bus() {
            notes.push(why.message);
        }
        if !has_x11 {
            notes.push("Without an X server there are no pictures, and no keys or pointer for other apps.".to_owned());
        } else if !clipboard::is_there() {
            notes.push("paste-text needs xclip.".to_owned());
        }
        Capabilities {
            platform: "linux".to_owned(),
            provider: "at-spi".to_owned(),
            launch: false,
            window_ids: false,
            screenshots: has_x11,
            background_input: false,
            pointer: has_x11,
            keyboard: has_x11,
            clipboard: has_x11 && clipboard::is_there(),
            notes,
        }
    }

    fn permissions(&self) -> Permissions {
        Permissions { accessibility: Grant::NotNeeded, screenshots: Grant::NotNeeded, program: None }
    }

    fn request(&self, _permission: Permission) -> Result<(), Refusal> {
        Ok(())
    }

    fn apps(&self) -> Result<Vec<App>, Refusal> {
        let bus = self.bus()?;
        let front = self.app_in_front();
        let mut apps: Vec<App> = Vec::new();
        for element in bus.applications()? {
            let (Some(name), Some(pid)) = (bus.name(&element), bus.pid(&element)) else { continue };
            // Parts of the desktop have elements as well, but no windows.
            let has_window = self.windows_of(pid).is_ok_and(|windows| !windows.is_empty());
            if has_window && !apps.iter().any(|app| app.pid == pid) {
                apps.push(App { name, id: None, pid, is_accessory: false, is_in_front: front == Some(pid) });
            }
        }
        apps.sort_by_key(|app| (!app.is_in_front, app.name.to_lowercase(), app.pid));
        Ok(apps)
    }

    fn installed(&self, _app: &str) -> Option<Installed> {
        None
    }

    fn launch(&self, _app: &str, _activate: bool) -> Result<App, Refusal> {
        Err(unsupported("applications are not started on Linux; ask the user to open it"))
    }

    fn app_in_front(&self) -> Option<u32> {
        if let Some(x11) = self.x11() {
            return x11.active_pid();
        }
        let bus = self.bus().ok()?;
        let is_active = |window: &Element| bus.states(window).is_ok_and(|states| states.has(State::Active));
        let has_active = |app: &Element| bus.children(app).is_ok_and(|windows| windows.iter().any(is_active));
        bus.applications().ok()?.iter().find(|app| has_active(app)).and_then(|app| bus.pid(app))
    }

    fn windows(&self, pid: u32) -> Result<Vec<Window>, Refusal> {
        Ok(self.windows_of(pid)?.into_iter().map(|(_, window)| window).collect())
    }

    fn restore(&self, pid: u32, window: &Window) -> Result<(), Refusal> {
        let element = self.window_element(pid, window)?;
        let shown = self.shown(pid, &window.title, window.frame);
        match (self.x11(), shown) {
            (Some(x11), Some(shown)) => x11.activate(shown.window)?,
            // Whether it worked is looked at below.
            _ => drop(self.bus()?.grab_focus(&element)),
        }
        for _ in 0..RESTORE_TRIES {
            sleep(RESTORING);
            let is_active = self.bus()?.states(&element)?.has(State::Active);
            if is_active || self.app_in_front() == Some(pid) {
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
        tree::read(self.bus()?, &mut self.known.borrow_mut(), &root, limits, self.origin_for(&root))
    }

    fn element(&self, element: u64) -> Result<Option<Node>, Refusal> {
        let number = element;
        let Ok(element) = self.element_of(number) else { return Ok(None) };
        tree::read_again(self.bus()?, &element, number, self.origin_for(&element))
    }

    fn keep_only(&self, elements: &HashSet<u64>) {
        self.known.borrow_mut().keep_only(elements);
    }

    fn focused(&self, pid: u32, wanted: &Window) -> Option<u64> {
        let windows = self.windows_of(pid).ok()?;
        let only = windows.len() == 1;
        let (window, _) = windows.into_iter().find(|(_, window)| window.is_main || only)?;
        // Each window remembers a focus of its own, and only the active one has the keys.
        if self.window_element(pid, wanted).ok()? != window {
            return None;
        }
        tree::read(self.bus().ok()?, &mut self.known.borrow_mut(), &window, LIMITS, Origin::Unknown).ok()?.focused
    }

    fn press(&self, element: u64) -> Result<(), Refusal> {
        let element = self.element_of(element)?;
        let bus = self.bus()?;
        let actions = bus.actions(&element);
        let press = PRESSES.iter().find_map(|press| actions.iter().position(|action| action == press));
        let press = press.ok_or_else(|| Refusal::new(Code::ActionNotSupported, "the element cannot be pressed"))?;
        done(bus.act(&element, press)?, "the application did not press the element")
    }

    fn perform(&self, element: u64, action: &str) -> Result<(), Refusal> {
        let element = self.element_of(element)?;
        let bus = self.bus()?;
        let number = bus.actions(&element).iter().position(|own| own == action);
        let number = number.ok_or_else(|| Refusal::new(Code::ActionNotSupported, "the element has no such action"))?;
        done(bus.act(&element, number)?, "the application did not do it")
    }

    fn select(&self, element: u64) -> Result<bool, Refusal> {
        let row = self.element_of(element)?;
        let bus = self.bus()?;
        let Some(list) = bus.parent(&row).filter(|list| {
            bus.interfaces(list).is_ok_and(|interfaces| interfaces.iter().any(|name| name == "Selection"))
        }) else {
            return Ok(false);
        };
        bus.select_child(&list, bus.place_in_parent(&row)?)
    }

    fn scroll_into_view(&self, element: u64) -> Result<(), Refusal> {
        done(self.bus()?.scroll_into_view(&self.element_of(element)?)?, "the application did not scroll there")
    }

    fn set_value(&self, element: u64, value: &str) -> Result<(), Refusal> {
        let element = self.element_of(element)?;
        let bus = self.bus()?;
        let interfaces = bus.interfaces(&element)?;
        let has = |name: &str| interfaces.iter().any(|interface| interface == name);
        // A field for numbers has both, and reads its text only when the user leaves it.
        if has("Value") {
            let number: Option<f64> = value.trim().parse().ok().filter(|number: &f64| number.is_finite());
            let number = number.ok_or_else(|| Refusal::new(Code::InvalidArgument, "this element takes a number"))?;
            return bus.set_number(&element, number);
        }
        if !has("EditableText") {
            return Err(Refusal::new(Code::ValueNotSettable, "this value cannot be written"));
        }
        done(bus.set_text(&element, value)?, "the application did not take the text")
    }

    fn field_text(&self, element: u64) -> Option<FieldText> {
        let element = self.element_of(element).ok()?;
        let bus = self.bus().ok()?;
        // Some toolkits complain loudly when asked for something an element does not have.
        bus.interfaces(&element).ok()?.iter().find(|name| *name == "Text")?;
        let text = bus.text(&element, i32::MAX)?;
        let place = |at: i32| usize::try_from(at).ok();
        let selection = match bus.selection(&element) {
            Some((start, end)) => Some(place(start)?..place(end)?),
            None => bus.caret(&element).and_then(place).map(|caret| caret..caret),
        };
        Some(FieldText { text, selection })
    }

    fn insert_text(&self, element: u64, text: &str) -> Result<(), Refusal> {
        let element = self.element_of(element)?;
        let bus = self.bus()?;
        if !bus.interfaces(&element)?.iter().any(|name| name == "EditableText") {
            let message = "text can only be typed there; click the element first, then use type-text without it";
            return Err(Refusal::new(Code::ValueNotSettable, message));
        }
        let at = match bus.selection(&element) {
            Some((start, end)) => {
                done(bus.delete_text(&element, start, end)?, "the application did not replace what is selected")?;
                start
            }
            None => bus.caret(&element).unwrap_or_default().max(0),
        };
        done(bus.insert_text(&element, at, text)?, "the application did not take the text")?;
        let length = i32::try_from(text.chars().count()).unwrap_or(i32::MAX);
        // As after typing. The text is there anyway.
        let _ = bus.move_caret(&element, at.saturating_add(length));
        Ok(())
    }

    fn scroll_position(&self, element: u64, is_vertical: bool) -> Option<f64> {
        let bar = self.scroll_bar(&self.element_of(element).ok()?, is_vertical)?;
        let (low, high, now) = self.range(&bar)?;
        Some((now - low) / (high - low))
    }

    fn scroll(&self, element: u64, direction: Direction, pages: f64) -> Result<bool, Refusal> {
        let area = self.element_of(element)?;
        let is_vertical = matches!(direction, Direction::Up | Direction::Down);
        let is_forward = matches!(direction, Direction::Down | Direction::Right);
        let bar = self.scroll_bar(&area, is_vertical);
        let range = bar.as_ref().and_then(|bar| self.range(bar));
        let (Some(bar), Some((low, high, now)), Some(frame)) =
            (bar, range, self.bus()?.frame(&area, Origin::Window { x: 0.0, y: 0.0 }))
        else {
            return Ok(false);
        };
        let page = if is_vertical { frame.height } else { frame.width };
        // Some count parts of the whole and not pixels, so nobody knows how much a page is.
        if high - low <= 1.0 {
            return Ok(false);
        }
        let way = if is_forward { pages * page } else { -pages * page };
        self.bus()?.set_number(&bar, (now + way).clamp(low, high)).map(|()| true)
    }

    fn point(&self, aim: Aim<'_>, gesture: &Gesture) -> Result<(), Refusal> {
        let (x11, shown) = self.front(aim)?;
        // It moves the user's pointer, so the window being in front by chance is not enough.
        if !aim.is_in_front {
            let message = "this needs the user's pointer, so nothing was sent";
            return Err(Refusal::new(Code::BackgroundUnavailable, message));
        }
        if !gesture.places().all(|at| x11.is_on_top(shown.window, at)) {
            let message = "another window covers that place, so nothing was sent";
            return Err(Refusal::new(Code::WindowNotFocused, message));
        }
        x11.point(gesture)
    }

    fn keys(&self, aim: Aim<'_>, chord: &Chord) -> Result<(), Refusal> {
        match self.front(aim) {
            Ok((x11, _)) => x11.keys(chord),
            Err(why) => self.confirm(aim, chord).unwrap_or(Err(why)),
        }
    }

    fn type_text(&self, aim: Aim<'_>, text: &str) -> Result<(), Refusal> {
        let (x11, shown) = self.front(aim)?;
        x11.text(text, || x11.active() == Some(shown.window))
    }

    fn paste(&self, aim: Aim<'_>, text: &str) -> Result<(), Refusal> {
        let (x11, _) = self.front(aim)?;
        if !clipboard::is_there() {
            return Err(unsupported("paste-text needs xclip, which is not installed"));
        }
        let before = if x11.has_clipboard()? { Some(clipboard::text()?) } else { None };
        clipboard::write(text)?;
        let chord = Chord { modifiers: BTreeSet::from([Modifier::Control]), key: Key::Char('v') };
        let sent = x11.keys(&chord);
        if sent.is_ok() {
            sleep(PASTE_TIME);
        }
        // Whoever has copied something meanwhile wants to keep that.
        let back = clipboard::holds(text)
            .and_then(|is_ours| if is_ours { clipboard::write(before.as_deref().unwrap_or_default()) } else { Ok(()) });
        let message = "what was on the clipboard before could not be put back";
        match (sent, back) {
            (sent, Ok(())) => sent,
            (Ok(()), Err(_)) => {
                let message = format!("the keys for pasting were sent, but {message}");
                Err(Refusal::new(Code::UnsupportedCapability, message).after_input())
            }
            (Err(why), Err(_)) => Err(Refusal { message: format!("{}; {message}", why.message), ..why }),
        }
    }

    fn picture(&self, window: &Window, wish: PictureWish, file: &Path) -> Result<Picture, Refusal> {
        let x11 = self.x11().ok_or_else(|| unsupported("pictures need an X server; under Wayland there are none"))?;
        let find = |shown: &Shown| shown.title == window.title && shown.frame.common(&window.frame).is_some();
        let mut same = x11.windows().into_iter().filter(find);
        // Of two that look the same nobody knows which one it is.
        let (Some(shown), None) = (same.next(), same.next()) else {
            return Err(Refusal::new(Code::ScreenshotFailed, "the X server does not know this window for sure"));
        };
        crate::picture::save(&x11.picture(shown.window)?, shown.frame.width, wish, file)
    }
}
