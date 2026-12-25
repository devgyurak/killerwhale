//! Windows, input, and pictures through the X server. Wayland offers other programs none of it.

use std::collections::BTreeSet;
use std::thread::sleep;
use std::time::{Duration, Instant};

use image::RgbaImage;
use kw_app::computer::Gesture;
use kw_core::computer::keys::{Chord, Key, Modifier};
use kw_core::computer::{Button, Code, Direction, Point, Rect, Refusal};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _,
    CreateWindowAux, EventMask, GrabMode, GrabStatus, ImageFormat, InputFocus, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    KeyButMask, MOTION_NOTIFY_EVENT, MapState, PropMode, StackMode, Window, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

/// Between the parts of a click, which some applications need to see it.
const PACE: Duration = Duration::from_millis(28);
const KEY_PACE: Duration = Duration::from_millis(12);
const DRAG_STEPS: u32 = 12;
/// Until every application has heard of a key with another meaning.
const REMAP_TIME: Duration = Duration::from_millis(60);
/// Longer texts are pasted or inserted: each key takes its time, and the user cannot work meanwhile.
const LONGEST_TYPED: usize = 600;
/// A key that has to be given a meaning first takes much longer, so few of them fit into a text.
const LONGEST_TYPING: Duration = Duration::from_secs(30);
/// When the X server is slow. The helper is ended after a minute, and would leave a key down.
const LAST_KEY: Duration = Duration::from_secs(40);
/// Turns of the wheel for one page.
const TURNS: f64 = 5.0;
const DEEPEST: usize = 6;
/// In milliseconds. Long enough that it does not come while the server is slow.
const NOT_YET: u32 = 10 * 60 * 1000;

pub(super) struct X11 {
    server: RustConnection,
    root: Window,
    atoms: Atoms,
}

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        _GTK_FRAME_EXTENTS,
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_WM_CM_S0,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        UTF8_STRING,
    }
}

/// A window that an application has opened.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Shown {
    pub(super) window: Window,
    pub(super) pid: Option<u32>,
    pub(super) title: String,
    /// Without the shadow that some applications draw around it.
    pub(super) frame: Rect,
    pub(super) is_seen: bool,
    pub(super) is_minimized: bool,
}

fn failed(why: impl std::fmt::Display) -> Refusal {
    Refusal::new(Code::AccessibilityError, format!("the X server refused: {why}"))
}

fn no_picture(why: impl std::fmt::Display) -> Refusal {
    Refusal::new(Code::ScreenshotFailed, format!("no picture could be taken: {why}"))
}

/// The number of a key in X11, which is that of its character where it has one.
fn symbol(key: Key) -> u32 {
    match key {
        Key::Char(char) => symbol_of(char),
        Key::Space => 0x20,
        Key::Backspace => 0xff08,
        Key::Tab => 0xff09,
        Key::Return => 0xff0d,
        Key::Escape => 0xff1b,
        Key::Home => 0xff50,
        Key::Left => 0xff51,
        Key::Up => 0xff52,
        Key::Right => 0xff53,
        Key::Down => 0xff54,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::End => 0xff57,
        Key::Insert => 0xff63,
        Key::ForwardDelete => 0xffff,
        Key::Function(number) => 0xffbd + u32::from(number),
    }
}

fn symbol_of(char: char) -> u32 {
    match u32::from(char) {
        0x0a => 0xff0d,
        0x09 => 0xff09,
        latin @ (0x20..=0x7e | 0xa0..=0xff) => latin,
        other => 0x0100_0000 | other,
    }
}

fn modifier_symbol(modifier: Modifier) -> u32 {
    match modifier {
        Modifier::Shift => 0xffe1,
        Modifier::Control => 0xffe3,
        Modifier::Alt => 0xffe9,
        Modifier::Super => 0xffeb,
    }
}

/// Which symbols each key has.
struct Keyboard {
    first: u8,
    width: u8,
    symbols: Vec<u32>,
}

impl Keyboard {
    /// The key for a symbol, and whether it needs Shift.
    fn find(&self, symbol: u32) -> Option<(u8, bool)> {
        let keys = self.symbols.chunks(self.width.into());
        let place = |level: usize| keys.clone().position(|key| key.get(level) == Some(&symbol));
        let (at, is_shifted) = place(0).map(|at| (at, false)).or_else(|| place(1).map(|at| (at, true)))?;
        Some((self.first.checked_add(u8::try_from(at).ok()?)?, is_shifted))
    }

    /// A key without any meaning.
    fn unused(&self) -> Option<u8> {
        let at = self.symbols.chunks(self.width.into()).rposition(|key| key.iter().all(|symbol| *symbol == 0))?;
        self.first.checked_add(u8::try_from(at).ok()?)
    }
}

impl X11 {
    /// None without an X server, and under Wayland, where only some windows would be there.
    pub(super) fn connect() -> Option<Self> {
        let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        if is_set("WAYLAND_DISPLAY") || !is_set("DISPLAY") {
            return None;
        }
        let (server, screen) = RustConnection::connect(None).ok()?;
        let root = server.setup().roots.get(screen)?.root;
        let atoms = Atoms::new(&server).ok()?.reply().ok()?;
        server.xtest_get_version(2, 2).ok()?.reply().ok()?;
        Some(Self { server, root, atoms })
    }

    fn numbers(&self, window: Window, property: u32, kind: AtomEnum) -> Vec<u32> {
        let answer = self.server.get_property(false, window, property, kind, 0, 4096).ok().and_then(|c| c.reply().ok());
        answer.and_then(|answer| Some(answer.value32()?.collect())).unwrap_or_default()
    }

    fn title(&self, window: Window) -> String {
        let read = |property: u32, kind: u32| {
            let answer = self.server.get_property(false, window, property, kind, 0, 1024).ok()?.reply().ok()?;
            (!answer.value.is_empty()).then(|| String::from_utf8_lossy(&answer.value).into_owned())
        };
        let new = read(self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING);
        new.or_else(|| read(AtomEnum::WM_NAME.into(), AtomEnum::ANY.into())).unwrap_or_default()
    }

    fn whole_frame(&self, window: Window) -> Option<Rect> {
        let size = self.server.get_geometry(window).ok()?.reply().ok()?;
        let at = self.server.translate_coordinates(window, self.root, 0, 0).ok()?.reply().ok()?;
        let (width, height) = (size.width.into(), size.height.into());
        Some(Rect { x: at.dst_x.into(), y: at.dst_y.into(), width, height })
    }

    fn frame(&self, window: Window) -> Option<Rect> {
        let whole = self.whole_frame(window)?;
        let shadow = self.numbers(window, self.atoms._GTK_FRAME_EXTENTS, AtomEnum::CARDINAL);
        let [left, right, top, bottom] = shadow.try_into().map_or([0.0; 4], |sides: [u32; 4]| sides.map(f64::from));
        let (width, height) = (whole.width - left - right, whole.height - top - bottom);
        Some(Rect { x: whole.x + left, y: whole.y + top, width, height })
            .filter(|frame| frame.width > 0.0 && frame.height > 0.0)
    }

    fn pid(&self, window: Window) -> Option<u32> {
        self.numbers(window, self.atoms._NET_WM_PID, AtomEnum::CARDINAL).first().copied()
    }

    /// The process that gets the keys.
    pub(super) fn active_pid(&self) -> Option<u32> {
        self.pid(self.active()?)
    }

    fn is_seen(&self, window: Window) -> bool {
        let state = self.server.get_window_attributes(window).ok().and_then(|c| c.reply().ok());
        state.is_some_and(|state| state.map_state == MapState::VIEWABLE)
    }

    fn children(&self, window: Window) -> Vec<Window> {
        // Empty for one that has gone meanwhile.
        self.server.query_tree(window).ok().and_then(|c| c.reply().ok()).map(|tree| tree.children).unwrap_or_default()
    }

    /// Windows of applications. Without a window manager all that say to which process they belong.
    pub(super) fn windows(&self) -> Vec<Shown> {
        let mut windows = self.numbers(self.root, self.atoms._NET_CLIENT_LIST, AtomEnum::WINDOW);
        if windows.is_empty() {
            let mut open = vec![(self.root, 0)];
            while let Some((window, depth)) = open.pop() {
                if self.pid(window).is_some() {
                    windows.push(window);
                } else if depth < DEEPEST {
                    open.extend(self.children(window).into_iter().map(|child| (child, depth + 1)));
                }
            }
        }
        let describe = |window: Window| {
            let states = self.numbers(window, self.atoms._NET_WM_STATE, AtomEnum::ATOM);
            Some(Shown {
                window,
                pid: self.pid(window),
                title: self.title(window),
                frame: self.frame(window)?,
                is_seen: self.is_seen(window),
                is_minimized: states.contains(&self.atoms._NET_WM_STATE_HIDDEN),
            })
        };
        windows.into_iter().filter_map(describe).collect()
    }

    /// The window that gets the keys.
    pub(super) fn active(&self) -> Option<Window> {
        let told = self.numbers(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW).first().copied();
        if let Some(window) = told.filter(|window| *window != 0) {
            return Some(window);
        }
        let mut window = self.server.get_input_focus().ok()?.reply().ok()?.focus;
        // The focus may be in a part of it.
        for _ in 0..DEEPEST {
            if window <= 1 || window == self.root {
                return None;
            }
            if self.pid(window).is_some() {
                return Some(window);
            }
            window = self.server.query_tree(window).ok()?.reply().ok()?.parent;
        }
        None
    }

    pub(super) fn activate(&self, window: Window) -> Result<(), Refusal> {
        /// Asked for by a tool for the user, and not by the application itself.
        const PAGER: u32 = 2;
        let message = ClientMessageEvent::new(32, window, self.atoms._NET_ACTIVE_WINDOW, [PAGER, 0, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.server.send_event(false, self.root, mask, message).map_err(failed)?;
        if self.numbers(self.root, self.atoms._NET_CLIENT_LIST, AtomEnum::WINDOW).is_empty() {
            // Nobody manages the windows, so this is up to us.
            let above = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
            self.server.configure_window(window, &above).map_err(failed)?;
            self.server.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME).map_err(failed)?;
        }
        self.sync()
    }

    fn sync(&self) -> Result<(), Refusal> {
        // An answer means that everything before it was handled.
        self.server.get_input_focus().map_err(failed)?.reply().map(drop).map_err(failed)
    }

    fn fake(&self, kind: u8, detail: u8, at: Option<Point>) -> Result<(), Refusal> {
        #[allow(clippy::cast_possible_truncation, reason = "no screen is that large")]
        let (x, y) = at.map_or((0, 0), |at| (at.x.round() as i16, at.y.round() as i16));
        self.server.xtest_fake_input(kind, detail, 0, self.root, x, y, 0).map_err(failed)?;
        self.server.flush().map_err(failed)
    }

    fn keyboard(&self) -> Result<Keyboard, Refusal> {
        let setup = self.server.setup();
        let (first, count) = (setup.min_keycode, setup.max_keycode - setup.min_keycode + 1);
        let answer = self.server.get_keyboard_mapping(first, count).map_err(failed)?.reply().map_err(failed)?;
        Ok(Keyboard { first, width: answer.keysyms_per_keycode.max(1), symbols: answer.keysyms })
    }

    /// With the user's Control down, a letter would become a command.
    fn check_hands(&self) -> Result<(), Refusal> {
        let held = self.server.query_pointer(self.root).map_err(failed)?.reply().map_err(failed)?.mask;
        let modifiers = KeyButMask::SHIFT | KeyButMask::CONTROL | KeyButMask::MOD1 | KeyButMask::MOD4;
        if u16::from(held) & u16::from(modifiers) == 0 {
            return Ok(());
        }
        Err(Refusal::new(Code::WindowNotFocused, "the user is holding a modifier key, so nothing was sent"))
    }

    /// A menu, a locked screen, or a question for a password takes all keys, whichever window is in front.
    fn check_keyboard(&self) -> Result<(), Refusal> {
        // Taking it, even for a moment, would tell the window that it has lost the focus, and some fields end when they
        // do. The server refuses a time that has not come yet, but says first when somebody else has the keyboard. It does
        // not say that a window manager holds the keys back for a moment, while the user clicks on another window.
        let later = self.time()?.wrapping_add(NOT_YET).max(1);
        let grab = self.server.grab_keyboard(false, self.root, later, GrabMode::ASYNC, GrabMode::ASYNC);
        match grab.map_err(failed)?.reply().map_err(failed)?.status {
            GrabStatus::INVALID_TIME => Ok(()),
            // Not by the servers we know.
            GrabStatus::SUCCESS => {
                self.server.ungrab_keyboard(x11rb::CURRENT_TIME).map_err(failed)?;
                self.sync()
            }
            _ => {
                let message = "another program has taken the keyboard, such as a menu or a question for a password";
                Err(Refusal::new(Code::WindowNotFocused, message))
            }
        }
    }

    /// Of the server, which it tells only with an event. So a window that nobody sees gets a new property.
    fn time(&self) -> Result<u32, Refusal> {
        let window = self.server.generate_id().map_err(failed)?;
        let hears = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        let kind = WindowClass::INPUT_ONLY;
        self.server.create_window(0, window, self.root, -1, -1, 1, 1, 0, kind, 0, &hears).map_err(failed)?;
        let (name, text) = (AtomEnum::WM_NAME, AtomEnum::STRING);
        self.server.change_property(PropMode::REPLACE, window, name, text, 8, 0, &[]).map_err(failed)?;
        self.server.destroy_window(window).map_err(failed)?;
        self.sync()?;
        while let Some(event) = self.server.poll_for_event().map_err(failed)? {
            if let Event::PropertyNotify(told) = event
                && told.window == window
            {
                return Ok(told.time);
            }
        }
        Err(failed("it does not tell the time"))
    }

    /// Whether anybody has copied something.
    pub(super) fn has_clipboard(&self) -> Result<bool, Refusal> {
        let owner = self.server.get_selection_owner(self.atoms.CLIPBOARD).map_err(failed)?;
        Ok(owner.reply().map_err(failed)?.owner != x11rb::NONE)
    }

    /// Does something while keys are held. They are let go of whatever happens.
    fn holding(
        &self,
        keyboard: &Keyboard,
        modifiers: &BTreeSet<Modifier>,
        does: impl FnOnce() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let keys: Option<Vec<u8>> =
            modifiers.iter().map(|m| keyboard.find(modifier_symbol(*m)).map(|(key, _)| key)).collect();
        let keys = keys.ok_or_else(|| Refusal::new(Code::InvalidArgument, "this keyboard has no such modifier"))?;
        let mut done = Ok(());
        let mut held = Vec::new();
        for key in keys {
            done = done.and_then(|()| self.fake(KEY_PRESS_EVENT, key, None));
            held.push(key);
        }
        done = done.and_then(|()| does());
        for key in held.into_iter().rev() {
            done = done.and(self.fake(KEY_RELEASE_EVENT, key, None));
        }
        done.and(self.sync())
    }

    fn tap(&self, key: u8) -> Result<(), Refusal> {
        self.fake(KEY_PRESS_EVENT, key, None)?;
        sleep(KEY_PACE);
        self.fake(KEY_RELEASE_EVENT, key, None).map_err(Refusal::after_input)?;
        sleep(KEY_PACE);
        Ok(())
    }

    pub(super) fn keys(&self, chord: &Chord) -> Result<(), Refusal> {
        self.check_hands()?;
        self.check_keyboard()?;
        let keyboard = self.keyboard()?;
        let found = keyboard.find(symbol(chord.key));
        let (key, is_shifted) =
            found.ok_or_else(|| Refusal::new(Code::InvalidArgument, "the user's keyboard has no such key"))?;
        let mut modifiers = chord.modifiers.clone();
        if is_shifted {
            modifiers.insert(Modifier::Shift);
        }
        self.holding(&keyboard, &modifiers, || self.tap(key))
    }

    /// `is_there` tells before each key whether the window still has the keys.
    pub(super) fn text(&self, text: &str, is_there: impl Fn() -> bool) -> Result<(), Refusal> {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if text.chars().count() > LONGEST_TYPED {
            let message =
                format!("at most {LONGEST_TYPED} characters can be typed; use paste-text or type into an element");
            return Err(Refusal::new(Code::InvalidArgument, message));
        }
        self.check_hands()?;
        self.check_keyboard()?;
        let keyboard = self.keyboard()?;
        let time = |char| {
            let is_known = keyboard.find(symbol_of(char)).is_some();
            2 * if is_known { KEY_PACE } else { KEY_PACE + REMAP_TIME }
        };
        if text.chars().map(time).sum::<Duration>() > LONGEST_TYPING {
            let message =
                "the user's keyboard has no keys for much of this text; use paste-text or type into an element";
            return Err(Refusal::new(Code::InvalidArgument, message));
        }
        let start = Instant::now();
        let mut spare = None;
        let mut has_sent = false;
        let mut done = Ok(());
        for char in text.chars() {
            if !is_there() {
                done = Err(Refusal::new(Code::WindowNotFocused, "another window has come to the front"));
                break;
            }
            if start.elapsed() > LAST_KEY {
                done = Err(Refusal::new(Code::ActionTimeout, "typing took too long, so the rest is missing"));
                break;
            }
            done = self.type_char(&keyboard, char, &mut spare);
            if done.is_err() {
                break;
            }
            has_sent = true;
        }
        if let Some(key) = spare {
            // The key means nothing again.
            sleep(REMAP_TIME);
            done = done.and(self.remap(&keyboard, key, 0));
        }
        done.map_err(|why| if has_sent { why.after_input() } else { why })
    }

    fn type_char(&self, keyboard: &Keyboard, char: char, spare: &mut Option<u8>) -> Result<(), Refusal> {
        let symbol = symbol_of(char);
        if let Some((key, is_shifted)) = keyboard.find(symbol) {
            let modifiers = if is_shifted { BTreeSet::from([Modifier::Shift]) } else { BTreeSet::new() };
            return self.holding(keyboard, &modifiers, || self.tap(key));
        }
        // No key has it, so one that means nothing gets it for a moment.
        let key = spare.or_else(|| keyboard.unused());
        let key = key
            .ok_or_else(|| Refusal::new(Code::InvalidArgument, format!("no key can type `{char}`; use paste-text")))?;
        if spare.is_some() {
            // The application must have read the last one with its old meaning.
            sleep(REMAP_TIME);
        }
        *spare = Some(key);
        self.remap(keyboard, key, symbol)?;
        sleep(REMAP_TIME);
        self.tap(key)
    }

    fn remap(&self, keyboard: &Keyboard, key: u8, symbol: u32) -> Result<(), Refusal> {
        let symbols = vec![symbol; keyboard.width.into()];
        self.server.change_keyboard_mapping(1, key, keyboard.width, &symbols).map_err(failed)?;
        self.sync()
    }

    /// The pointer goes back to where the user had it.
    pub(super) fn point(&self, gesture: &Gesture) -> Result<(), Refusal> {
        self.check_hands()?;
        let before = self.server.query_pointer(self.root).map_err(failed)?.reply().map_err(failed)?;
        let done = self.gesture(gesture);
        sleep(PACE);
        let back = Point { x: before.root_x.into(), y: before.root_y.into() };
        // It is only a courtesy, so the action counts as done without it.
        let _ = self.fake(MOTION_NOTIFY_EVENT, 0, Some(back));
        let _ = self.sync();
        done
    }

    fn click(&self, button: u8) -> Result<(), Refusal> {
        self.fake(BUTTON_PRESS_EVENT, button, None)?;
        sleep(PACE);
        self.fake(BUTTON_RELEASE_EVENT, button, None).map_err(Refusal::after_input)
    }

    fn gesture(&self, gesture: &Gesture) -> Result<(), Refusal> {
        match gesture {
            Gesture::Click { at, button, count, modifiers } => {
                let button = match button {
                    Button::Left => 1,
                    Button::Middle => 2,
                    Button::Right => 3,
                };
                self.fake(MOTION_NOTIFY_EVENT, 0, Some(*at))?;
                sleep(PACE);
                self.holding(&self.keyboard()?, modifiers, || {
                    for _ in 0..*count {
                        self.click(button)?;
                        sleep(PACE);
                    }
                    Ok(())
                })
            }
            Gesture::Drag { from, to } => {
                self.fake(MOTION_NOTIFY_EVENT, 0, Some(*from))?;
                sleep(PACE);
                self.fake(BUTTON_PRESS_EVENT, 1, None)?;
                let mut moved = Ok(());
                for step in 1..=DRAG_STEPS {
                    sleep(KEY_PACE);
                    let part = f64::from(step) / f64::from(DRAG_STEPS);
                    let at = Point { x: from.x + (to.x - from.x) * part, y: from.y + (to.y - from.y) * part };
                    moved = moved.and(self.fake(MOTION_NOTIFY_EVENT, 0, Some(at)));
                }
                sleep(PACE);
                // Also after a failure, because the button must not stay down.
                self.fake(BUTTON_RELEASE_EVENT, 1, None).and(moved).map_err(Refusal::after_input)
            }
            Gesture::Wheel { at, direction, pages } => {
                let button = match direction {
                    Direction::Up => 4,
                    Direction::Down => 5,
                    Direction::Left => 6,
                    Direction::Right => 7,
                };
                self.fake(MOTION_NOTIFY_EVENT, 0, Some(*at))?;
                sleep(PACE);
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "the flow allows up to 100 pages"
                )]
                let turns = (pages * TURNS).ceil() as u32;
                for _ in 0..turns {
                    self.click(button)?;
                }
                Ok(())
            }
        }
    }

    /// The window that a click there would reach.
    pub(super) fn is_on_top(&self, window: Window, at: Point) -> bool {
        #[allow(clippy::cast_possible_truncation, reason = "no screen is that large")]
        let (x, y) = (at.x.round() as i16, at.y.round() as i16);
        let mut under = self.root;
        for _ in 0..=DEEPEST {
            let answer = self.server.translate_coordinates(self.root, under, x, y).ok().and_then(|c| c.reply().ok());
            under = match answer.map(|answer| answer.child) {
                Some(child) if child == window => return true,
                Some(child) if child != 0 => child,
                _ => return false,
            };
        }
        false
    }

    /// Is a part of the window behind another one?
    fn is_covered(&self, window: Window, frame: Rect) -> bool {
        let mut own = window;
        for _ in 0..DEEPEST {
            match self.server.query_tree(own).ok().and_then(|c| c.reply().ok()).map(|tree| tree.parent) {
                Some(parent) if parent != self.root && parent != 0 => own = parent,
                _ => break,
            }
        }
        // From the lowest to the highest.
        let above = self.children(self.root).into_iter().skip_while(|other| *other != own).skip(1);
        above
            .into_iter()
            .any(|other| self.is_seen(other) && self.frame(other).is_some_and(|other| other.common(&frame).is_some()))
    }

    pub(super) fn picture(&self, window: Window) -> Result<RgbaImage, Refusal> {
        let frame = self.frame(window).ok_or_else(|| Refusal::new(Code::WindowStale, "the window no longer exists"))?;
        if !self.is_seen(window) {
            return Err(no_picture("the window is not on the screen"));
        }
        // With a compositor every window has a picture of its own. Without one a covered window would show the others.
        let owner = self.server.get_selection_owner(self.atoms._NET_WM_CM_S0).ok().and_then(|c| c.reply().ok());
        let is_composited = owner.is_some_and(|owner| owner.owner != 0);
        if !is_composited && self.is_covered(window, frame) {
            return Err(no_picture("another window covers a part of it"));
        }
        let size = self.server.get_geometry(window).map_err(no_picture)?.reply().map_err(no_picture)?;
        let image = self.server.get_image(ImageFormat::Z_PIXMAP, window, 0, 0, size.width, size.height, !0);
        let image = image.map_err(no_picture)?.reply().map_err(no_picture)?;
        let (width, height) = (u32::from(size.width), u32::from(size.height));
        let is_usual = matches!(image.depth, 24 | 32) && image.data.len() == width as usize * height as usize * 4;
        if !is_usual {
            return Err(no_picture("this screen uses colours in a way we do not know"));
        }
        let is_little = self.server.setup().image_byte_order == x11rb::protocol::xproto::ImageOrder::LSB_FIRST;
        let mut data = image.data;
        for pixel in data.as_chunks_mut::<4>().0 {
            let [a, b, c, d] = *pixel;
            *pixel = if is_little { [c, b, a, 255] } else { [b, c, d, 255] };
        }
        let whole = RgbaImage::from_raw(width, height, data).ok_or_else(|| no_picture("it has the wrong size"))?;
        let corner = self.whole_frame(window).ok_or_else(|| no_picture("the window has gone"))?;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "whole numbers inside of the window"
        )]
        let [x, y, width, height] =
            [frame.x - corner.x, frame.y - corner.y, frame.width, frame.height].map(|number| number.max(0.0) as u32);
        Ok(image::imageops::crop_imm(&whole, x, y, width, height).to_image())
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::letter('a', 0x61)]
    #[case::accent('é', 0xe9)]
    #[case::other_script('가', 0x0100_ac00)] // lang-ok
    #[case::line('\n', 0xff0d)]
    fn given_character_when_looking_for_its_symbol_then_x11_knows_it(#[case] char: char, #[case] expected: u32) {
        // Given
        let wanted = char;
        // When
        let symbol = symbol_of(wanted);
        // Then
        assert_eq!(symbol, expected);
    }

    #[rstest]
    #[case::plain(0x61, Some((9, false)))]
    #[case::with_shift(0x41, Some((9, true)))]
    #[case::none(0x62, None)]
    fn given_keyboard_when_looking_for_a_symbol_then_the_key_and_its_level_are_told(
        #[case] symbol: u32,
        #[case] expected: Option<(u8, bool)>,
    ) {
        // Given
        let keyboard = Keyboard { first: 8, width: 2, symbols: vec![0, 0, 0x61, 0x41, 0, 0] };
        // When
        let found = keyboard.find(symbol);
        // Then
        assert_eq!((found, keyboard.unused()), (expected, Some(10)));
    }
}
