//! Actions. The accessibility interface comes first, because it leaves focus and pointer alone; input that imitates the
//! user comes second. What can be read back afterwards is read back.

use std::collections::BTreeSet;

use kw_core::computer::keys::{self, Chord, Key, Modifier, Platform};
use kw_core::computer::tree::{Kind, Node};
use kw_core::computer::{
    Act, Button, Code, Delivery, Direction, Doubt, Look, Outcome, Place, Point, Property, Rect, Refusal, Scrolled,
    State, Target, Verification, Way, plain,
};

use super::{Aim, Aimed, Computer, Desktop, FieldText, Gesture, LIMITS, Snapshot, name_of, not_in_snapshot};
use kw_core::project::Millis;

const POLL: std::time::Duration = std::time::Duration::from_millis(100);
/// How often to look whether something has happened: for a value, for an effect anywhere, and for typed text.
const VALUE_POLLS: u32 = 5;
const EFFECT_POLLS: u32 = 11;
const TEXT_POLLS: u32 = 20;
/// In milliseconds. An application can take many seconds for one answer, and the whole action has a minute.
const LONGEST_POLLING: Millis = 5_000;
/// A window whose reading takes longer than this is not compared with how it was before.
const SLOW: Millis = 4_000;
/// What an action does shows within this time.
const SETTLED: Millis = 1_000;
const MOST_CLICKS: u8 = 3;
const MOST_PAGES: f64 = 100.0;
/// Of text for one action.
const MOST_TEXT: usize = 16 * 1024 * 1024;

/// What an action has done, before the window is looked at again.
struct Done {
    way: Way,
    action: String,
    verification: Verification,
    scrolled: Option<Scrolled>,
}

impl Done {
    fn new(way: Way, action: impl Into<String>, verification: Verification) -> Self {
        Self { way, action: action.into(), verification, scrolled: None }
    }
}

fn verified(property: Property) -> Verification {
    Verification::Verified { property }
}

fn doubt(reason: Doubt) -> Verification {
    Verification::Unverified { reason }
}

fn invalid(message: &str) -> Refusal {
    Refusal::new(Code::InvalidArgument, message)
}

/// What the field holds when the text has arrived at the caret.
fn with_inserted(before: &FieldText, text: &str) -> Option<String> {
    let selection = match &before.selection {
        Some(selection) => selection.clone(),
        None if before.text.is_empty() => 0..0,
        None => return None,
    };
    let chars: Vec<char> = before.text.chars().collect();
    let (start, end) = (chars.get(..selection.start)?, chars.get(selection.end..)?);
    Some(start.iter().chain(text.chars().collect::<Vec<_>>().iter()).chain(end).collect())
}

/// Browsers write some spaces as ones that do not break.
fn is_same_text(one: &str, other: &str) -> bool {
    let plain = |text: &str| text.replace('\u{a0}', " ").replace("\r\n", "\n");
    plain(one) == plain(other)
}

impl<D: Desktop> Computer<D> {
    pub(super) fn act(&mut self, scope: &str, target: &Target, act: &Act, look: &Look) -> Result<State, Refusal> {
        check(act)?;
        let platform = self.desktop.platform();
        let chord = match act {
            Act::Press { key, allow_system } => {
                Some(Chord::press(key, platform)?.allowed(key, platform, *allow_system)?)
            }
            Act::Hotkey { keys, allow_system } => {
                Some(Chord::hotkey(keys, platform)?.allowed(keys, platform, *allow_system)?)
            }
            _ => None,
        };
        let front_before = self.desktop.app_in_front();
        let aimed = self.aim(Some(scope), target, look)?;
        let known = self.position(scope, aimed.app.pid, name_of(&aimed.window)).map(|at| &self.snapshots[at]);
        let doing = Doing { computer: self, known, aimed: &aimed };
        let done = match act {
            Act::Click { place, button, count, modifiers } => {
                let modifiers = modifiers.as_deref().map(|spec| keys::modifiers(spec, platform)).transpose()?;
                doing.click(*place, *button, *count, modifiers.unwrap_or_default())?
            }
            Act::Perform { element, action } => doing.perform(*element, action)?,
            Act::SetValue { element, value } => doing.set_value(*element, value)?,
            Act::Type { element: Some(element), text } => doing.type_into(*element, text)?,
            Act::Type { element: None, text } => doing.type_at_focus(text, Way::Synthetic)?,
            Act::Paste { text } => doing.type_at_focus(text, Way::Clipboard)?,
            Act::Press { .. } | Act::Hotkey { .. } => match &chord {
                Some(chord) => doing.press(chord)?,
                None => return Err(invalid("no key was given")),
            },
            Act::Scroll { place, direction, pages } => doing.scroll(*place, *direction, *pages)?,
            Act::Drag { from, to } => doing.drag(*from, *to)?,
        };
        let front = self.desktop.app_in_front();
        let came_forward = front == Some(aimed.app.pid) && (aimed.was_restored || front != front_before);
        let delivery = if came_forward { Delivery::Foreground } else { Delivery::Background };
        let outcome = Outcome {
            way: done.way,
            action: done.action,
            delivery,
            verification: done.verification,
            scrolled: done.scrolled,
        };
        // Looking brings nothing forward a second time, and an element that was only read by itself is not looked at.
        let look = Look { restore: false, element: None, ..look.clone() };
        self.look_after(scope, target, aimed, &look, outcome).map_err(Refusal::after_input)
    }

    fn look_after(
        &mut self,
        scope: &str,
        target: &Target,
        aimed: Aimed,
        look: &Look,
        mut outcome: Outcome,
    ) -> Result<State, Refusal> {
        let same = Target { window: Some(name_of(&aimed.window)), ..target.clone() };
        let aimed = match self.aim(None, &same, look) {
            Ok(aimed) => aimed,
            // The action has closed it, as the button of a dialog does.
            Err(why) if matches!(why.code, Code::WindowStale | Code::WindowNotFound) => {
                outcome.verification = doubt(Doubt::WindowChanged);
                self.aim(None, &Target { window: None, ..target.clone() }, look)?
            }
            Err(why) => return Err(why),
        };
        let mut state = self.observe(scope, aimed, look, true)?;
        state.outcome = Some(outcome);
        Ok(state)
    }
}

/// What can be refused without looking at anything.
fn check(act: &Act) -> Result<(), Refusal> {
    let is_place = |place: &Place| match place {
        Place::Element(_) => true,
        Place::Point(point) => point.x.is_finite() && point.y.is_finite() && point.x >= 0.0 && point.y >= 0.0,
    };
    let is_right = match act {
        Act::Click { place, count, .. } => is_place(place) && (1..=MOST_CLICKS).contains(count),
        Act::Scroll { place, pages, .. } => is_place(place) && *pages > 0.0 && *pages <= MOST_PAGES,
        Act::Drag { from, to } => is_place(from) && is_place(to),
        Act::Type { text, .. } | Act::Paste { text } => !text.is_empty() && text.len() <= MOST_TEXT,
        Act::SetValue { value, .. } => value.len() <= MOST_TEXT,
        Act::Perform { .. } | Act::Press { .. } | Act::Hotkey { .. } => true,
    };
    if is_right { Ok(()) } else { Err(invalid("a number or text is outside of what this action takes")) }
}

struct Doing<'a, D> {
    computer: &'a Computer<D>,
    known: Option<&'a Snapshot>,
    aimed: &'a Aimed,
}

impl<D: Desktop> Doing<'_, D> {
    fn desktop(&self) -> &D {
        &self.computer.desktop
    }

    fn aim(&self) -> Aim<'_> {
        Aim { pid: self.aimed.app.pid, window: &self.aimed.window, is_in_front: self.aimed.was_restored }
    }

    fn ticks(&self) -> Millis {
        self.computer.clock.ticks()
    }

    fn since(&self, started: Millis) -> Millis {
        self.ticks().saturating_sub(started)
    }

    /// Asks again and again until there is an answer.
    fn poll<T>(&self, times: u32, mut ask: impl FnMut() -> Option<T>) -> Option<T> {
        let started = self.ticks();
        for _ in 0..times {
            if let Some(answer) = ask() {
                return Some(answer);
            }
            if self.since(started) > LONGEST_POLLING {
                return None;
            }
            self.computer.clock.wait(POLL);
        }
        ask()
    }

    /// The element of the last snapshot as it is now, if it is still the same.
    fn element(&self, index: usize) -> Result<Node, Refusal> {
        let age = self.known.map(|known| self.computer.clock.now().saturating_sub(known.at));
        let is_fresh = age.is_some_and(|age| age <= super::LONGEST_SNAPSHOT);
        let line = self.known.filter(|_| is_fresh).and_then(|known| known.get(index));
        let read = &line.ok_or_else(|| not_in_snapshot(index))?.node;
        match self.desktop().element(read.element)? {
            Some(now) if read.is_still(&now) => Ok(now),
            Some(_) => {
                let message = format!("element {index} has changed since the last snapshot; run get-app-state again");
                Err(Refusal::new(Code::ElementNotFound, message))
            }
            None => {
                let message = format!("element {index} no longer exists; run get-app-state again");
                Err(Refusal::new(Code::ElementNotFound, message))
            }
        }
    }

    /// One that takes input. Buttons are often enabled a moment after the last action.
    fn enabled(&self, index: usize) -> Result<Node, Refusal> {
        let node = self.element(index)?;
        if !node.is_disabled {
            return Ok(node);
        }
        let look = || self.element(index).ok().filter(|node| !node.is_disabled);
        self.poll(VALUE_POLLS, look)
            .ok_or_else(|| Refusal::new(Code::ElementNotEnabled, format!("element {index} is disabled")))
    }

    /// Opens a menu or a dialog in front of the user, wherever the user is working.
    fn takes_the_screen(node: &Node) -> bool {
        let opens_menu = matches!(node.kind, Kind::PopUpButton | Kind::MenuButton | Kind::MenuBarItem);
        let opens_dialog =
            node.kind == Kind::Button && node.name().is_some_and(|name| name.ends_with('…') || name.ends_with("..."));
        opens_menu || opens_dialog
    }

    fn refuse_in_background(&self, what: &str) -> Result<(), Refusal> {
        if self.aimed.was_restored {
            return Ok(());
        }
        Err(Refusal::new(Code::BackgroundUnavailable, format!("{what} needs the window in front, so nothing was sent")))
    }

    fn click(&self, place: Place, button: Button, count: u8, modifiers: BTreeSet<Modifier>) -> Result<Done, Refusal> {
        let is_plain = button == Button::Left && count == 1 && modifiers.is_empty();
        let node = match place {
            Place::Element(index) => Some(self.enabled(index)?),
            Place::Point(_) => None,
        };
        let opens_menu = button == Button::Right || button == Button::Left && modifiers.contains(&Modifier::Control);
        // Control and click open a menu on macOS only.
        if button == Button::Right || opens_menu && self.desktop().platform() == Platform::MacOs {
            self.refuse_in_background("a menu for the element")?;
        }
        if let Some(node) = &node {
            if Self::takes_the_screen(node) {
                self.refuse_in_background("a control that opens a menu or a dialog (try set-value for a choice)")?;
            }
            if is_plain && let Some(done) = self.press_element(node)? {
                return Ok(done);
            }
        }
        let at = match (place, node) {
            (Place::Point(point), _) => self.on_screen(point)?,
            (Place::Element(index), Some(node)) => self.middle_of(index, node)?,
            (Place::Element(index), None) => return Err(not_in_snapshot(index)),
        };
        self.desktop().point(self.aim(), &Gesture::Click { at, button, count, modifiers })?;
        Ok(Done::new(Way::Synthetic, "click", doubt(Doubt::SyntheticInput)))
    }

    /// None when only the pointer would do.
    fn press_element(&self, node: &Node) -> Result<Option<Done>, Refusal> {
        let now = || self.desktop().element(node.element).ok().flatten();
        if node.kind == Kind::Row {
            if !self.desktop().select(node.element)? {
                return Ok(None);
            }
            let is_selected = self.poll(VALUE_POLLS, || now().filter(|now| now.is_selected)).is_some();
            let verification =
                if is_selected { verified(Property::Selection) } else { doubt(Doubt::AccessibilityActionUnasserted) };
            return Ok(Some(Done::new(Way::Accessibility, "select", verification)));
        }
        if !node.can_press {
            return Ok(None);
        }
        let before = self.look_before();
        self.desktop().press(node.element)?;
        if node.kind.is_toggle() {
            let state = |node: &Node| (node.value.clone(), node.is_selected, node.is_expanded);
            // One of a group of choices stays chosen.
            let is_chosen = |node: &Node| node.kind == Kind::RadioButton && node.value.as_deref() == Some("1");
            let changed = || now().filter(|now| state(now) != state(node) || is_chosen(now));
            if self.poll(VALUE_POLLS, changed).is_some() {
                return Ok(Some(Done::new(Way::Accessibility, "press", verified(Property::Value))));
            }
        }
        Ok(Some(Done::new(Way::Accessibility, "press", self.effect_since(before.as_ref()))))
    }

    /// None when it cannot be compared with later ones.
    fn look_before(&self) -> Option<(Vec<Node>, Option<u64>, Vec<String>)> {
        let started = self.ticks();
        self.look_of_app().filter(|_| self.since(started) <= SLOW)
    }

    /// Everything an action could change that we can see.
    fn look_of_app(&self) -> Option<(Vec<Node>, Option<u64>, Vec<String>)> {
        let Aim { pid, window, .. } = self.aim();
        let windows = self.desktop().windows(pid).ok()?.into_iter().map(|window| window.title).collect();
        let reading = self.desktop().read(pid, window, None, LIMITS).ok()?;
        Some((reading.nodes, reading.focused, windows))
    }

    fn effect_since(&self, before: Option<&(Vec<Node>, Option<u64>, Vec<String>)>) -> Verification {
        let Some(before) = before else { return doubt(Doubt::AccessibilityActionUnasserted) };
        let started = self.ticks();
        for _ in 0..EFFECT_POLLS {
            let is_settled = self.since(started) >= SETTLED;
            // A window that cannot be read any more was closed, which is an effect as well.
            if self.look_of_app().as_ref() != Some(before) {
                return doubt(Doubt::AccessibilityActionUnasserted);
            }
            if is_settled {
                return doubt(Doubt::SuspectedNoop);
            }
            // Only looks that began too early were possible.
            if self.since(started) > LONGEST_POLLING {
                return doubt(Doubt::AccessibilityActionUnasserted);
            }
            self.computer.clock.wait(POLL);
        }
        doubt(Doubt::SuspectedNoop)
    }

    fn on_screen(&self, point: Point) -> Result<Point, Refusal> {
        let frame = self.aimed.window.frame;
        let at = Point { x: frame.x + point.x, y: frame.y + point.y };
        if frame.contains(at) {
            return Ok(at);
        }
        Err(invalid(&format!(
            "the point is outside of the window, which is {}x{}; coordinates start at its upper left corner",
            frame.width, frame.height
        )))
    }

    fn middle_of(&self, index: usize, node: Node) -> Result<Point, Refusal> {
        let window = self.aimed.window.frame;
        let shown = |node: &Node| node.frame.and_then(|frame| frame.common(&window)).map(|part: Rect| part.center());
        if let Some(at) = shown(&node) {
            return Ok(at);
        }
        let refuse = |why: &str| Refusal::new(Code::ElementNotClickable, format!("element {index} {why}"));
        if node.frame.is_none_or(|frame| frame.width <= 0.0 || frame.height <= 0.0) {
            return Err(refuse("has no place on the screen"));
        }
        // It does not matter whether this is possible: the look afterwards decides.
        let _ = self.desktop().scroll_into_view(node.element);
        let look = || self.element(index).ok().as_ref().and_then(shown);
        self.poll(VALUE_POLLS, look).ok_or_else(|| refuse("is out of view"))
    }

    fn perform(&self, index: usize, wanted: &str) -> Result<Done, Refusal> {
        let node = self.enabled(index)?;
        let exact = node.actions.iter().find(|action| *action == wanted);
        let action = exact.or_else(|| node.actions.iter().find(|action| action.eq_ignore_ascii_case(wanted)));
        let Some(action) = action else {
            let known = if node.actions.is_empty() { "none".to_owned() } else { node.actions.join(", ") };
            let message = format!("element {index} has no action `{wanted}`; it has: {}", plain(&known));
            return Err(Refusal::new(Code::ActionNotSupported, message));
        };
        let before = self.look_before();
        self.desktop().perform(node.element, action)?;
        Ok(Done::new(Way::Accessibility, action, self.effect_since(before.as_ref())))
    }

    fn set_value(&self, index: usize, value: &str) -> Result<Done, Refusal> {
        let node = self.enabled(index)?;
        if !node.is_settable {
            return Err(Refusal::new(Code::ValueNotSettable, format!("the value of element {index} cannot be set")));
        }
        self.desktop().set_value(node.element, value)?;
        let done = |verification| Ok(Done::new(Way::Accessibility, "set value", verification));
        if node.is_secret() {
            return done(doubt(Doubt::ReadbackUnsupported));
        }
        let now = || self.desktop().element(node.element).ok().flatten().and_then(|now| now.value);
        if self.poll(VALUE_POLLS, || now().filter(|now| is_same_value(now, value))).is_some() {
            return done(verified(Property::Value));
        }
        if now().is_none_or(|now| now.is_empty()) && !value.is_empty() && node.value.is_none() {
            return done(doubt(Doubt::ReadbackUnsupported));
        }
        let message = format!("the value of element {index} was written, but it holds another one now");
        Err(Refusal::new(Code::VerificationFailed, message).after_input())
    }

    fn type_into(&self, index: usize, text: &str) -> Result<Done, Refusal> {
        let node = self.enabled(index)?;
        if !node.kind.takes_text() || !node.is_settable {
            return Err(Refusal::new(Code::ValueNotSettable, format!("element {index} does not take text")));
        }
        let before = self.desktop().field_text(node.element);
        self.desktop().insert_text(node.element, text)?;
        let verification =
            self.check_text(&node, before.as_ref(), text, Property::ElementText, Doubt::ReadbackUnsupported);
        Ok(Done::new(Way::Accessibility, "insert text", verification))
    }

    fn type_at_focus(&self, text: &str, way: Way) -> Result<Done, Refusal> {
        // Without one, only the keys are left, and those are refused when another window would get them.
        let focused = self.desktop().focused(self.aimed.app.pid, &self.aimed.window);
        let node = focused.and_then(|element| self.desktop().element(element).ok().flatten());
        let field = node.filter(|node| !node.is_disabled);
        let (doubted, action) =
            if way == Way::Clipboard { (Doubt::ClipboardPaste, "paste") } else { (Doubt::SyntheticInput, "type") };
        let Some(node) = field else {
            self.send(text, way)?;
            return Ok(Done::new(way, action, doubt(doubted)));
        };
        let before = self.desktop().field_text(node.element);
        if node.kind.takes_text() && node.is_settable {
            match self.desktop().insert_text(node.element, text) {
                Ok(()) => {
                    let verification = self.check_text(&node, before.as_ref(), text, Property::FocusedText, doubted);
                    return Ok(Done::new(Way::Accessibility, "insert text", verification));
                }
                // Only keys work there, and nothing was written.
                Err(why) if why.code == Code::ValueNotSettable && !why.may_have_happened => {}
                Err(why) => return Err(why),
            }
        }
        self.send(text, way)?;
        let is_control = matches!(node.kind, Kind::Row | Kind::Tab | Kind::Button | Kind::PopUpButton)
            || node.kind.is_toggle()
            || node.role.contains("list")
            || node.role.contains("table")
            || node.role.contains("outline");
        let verification = if is_control {
            doubt(Doubt::FocusNotTextField)
        } else {
            self.check_text(&node, before.as_ref(), text, Property::FocusedText, doubted)
        };
        Ok(Done::new(way, action, verification))
    }

    fn send(&self, text: &str, way: Way) -> Result<(), Refusal> {
        if way == Way::Clipboard {
            self.desktop().paste(self.aim(), text)
        } else {
            self.desktop().type_text(self.aim(), text)
        }
    }

    /// `unknown` is what to say when the field does not tell what it holds.
    fn check_text(
        &self,
        node: &Node,
        before: Option<&FieldText>,
        text: &str,
        property: Property,
        unknown: Doubt,
    ) -> Verification {
        // What is typed into a password is not read back.
        let expected = before.filter(|_| !node.is_secret()).and_then(|before| with_inserted(before, text));
        let Some(expected) = expected else { return doubt(unknown) };
        let read = || self.desktop().field_text(node.element);
        if self.poll(TEXT_POLLS, || read().filter(|now| is_same_text(&now.text, &expected))).is_some() {
            return verified(property);
        }
        doubt(if read().is_some() { Doubt::TextMismatch } else { unknown })
    }

    fn press(&self, chord: &Chord) -> Result<Done, Refusal> {
        self.desktop().keys(self.aim(), chord)?;
        let action =
            if matches!(chord.key, Key::Char(_)) || !chord.modifiers.is_empty() { "hotkey" } else { "press key" };
        Ok(Done::new(Way::Synthetic, action, doubt(Doubt::SyntheticInput)))
    }

    /// The nearest thing around a place that can scroll.
    fn scroll_area(&self, place: Place) -> Result<Option<Node>, Refusal> {
        let Some(known) = self.known else { return Ok(None) };
        let can_scroll = |node: &Node| {
            node.kind == Kind::ScrollArea || node.actions.iter().any(|action| action.starts_with("scroll "))
        };
        let element = match place {
            Place::Element(index) => {
                self.element(index)?;
                let tree = known.part.as_ref().filter(|part| part.get(index).is_some()).unwrap_or(&known.tree);
                let end = tree.lines.iter().position(|line| line.index == index).unwrap_or_default();
                let mut depth = usize::MAX;
                tree.lines[..=end].iter().rev().find_map(|line| {
                    let is_around = line.depth < depth;
                    depth = depth.min(line.depth);
                    (is_around && can_scroll(&line.node)).then_some(line.node.element)
                })
            }
            Place::Point(point) => {
                let at = self.on_screen(point)?;
                let is_there = |node: &Node| can_scroll(node) && node.frame.is_some_and(|frame| frame.contains(at));
                known.tree.lines.iter().rev().find(|line| is_there(&line.node)).map(|line| line.node.element)
            }
        };
        element.map_or(Ok(None), |element| self.desktop().element(element))
    }

    fn scroll(&self, place: Place, direction: Direction, pages: f64) -> Result<Done, Refusal> {
        let is_vertical = matches!(direction, Direction::Up | Direction::Down);
        let is_forward = matches!(direction, Direction::Down | Direction::Right);
        let area = self.scroll_area(place)?;
        let position = || area.as_ref().and_then(|area| self.desktop().scroll_position(area.element, is_vertical));
        let before = position();
        let is_scrolled = match &area {
            Some(area) => self.desktop().scroll(area.element, direction, pages)?,
            None => false,
        };
        let way = if is_scrolled { Way::Accessibility } else { Way::Synthetic };
        if !is_scrolled {
            let at = match place {
                Place::Point(point) => self.on_screen(point)?,
                Place::Element(index) => self.middle_of(index, self.element(index)?)?,
            };
            self.desktop().point(self.aim(), &Gesture::Wheel { at, direction, pages })?;
        }
        let unknown = if is_scrolled { Doubt::AccessibilityActionUnasserted } else { Doubt::SyntheticInput };
        let mut done = Done::new(way, "scroll", doubt(unknown));
        let Some(before) = before else { return Ok(done) };
        let has_moved = |now: f64| (now - before).abs() > 1e-6;
        let Some(after) = self.poll(VALUE_POLLS, || position().filter(|now| has_moved(*now))).or_else(position) else {
            return Ok(done);
        };
        done.scrolled = Some(Scrolled { before, after });
        let is_at_end = if is_forward { before >= 1.0 - 1e-6 } else { before <= 1e-6 };
        done.verification = if !has_moved(after) {
            if is_at_end { verified(Property::ScrollPosition) } else { doubt(Doubt::SuspectedNoop) }
        } else if (after > before) == is_forward {
            verified(Property::ScrollPosition)
        } else {
            doubt(Doubt::ScrollDirectionMismatch)
        };
        Ok(done)
    }

    fn drag(&self, from: Place, to: Place) -> Result<Done, Refusal> {
        let point = |place: Place| match place {
            Place::Point(point) => self.on_screen(point),
            Place::Element(index) => {
                let node = self.enabled(index)?;
                if Self::takes_the_screen(&node) {
                    self.refuse_in_background("a drag from or to a control that opens a menu")?;
                }
                self.middle_of(index, node)
            }
        };
        let gesture = Gesture::Drag { from: point(from)?, to: point(to)? };
        self.desktop().point(self.aim(), &gesture)?;
        Ok(Done::new(Way::Synthetic, "drag", doubt(Doubt::SyntheticInput)))
    }
}

/// Numbers and switches come back in another form than they were written.
fn is_same_value(now: &str, wanted: &str) -> bool {
    let is_on = |text: &str| match text.to_lowercase().as_str() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    };
    let is_same_number =
        matches!((now.parse::<f64>(), wanted.parse::<f64>()), (Ok(now), Ok(wanted)) if (now - wanted).abs() < 1e-6);
    is_same_text(now, wanted) || is_same_number || is_on(now).is_some() && is_on(now) == is_on(wanted)
}
