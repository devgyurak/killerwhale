//! Computer use on a desktop that a test makes up.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kw_app::computer::{Aim, Computer, Condition, Desktop, FieldText, Gesture, Installed, Limits, Reading, wait};
use kw_app::ports::Clock;
use kw_core::computer::keys::{Chord, Platform};
use kw_core::computer::tree::{Kind, Node};
use kw_core::computer::{
    Act, Answer, App, Ask, Button, Capabilities, Code, Delivery, Direction, Doubt, Grant, Look, Permission,
    Permissions, Picture, PictureFormat, PictureWish, Pictured, Place, Point, Property, Rect, Refusal, Scrolled, State,
    Target, Verification, Way, Window, WindowChoice,
};
use kw_core::project::Millis;
use rstest::rstest;
use support::Counter;

/// Time goes on only while somebody waits, and something can happen meanwhile.
#[derive(Default)]
struct Waits(AtomicU64, Mutex<Option<Box<dyn Fn() + Send>>>);

impl Clock for Waits {
    fn now(&self) -> Millis {
        self.0.load(Ordering::SeqCst)
    }

    fn wait(&self, time: Duration) {
        self.0.fetch_add(u64::try_from(time.as_millis()).unwrap(), Ordering::SeqCst);
        self.1.lock().unwrap().iter().for_each(|happens| happens());
    }
}

type Effect = Box<dyn Fn(&mut World) + Send>;

struct World {
    platform: Platform,
    apps: Vec<App>,
    windows: Vec<Window>,
    nodes: Vec<Node>,
    /// What the second window has in it, when that is not the same.
    others: Vec<Node>,
    /// Of applications that are installed under another name.
    installed: Option<Installed>,
    focused: Option<u64>,
    front: u32,
    selection: Option<std::ops::Range<usize>>,
    position: Option<f64>,
    /// What an action causes.
    effect: Option<Effect>,
    /// Text is not taken without keys.
    only_keys: bool,
    /// The field says that it takes no text after it has taken a part of it.
    takes_a_part: bool,
    can_select: bool,
    can_scroll: bool,
    has_pictures: bool,
    kept: HashSet<u64>,
    log: Vec<String>,
    /// What happens each time a window is read, and why it cannot be.
    reading: Option<Box<dyn Fn() + Send>>,
    unreadable: Option<Refusal>,
}

const EDITOR: u32 = 10;
const OTHER: u32 = 20;

fn app(name: &str, id: &str, pid: u32) -> App {
    App { name: name.to_owned(), id: Some(id.to_owned()), pid, is_accessory: false, is_in_front: pid == OTHER }
}

fn window(id: u64, title: &str) -> Window {
    let frame = Rect { x: 100.0, y: 50.0, width: 400.0, height: 300.0 };
    let index = usize::try_from(id - 1).unwrap();
    let is_main = id == 1;
    let title = title.to_owned();
    Window { id: Some(id), index, title, frame, is_main, is_minimized: false, is_off_screen: false }
}

fn node(element: u64, depth: usize, kind: Kind, role: &str, name: &str) -> Node {
    let title = (!name.is_empty()).then(|| name.to_owned());
    #[allow(clippy::cast_precision_loss, reason = "small numbers")]
    let y = 50.0 + 20.0 * (element as f64);
    let frame = Some(Rect { x: 110.0, y, width: 100.0, height: 20.0 });
    Node { element, depth, kind, role: role.to_owned(), title, frame, ..Node::default() }
}

/// The indexes agents see are 0 to 6, in this order.
fn editor() -> Vec<Node> {
    let field = |element, name: &str, value: &str| Node {
        value: Some(value.to_owned()),
        is_settable: true,
        ..node(element, 1, Kind::TextField, "text field", name)
    };
    vec![
        node(1, 0, Kind::Other, "window", "Notes"),
        Node { can_press: true, ..node(2, 1, Kind::Button, "button", "Save") },
        field(3, "Name", "Ada"),
        field(4, "Password", "hunter2"),
        Node { can_press: true, value: Some("0".to_owned()), ..node(5, 1, Kind::CheckBox, "check box", "Wrap") },
        node(6, 1, Kind::ScrollArea, "scroll area", ""),
        node(7, 2, Kind::Row, "row", "first note"),
    ]
}

impl Default for World {
    fn default() -> Self {
        Self {
            platform: Platform::MacOs,
            apps: vec![app("Browser", "org.example.browser", OTHER), app("Notes", "org.example.notes", EDITOR)],
            windows: vec![window(1, "Notes"), window(2, "Settings")],
            nodes: editor(),
            others: Vec::new(),
            installed: None,
            focused: Some(3),
            front: OTHER,
            selection: Some(3..3),
            position: Some(0.5),
            effect: None,
            only_keys: false,
            takes_a_part: false,
            can_select: true,
            can_scroll: true,
            has_pictures: true,
            kept: HashSet::new(),
            log: Vec::new(),
            reading: None,
            unreadable: None,
        }
    }
}

impl World {
    fn node(&mut self, element: u64) -> &mut Node {
        self.nodes.iter_mut().find(|node| node.element == element).unwrap()
    }

    fn act(&mut self, what: String) {
        self.log.push(what);
        if let Some(effect) = self.effect.take() {
            effect(self);
            self.effect = Some(effect);
        }
    }

    fn insert(&mut self, element: u64, text: &str) {
        let at = self.selection.clone().unwrap_or_default();
        let value = self.node(element).value.get_or_insert_default();
        value.replace_range(at, text);
    }
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<World>>);

fn needs_front(aim: Aim<'_>) -> Result<(), Refusal> {
    let refusal = Refusal::new(Code::BackgroundUnavailable, "only in front");
    if aim.is_in_front { Ok(()) } else { Err(refusal) }
}

impl Fake {
    /// Like the real ones: keys for a window behind others go to the one with the focus.
    fn takes_keys(&self, aim: Aim<'_>) -> Result<(), Refusal> {
        let is_there = self.0.lock().unwrap().focused.is_none() || self.focused(aim.pid, aim.window).is_some();
        let refused = Refusal::new(Code::BackgroundUnavailable, "another window takes the keys");
        if aim.is_in_front || is_there { Ok(()) } else { Err(refused) }
    }
}

impl Desktop for Fake {
    fn platform(&self) -> Platform {
        self.0.lock().unwrap().platform
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            platform: "test".to_owned(),
            provider: "test".to_owned(),
            launch: true,
            window_ids: true,
            screenshots: true,
            background_input: false,
            pointer: true,
            keyboard: true,
            clipboard: true,
            notes: Vec::new(),
        }
    }

    fn permissions(&self) -> Permissions {
        Permissions { accessibility: Grant::Granted, screenshots: Grant::NotGranted, program: None }
    }

    fn request(&self, permission: Permission) -> Result<(), Refusal> {
        self.0.lock().unwrap().log.push(format!("request {permission:?}"));
        Ok(())
    }

    fn apps(&self) -> Result<Vec<App>, Refusal> {
        Ok(self.0.lock().unwrap().apps.clone())
    }

    fn installed(&self, _: &str) -> Option<Installed> {
        self.0.lock().unwrap().installed.clone()
    }

    fn launch(&self, name: &str, activate: bool) -> Result<App, Refusal> {
        let mut world = self.0.lock().unwrap();
        let new = app(name, name, 30);
        world.apps.push(new.clone());
        world.act(format!("launch {name}"));
        world.front = if activate { 30 } else { world.front };
        Ok(new)
    }

    fn app_in_front(&self) -> Option<u32> {
        Some(self.0.lock().unwrap().front)
    }

    fn windows(&self, _: u32) -> Result<Vec<Window>, Refusal> {
        Ok(self.0.lock().unwrap().windows.clone())
    }

    fn restore(&self, pid: u32, window: &Window) -> Result<(), Refusal> {
        let mut world = self.0.lock().unwrap();
        world.log.push(format!("restore {}", window.title));
        world.front = pid;
        Ok(())
    }

    fn read(&self, _: u32, window: &Window, root: Option<u64>, _: Limits) -> Result<Reading, Refusal> {
        let world = self.0.lock().unwrap();
        world.reading.iter().for_each(|happens| happens());
        world.unreadable.clone().map_or(Ok(()), Err)?;
        let is_second = window.id == Some(2) && !world.others.is_empty();
        let mut nodes = if is_second { world.others.clone() } else { world.nodes.clone() };
        nodes[0].title = Some(window.title.clone());
        if let Some(root) = root {
            let start = nodes.iter().position(|node| node.element == root).unwrap();
            let depth = nodes[start].depth;
            let below = nodes.split_off(start + 1).into_iter().take_while(|node| node.depth > depth);
            nodes = std::iter::once(nodes.remove(start)).chain(below).collect();
            nodes.iter_mut().for_each(|node| node.depth -= depth);
        }
        Ok(Reading { nodes, focused: world.focused })
    }

    fn element(&self, element: u64) -> Result<Option<Node>, Refusal> {
        let world = self.0.lock().unwrap();
        Ok(world.nodes.iter().chain(&world.others).find(|node| node.element == element).cloned())
    }

    fn keep_only(&self, elements: &HashSet<u64>) {
        self.0.lock().unwrap().kept.clone_from(elements);
    }

    fn focused(&self, _: u32, window: &Window) -> Option<u64> {
        let world = self.0.lock().unwrap();
        let is_second = window.id == Some(2) && !world.others.is_empty();
        let nodes = if is_second { &world.others } else { &world.nodes };
        world.focused.filter(|focused| nodes.iter().any(|node| node.element == *focused))
    }

    fn press(&self, element: u64) -> Result<(), Refusal> {
        self.0.lock().unwrap().act(format!("press {element}"));
        Ok(())
    }

    fn perform(&self, element: u64, action: &str) -> Result<(), Refusal> {
        self.0.lock().unwrap().act(format!("perform {action} on {element}"));
        Ok(())
    }

    fn select(&self, element: u64) -> Result<bool, Refusal> {
        let mut world = self.0.lock().unwrap();
        let can_select = world.can_select;
        world.node(element).is_selected = can_select;
        Ok(can_select)
    }

    fn scroll_into_view(&self, element: u64) -> Result<(), Refusal> {
        self.0.lock().unwrap().act(format!("show {element}"));
        Ok(())
    }

    fn set_value(&self, element: u64, value: &str) -> Result<(), Refusal> {
        let mut world = self.0.lock().unwrap();
        world.node(element).value = Some(value.to_owned());
        world.act(format!("set {element}"));
        Ok(())
    }

    fn field_text(&self, element: u64) -> Option<FieldText> {
        let world = self.0.lock().unwrap();
        let node = world.nodes.iter().find(|node| node.element == element)?;
        Some(FieldText { text: node.value.clone()?, selection: world.selection.clone() })
    }

    fn insert_text(&self, element: u64, text: &str) -> Result<(), Refusal> {
        let mut world = self.0.lock().unwrap();
        if world.only_keys {
            return Err(Refusal::new(Code::ValueNotSettable, "only keys"));
        }
        if world.takes_a_part {
            world.act("insert a part".to_owned());
            return Err(Refusal::new(Code::ValueNotSettable, "not all of it").after_input());
        }
        world.insert(element, text);
        world.act(format!("insert into {element}"));
        Ok(())
    }

    fn scroll_position(&self, _: u64, _: bool) -> Option<f64> {
        self.0.lock().unwrap().position
    }

    fn scroll(&self, element: u64, direction: Direction, pages: f64) -> Result<bool, Refusal> {
        let mut world = self.0.lock().unwrap();
        if world.can_scroll {
            world.act(format!("scroll {element} {direction:?} {pages}"));
        }
        Ok(world.can_scroll)
    }

    fn point(&self, aim: Aim<'_>, gesture: &Gesture) -> Result<(), Refusal> {
        needs_front(aim)?;
        let (what, at) = match gesture {
            Gesture::Click { at, button, count, modifiers } => (format!("{button:?} {count} {modifiers:?}"), at),
            Gesture::Drag { from, .. } => ("drag".to_owned(), from),
            Gesture::Wheel { at, direction, pages } => (format!("wheel {direction:?} {pages}"), at),
        };
        self.0.lock().unwrap().act(format!("{what} at {},{}", at.x, at.y));
        Ok(())
    }

    fn keys(&self, aim: Aim<'_>, chord: &Chord) -> Result<(), Refusal> {
        needs_front(aim)?;
        self.0.lock().unwrap().act(format!("keys {:?}", chord.key));
        Ok(())
    }

    fn type_text(&self, aim: Aim<'_>, text: &str) -> Result<(), Refusal> {
        self.takes_keys(aim)?;
        let mut world = self.0.lock().unwrap();
        let focused = world.focused.filter(|element| world.nodes.iter().any(|node| node.element == *element));
        if let Some(element) = focused.filter(|_| world.effect.is_none()) {
            world.insert(element, text);
        }
        world.act("type".to_owned());
        Ok(())
    }

    fn paste(&self, aim: Aim<'_>, text: &str) -> Result<(), Refusal> {
        self.takes_keys(aim)?;
        let mut world = self.0.lock().unwrap();
        let focused = world.focused.unwrap();
        world.insert(focused, text);
        world.act("paste".to_owned());
        Ok(())
    }

    fn picture(&self, _: &Window, wish: PictureWish, file: &Path) -> Result<Picture, Refusal> {
        if !self.0.lock().unwrap().has_pictures {
            return Err(Refusal::new(Code::PermissionDenied, "not allowed"));
        }
        Ok(Picture { path: file.to_owned(), format: wish.format, width: 800, height: 600, scale: 2.0 })
    }
}

struct Bench {
    world: Arc<Mutex<World>>,
    clock: Arc<Waits>,
    computer: Computer<Fake>,
}

fn target() -> Target {
    Target { app: "Notes".to_owned(), window: None }
}

impl Bench {
    fn new() -> Self {
        let (fake, clock) = (Fake::default(), Arc::new(Waits::default()));
        let world = fake.0.clone();
        let computer = Computer::new(fake, clock.clone(), Arc::new(Counter::default()), "/pictures".into());
        Self { world, clock, computer }
    }

    fn with(change: impl Fn(&mut World)) -> Self {
        let bench = Self::new();
        change(&mut bench.world.lock().unwrap());
        bench
    }

    /// After the agent has looked at the window.
    fn seen(change: impl Fn(&mut World)) -> Self {
        let mut bench = Self::with(change);
        bench.look(Look::default()).unwrap();
        bench
    }

    fn state(answer: Result<Answer, Refusal>) -> Result<State, Refusal> {
        match answer? {
            Answer::State(state) => Ok(*state),
            other => panic!("{other:?}"),
        }
    }

    fn look(&mut self, look: Look) -> Result<State, Refusal> {
        Self::state(self.computer.answer("agent", Ask::State { target: target(), look }))
    }

    fn act(&mut self, act: Act) -> Result<State, Refusal> {
        Self::state(self.computer.answer("agent", Ask::Act { target: target(), act, look: Look::default() }))
    }

    fn act_in_front(&mut self, act: Act) -> Result<State, Refusal> {
        let look = Look { restore: true, ..Look::default() };
        Self::state(self.computer.answer("agent", Ask::Act { target: target(), act, look }))
    }

    fn log(&self) -> Vec<String> {
        self.world.lock().unwrap().log.clone()
    }
}

/// How it went, and what the desktop was told to do.
fn told(state: Result<State, Refusal>) -> (Way, Verification) {
    let outcome = state.unwrap().outcome.unwrap();
    (outcome.way, outcome.verification)
}

fn click(element: usize) -> Act {
    Act::Click { place: Place::Element(element), button: Button::Left, count: 1, modifiers: None }
}

fn changing(effect: impl Fn(&mut World) + Send + 'static) -> Option<Effect> {
    Some(Box::new(effect))
}

const VERIFIED: fn(Property) -> Verification = |property| Verification::Verified { property };
const DOUBT: fn(Doubt) -> Verification = |reason| Verification::Unverified { reason };

/// Two windows, and the text goes to the second one.
fn with_focus_elsewhere(world: &mut World) {
    let field =
        Node { value: Some(String::new()), is_settable: true, ..node(22, 1, Kind::TextField, "text field", "Search") };
    world.others = vec![node(21, 0, Kind::Other, "window", "Settings"), field];
    world.focused = Some(22);
}

#[rstest]
#[case::typed(Act::Type { element: None, text: "x".to_owned() })]
#[case::pasted(Act::Paste { text: "x".to_owned() })]
fn given_focus_in_another_window_when_typing_then_nothing_is_sent(#[case] act: Act) {
    // Given
    let mut bench = Bench::with(with_focus_elsewhere);

    // When
    let refusal = bench.act(act).unwrap_err();

    // Then
    assert_eq!((refusal.code, refusal.may_have_happened), (Code::BackgroundUnavailable, false));
    assert_eq!(bench.log(), Vec::<String>::new());
}

#[test]
fn given_focus_elsewhere_when_typing_into_a_window_in_front_then_only_keys_are_used() {
    // Given
    let mut bench = Bench::with(with_focus_elsewhere);

    // When
    let state = bench.act_in_front(Act::Type { element: None, text: "x".to_owned() });

    // Then
    assert_eq!(told(state), (Way::Synthetic, DOUBT(Doubt::SyntheticInput)));
    assert_eq!(bench.log(), ["restore Notes", "type"]);
}

#[rstest]
#[case::index(click(1))]
#[case::point(Act::Click { place: Place::Point(Point { x: 5.0, y: 5.0 }), button: Button::Left, count: 1, modifiers: None })]
fn given_another_window_that_came_up_when_acting_on_what_was_read_then_nothing_happens(#[case] act: Act) {
    // Given
    let mut bench = Bench::new();
    let second = Target { window: Some(WindowChoice::Id(2)), ..target() };
    bench.computer.answer("agent", Ask::State { target: second, look: Look::default() }).unwrap();
    bench.look(Look::default()).unwrap();
    bench.world.lock().unwrap().windows.iter_mut().for_each(|window| window.is_main = window.id == Some(2));

    // When
    let refusal = bench.act_in_front(act).unwrap_err();

    // Then
    assert_eq!(refusal.code, Code::WindowStale);
    assert_eq!(bench.log(), Vec::<String>::new());
}

#[rstest]
#[case::running(true)]
#[case::by_path(false)]
fn given_password_manager_under_another_name_when_launching_then_it_is_refused(#[case] is_running: bool) {
    // Given
    let mut bench = Bench::with(|world| {
        let id = "com.1password.1password";
        world.installed = Some(Installed { name: "Tools".to_owned(), id: Some(id.to_owned()) });
        world.apps.extend(is_running.then(|| app("/Applications/Tools.app", id, 40)));
    });

    // When
    let launch = Ask::Launch { app: "/Applications/Tools.app".to_owned(), activate: false };
    let refusal = bench.computer.answer("agent", launch).unwrap_err();

    // Then
    assert_eq!(refusal.code, Code::AppBlocked);
    assert_eq!(bench.log(), Vec::<String>::new());
}

#[test]
fn given_names_with_control_characters_when_looked_at_then_a_terminal_obeys_none() {
    // Given
    let mut bench = Bench::with(|world| {
        world.apps[1].name = "Notes\u{1b}[2J".to_owned();
        world.apps[1].id = Some("org\u{7}".to_owned());
        world.node(2).role = "but\u{1b}ton".to_owned();
        world.node(2).actions = vec!["show\u{1b}[2J".to_owned()];
        world.node(3).role = "text\nfield".to_owned();
        world.node(3).actions = vec!["show\n9 button".to_owned()];
    });
    let notes = Target { app: format!("pid:{EDITOR}"), window: None };

    // When
    let state = Bench::state(bench.computer.answer("agent", Ask::State { target: notes, look: Look::default() }));

    // Then
    let tree = state.unwrap().tree;
    assert!(tree.contains("show [2J") && !tree.contains(['\u{1b}', '\u{7}']), "{tree:?}");
    assert!(tree.contains("show 9 button") && !tree.contains("\n9 button"), "{tree:?}");
}

#[test]
fn given_names_with_control_characters_when_something_is_refused_then_the_refusal_has_none() {
    // Given
    let mut bench = Bench::with(|world| {
        world.apps[1].name = "No\ntes".to_owned();
        world.node(2).actions = vec!["show\nall".to_owned()];
    });
    let aim = |window| Target { app: format!("pid:{EDITOR}"), window };
    let look = |window| Ask::State { target: aim(window), look: Look::default() };
    let perform = Act::Perform { element: 1, action: "hide".to_owned() };
    bench.computer.answer("agent", look(Some(WindowChoice::Id(1)))).unwrap();

    // When
    let gone = bench.computer.answer("agent", look(Some(WindowChoice::Id(9)))).unwrap_err();
    let unknown = Ask::Act { target: aim(None), act: perform, look: Look::default() };
    let unknown = bench.computer.answer("agent", unknown).unwrap_err();

    // Then
    assert_eq!(gone.message, "No tes no longer has that window");
    assert_eq!(unknown.message, "element 1 has no action `hide`; it has: show all");
}

#[rstest]
#[case::unknown_element(Some(99), None)]
#[case::it_does_not_answer(None, Some(Refusal::new(Code::ActionTimeout, "it does not answer")))]
fn given_two_windows_when_looking_at_the_older_one_fails_then_the_other_one_is_still_the_last(
    #[case] element: Option<usize>,
    #[case] unreadable: Option<Refusal>,
) {
    // Given
    let mut bench = Bench::new();
    let look = |id, element| Ask::State {
        target: Target { window: Some(WindowChoice::Id(id)), ..target() },
        look: Look { element, ..Look::default() },
    };
    bench.computer.answer("agent", look(1, None)).unwrap();
    bench.computer.answer("agent", look(2, None)).unwrap();
    bench.world.lock().unwrap().unreadable = unreadable;
    bench.computer.answer("agent", look(1, element)).unwrap_err();
    bench.world.lock().unwrap().unreadable = None;

    // When
    let refusal = bench.act_in_front(click(1)).unwrap_err();

    // Then
    assert_eq!(refusal.code, Code::WindowStale);
    assert!(refusal.message.contains("--window-id"), "{refusal}");
}

#[test]
fn given_window_that_cannot_be_read_for_a_moment_when_acting_then_the_indexes_are_still_known() {
    // Given
    let mut bench = Bench::seen(|_| {});
    bench.world.lock().unwrap().unreadable = Some(Refusal::new(Code::ActionTimeout, "it does not answer"));
    bench.look(Look::default()).unwrap_err();
    bench.world.lock().unwrap().unreadable = None;

    // When
    let state = bench.act(click(1));

    // Then
    assert!(state.is_ok(), "{state:?}");
    assert_eq!(bench.log(), ["press 2"]);
}

#[test]
fn given_window_when_looked_at_then_its_tree_has_a_header_numbers_and_the_focus() {
    // Given
    let mut bench = Bench::new();
    let look = Look { picture: Some(PictureWish::default()), ..Look::default() };

    // When
    let state = bench.look(look).unwrap();

    // Then
    assert_eq!(
        state.tree,
        "App=org.example.notes (pid 10)\nWindow: \"Notes\", App: Notes.\n\n0 window Notes\n\t1 button Save\n\t2 text \
         field (settable) Name, Value: Ada\n\t3 text field (settable) Password, Value: [redacted]\n\t4 check box \
         Wrap, Value: 0\n\t5 scroll area\n\t\t6 row first note\n\nThe focused UI element is 2 text field (settable) \
         Name, Value: Ada."
    );
    assert_eq!((state.element_count, state.focused, state.window.id), (7, Some(2), Some(1)));
    let expected =
        Picture { path: "/pictures/0.png".into(), format: PictureFormat::Png, width: 800, height: 600, scale: 2.0 };
    assert_eq!(state.picture, Pictured::Captured(expected));
}

#[test]
fn given_pictures_are_not_allowed_when_looked_at_then_the_tree_is_still_told() {
    // Given
    let mut bench = Bench::with(|world| world.has_pictures = false);

    // When
    let state = bench.look(Look { picture: Some(PictureWish::default()), ..Look::default() }).unwrap();

    // Then
    assert_eq!(state.element_count, 7);
    assert_eq!(state.picture, Pictured::Failed(Refusal::new(Code::PermissionDenied, "not allowed")));
}

#[rstest]
#[case::name("notes", None, Ok(1))]
#[case::id("org.example.notes", None, Ok(1))]
#[case::pid("pid:10", None, Ok(1))]
#[case::window_id("Notes", Some(WindowChoice::Id(2)), Ok(2))]
#[case::window_index("Notes", Some(WindowChoice::Index(1)), Ok(2))]
#[case::gone("Notes", Some(WindowChoice::Id(9)), Err(Code::WindowStale))]
#[case::unknown("Mail", None, Err(Code::AppNotFound))]
#[case::no_number("pid:x", None, Err(Code::InvalidArgument))]
fn given_applications_when_one_is_named_then_the_right_window_is_read(
    #[case] app: &str,
    #[case] window: Option<WindowChoice>,
    #[case] expected: Result<u64, Code>,
) {
    // Given
    let mut bench = Bench::new();
    let target = Target { app: app.to_owned(), window };

    // When
    let state = Bench::state(bench.computer.answer("agent", Ask::State { target, look: Look::default() }));

    // Then
    let seen = state.map(|state| (state.app.pid, state.window.id.unwrap())).map_err(|why| why.code);
    assert_eq!(seen, expected.map(|window| (EDITOR, window)));
}

#[test]
fn given_password_manager_when_anything_is_asked_then_it_is_refused_before_it_is_read() {
    // Given
    let mut bench = Bench::with(|world| world.apps.push(app("1Password", "com.1password.1password", 40)));
    let target = Target { app: "1Password".to_owned(), window: None };
    let asks = [
        Ask::Windows { app: "1Password".to_owned() },
        Ask::State { target: target.clone(), look: Look { restore: true, ..Look::default() } },
        Ask::Act { target, act: click(1), look: Look::default() },
    ];

    // When
    let answers = asks.map(|ask| bench.computer.answer("agent", ask).map_err(|why| why.code));

    // Then
    assert_eq!(answers, [Err(Code::AppBlocked), Err(Code::AppBlocked), Err(Code::AppBlocked)]);
    assert!(bench.log().is_empty());
}

#[rstest]
#[case::new_in_background("Mail", false, true, Delivery::Background, &["launch Mail"])]
#[case::new_in_front("Mail", true, true, Delivery::Foreground, &["launch Mail"])]
#[case::running("Notes", false, false, Delivery::Background, &[])]
#[case::running_in_front("Browser", false, false, Delivery::Background, &[])]
#[case::running_and_wanted_in_front("Browser", true, false, Delivery::Foreground, &[])]
fn given_application_when_launched_then_one_that_runs_is_left_alone(
    #[case] name: &str,
    #[case] activate: bool,
    #[case] expected_new: bool,
    #[case] expected: Delivery,
    #[case] log: &[&str],
) {
    // Given
    let mut bench = Bench::new();

    // When
    let answer = bench.computer.answer("agent", Ask::Launch { app: name.to_owned(), activate }).unwrap();

    // Then
    let Answer::Launched { is_new, delivery, .. } = answer else { panic!("{answer:?}") };
    assert_eq!((is_new, delivery), (expected_new, expected));
    assert_eq!(bench.log(), log);
}

#[rstest]
#[case::never_read(None, 0)]
#[case::too_long_ago(Some("agent"), 120_001)]
#[case::by_somebody_else(Some("other"), 0)]
fn given_no_current_snapshot_when_an_element_is_clicked_then_the_agent_has_to_look_again(
    #[case] reader: Option<&str>,
    #[case] later: u64,
) {
    // Given
    let mut bench = Bench::new();
    let ask = Ask::State { target: target(), look: Look::default() };
    reader.map(|reader| bench.computer.answer(reader, ask).unwrap());
    bench.clock.wait(Duration::from_millis(later));

    // When
    let refusal = bench.act(click(1)).unwrap_err();

    // Then
    assert_eq!((refusal.code, refusal.may_have_happened), (Code::ElementNotFound, false));
    assert!(bench.log().is_empty());
}

#[rstest]
#[case::renamed(|world: &mut World| world.node(2).title = Some("Delete".to_owned()))]
#[case::gone(|world: &mut World| world.nodes.retain(|node| node.element != 2))]
fn given_element_has_changed_when_clicked_then_nothing_is_sent(#[case] change: fn(&mut World)) {
    // Given
    let mut bench = Bench::seen(|_| {});
    change(&mut bench.world.lock().unwrap());

    // When
    let refusal = bench.act(click(1)).unwrap_err();

    // Then
    assert_eq!(refusal.code, Code::ElementNotFound);
    assert!(bench.log().is_empty());
}

#[rstest]
#[case::effect(changing(|world| world.node(2).title = Some("Saved".to_owned())), Doubt::AccessibilityActionUnasserted)]
#[case::new_window(changing(|world| world.windows.push(window(3, "Save As"))), Doubt::AccessibilityActionUnasserted)]
#[case::no_effect(None, Doubt::SuspectedNoop)]
fn given_button_when_clicked_then_it_is_pressed_without_the_pointer(
    #[case] effect: Option<Effect>,
    #[case] doubt: Doubt,
) {
    // Given
    let mut bench = Bench::seen(|_| {});
    bench.world.lock().unwrap().effect = effect;

    // When
    let state = bench.act(click(1));

    // Then
    let outcome = state.unwrap().outcome.unwrap();
    assert_eq!(
        (outcome.way, outcome.delivery, outcome.verification),
        (Way::Accessibility, Delivery::Background, DOUBT(doubt))
    );
    assert_eq!(bench.log(), ["press 2"]);
}

/// Each reading takes this long, except the first ones.
fn slow(clock: Arc<Waits>, takes: u64, quick: u32) -> Box<dyn Fn() + Send> {
    let done = AtomicU32::new(0);
    Box::new(move || {
        if done.fetch_add(1, Ordering::SeqCst) >= quick {
            clock.0.fetch_add(takes, Ordering::SeqCst);
        }
    })
}

/// The daemon ends everything after a minute, and then nobody knows what has happened.
#[rstest]
#[case::click_that_is_always_slow(click(1), 15_000, 0, 30_000)]
#[case::click_that_becomes_slow(click(1), 15_000, 1, 30_000)]
#[case::action_that_is_always_slow(Act::Perform { element: 2, action: "Copy".to_owned() }, 15_000, 0, 30_000)]
fn given_application_that_answers_slowly_when_acting_then_it_is_not_asked_again_and_again(
    #[case] act: Act,
    #[case] takes: u64,
    #[case] quick: u32,
    #[case] longest: u64,
) {
    // Given
    let mut bench = Bench::seen(|world| world.node(3).actions = vec!["Copy".to_owned()]);
    bench.world.lock().unwrap().reading = Some(slow(bench.clock.clone(), takes, quick));
    let before = bench.clock.now();

    // When
    let (_, verification) = told(bench.act(act));

    // Then
    assert_eq!(verification, DOUBT(Doubt::AccessibilityActionUnasserted));
    assert!(bench.clock.now() - before <= longest, "it took {} ms", bench.clock.now() - before);
}

/// Orca watches for a second, too, and says so however long a look takes: `observeLateChange` in
/// `native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift`.
#[rstest]
#[case::quick(0)]
#[case::large_window(400)]
#[case::slow_window(3_000)]
fn given_click_without_effect_when_each_look_takes_its_time_then_the_agent_hears_that_nothing_has_happened(
    #[case] takes: u64,
) {
    // Given
    let mut bench = Bench::seen(|_| {});
    bench.world.lock().unwrap().reading = Some(slow(bench.clock.clone(), takes, 0));
    let before = bench.clock.now();

    // When
    let (_, verification) = told(bench.act(click(1)));

    // Then
    assert_eq!(verification, DOUBT(Doubt::SuspectedNoop));
    assert!(bench.clock.now() - before <= 15_000, "it took {} ms", bench.clock.now() - before);
}

#[test]
fn given_slow_window_when_a_click_does_something_then_that_is_not_called_nothing() {
    // Given
    let mut bench = Bench::seen(|_| {});
    let reading = slow(bench.clock.clone(), 3_000, 0);
    {
        let mut world = bench.world.lock().unwrap();
        world.reading = Some(reading);
        world.effect = changing(|world| world.node(2).title = Some("Saved".to_owned()));
    }

    // When
    let (_, verification) = told(bench.act(click(1)));

    // Then
    assert_eq!(verification, DOUBT(Doubt::AccessibilityActionUnasserted));
}

/// Changes the window once this time has passed.
fn saves_after(bench: &Bench, time: u64) -> Box<dyn Fn() + Send> {
    let (world, clock) = (bench.world.clone(), bench.clock.clone());
    let due = clock.now() + time;
    Box::new(move || {
        if clock.now() >= due {
            world.lock().unwrap().node(2).title = Some("Saved".to_owned());
        }
    })
}

/// It comes after the first look has shown nothing.
#[rstest]
#[case::a_moment(100)]
#[case::almost_a_second(950)]
fn given_effect_that_comes_late_when_clicked_then_it_is_seen(#[case] time: u64) {
    // Given
    let mut bench = Bench::seen(|_| {});
    *bench.clock.1.lock().unwrap() = Some(saves_after(&bench, time));

    // When
    let (_, verification) = told(bench.act(click(1)));

    // Then
    assert_eq!(verification, DOUBT(Doubt::AccessibilityActionUnasserted));
}

#[test]
fn given_check_box_when_clicked_then_its_new_value_proves_it_and_only_changes_are_told() {
    // Given
    let mut bench = Bench::seen(|world| {
        world.nodes.push(node(8, 1, Kind::StaticText, "text", &"A long text that stays as it is. ".repeat(20)));
    });
    bench.world.lock().unwrap().effect = changing(|world| world.node(5).value = Some("1".to_owned()));

    // When
    let state = bench.act(click(4)).unwrap();

    // Then
    assert!(state.tree.contains("\n~ \t4 check box Wrap, Value: 1\n"), "{}", state.tree);
    assert!(!state.tree.contains("button Save"), "{}", state.tree);
    assert_eq!(state.outcome.unwrap().verification, VERIFIED(Property::Value));
}

#[rstest]
#[case::has_selection(true, (Way::Accessibility, VERIFIED(Property::Selection)))]
#[case::has_none(false, (Way::Synthetic, DOUBT(Doubt::SyntheticInput)))]
fn given_row_when_clicked_then_it_is_selected_or_the_pointer_is_used(
    #[case] can_select: bool,
    #[case] expected: (Way, Verification),
) {
    // Given
    let mut bench = Bench::seen(|world| world.can_select = can_select);

    // When
    let state = bench.act_in_front(click(6));

    // Then
    assert_eq!(told(state), expected);
}

#[test]
fn given_click_closes_the_window_when_done_then_another_one_is_shown() {
    // Given
    let mut bench = Bench::seen(|_| {});
    bench.world.lock().unwrap().effect = changing(|world| world.windows.retain(|window| window.id != Some(1)));

    // When
    let state = bench.act(click(1)).unwrap();

    // Then
    assert_eq!(state.window.title, "Settings");
    assert_eq!(state.outcome.unwrap().verification, DOUBT(Doubt::WindowChanged));
}

#[test]
fn given_disabled_button_when_it_is_enabled_soon_then_the_click_waits_for_it() {
    // Given
    let mut bench = Bench::seen(|world| world.node(2).is_disabled = true);
    let refused = bench.act(click(1)).unwrap_err();
    let world = bench.world.clone();
    *bench.clock.1.lock().unwrap() = Some(Box::new(move || world.lock().unwrap().node(2).is_disabled = false));

    // When
    let state = bench.act(click(1));

    // Then
    assert_eq!(refused.code, Code::ElementNotEnabled);
    assert!(state.is_ok(), "{state:?}");
    assert_eq!(bench.log(), ["press 2"]);
}

#[rstest]
#[case::menu(Kind::PopUpButton, "Size", Button::Left, None)]
#[case::dialog(Kind::Button, "Export…", Button::Left, None)]
#[case::context_menu(Kind::Button, "Save", Button::Right, None)]
#[case::control_click(Kind::Button, "Save", Button::Left, Some("ctrl"))]
fn given_click_that_would_open_something_over_the_user_when_in_background_then_nothing_is_sent(
    #[case] kind: Kind,
    #[case] name: &str,
    #[case] button: Button,
    #[case] modifiers: Option<&str>,
) {
    // Given
    let mut bench = Bench::seen(|world| {
        *world.node(2) = Node { can_press: true, ..node(2, 1, kind, "button", name) };
    });
    let modifiers = modifiers.map(str::to_owned);
    let act = Act::Click { place: Place::Element(1), button, count: 1, modifiers };

    // When
    let refusal = bench.act(act.clone()).unwrap_err();
    let in_front = bench.act_in_front(act);

    // Then
    assert_eq!(refusal.code, Code::BackgroundUnavailable);
    assert_eq!(in_front.unwrap().outcome.unwrap().delivery, Delivery::Foreground);
    assert_eq!(bench.log().len(), 2, "{:?}", bench.log());
}

#[rstest]
#[case::point(Place::Point(Point { x: 10.0, y: 20.0 }), Ok("Left 2 {} at 110,70"))]
#[case::outside(Place::Point(Point { x: 400.0, y: 20.0 }), Err(Code::InvalidArgument))]
#[case::negative(Place::Point(Point { x: -1.0, y: 20.0 }), Err(Code::InvalidArgument))]
#[case::element(Place::Element(1), Ok("Left 2 {} at 160,100"))]
fn given_double_click_when_in_front_then_the_pointer_goes_to_the_place(
    #[case] place: Place,
    #[case] expected: Result<&str, Code>,
) {
    // Given
    let mut bench = Bench::seen(|_| {});

    // When
    let state = bench.act_in_front(Act::Click { place, button: Button::Left, count: 2, modifiers: None });

    // Then
    assert_eq!(state.map(|_| bench.log().pop().unwrap()).map_err(|why| why.code), expected.map(str::to_owned));
}

#[rstest]
#[case::below_the_window(Some(Rect { x: 110.0, y: 900.0, width: 100.0, height: 20.0 }), "is out of view")]
#[case::nowhere(None, "has no place on the screen")]
#[case::no_width(Some(Rect { x: 110.0, y: 90.0, width: 0.0, height: 20.0 }), "has no place on the screen")]
fn given_element_that_cannot_be_seen_when_double_clicked_then_nothing_is_clicked(
    #[case] frame: Option<Rect>,
    #[case] why: &str,
) {
    // Given
    let mut bench = Bench::seen(|world| world.node(2).frame = frame);

    // When
    let act = Act::Click { place: Place::Element(1), button: Button::Left, count: 2, modifiers: None };
    let refusal = bench.act_in_front(act).unwrap_err();

    // Then
    assert_eq!(refusal, Refusal::new(Code::ElementNotClickable, format!("element 1 {why}")));
    assert!(!bench.log().iter().any(|done| done.contains(" at ")), "{:?}", bench.log());
}

#[rstest]
#[case::field(2, "Grace", Ok(VERIFIED(Property::Value)))]
#[case::secret(3, "secret", Ok(DOUBT(Doubt::ReadbackUnsupported)))]
#[case::button(1, "x", Err(Code::ValueNotSettable))]
fn given_element_when_its_value_is_set_then_it_is_read_back(
    #[case] element: usize,
    #[case] value: &str,
    #[case] expected: Result<Verification, Code>,
) {
    // Given
    let mut bench = Bench::seen(|_| {});

    // When
    let state = bench.act(Act::SetValue { element, value: value.to_owned() });

    // Then
    assert_eq!(state.map(|state| state.outcome.unwrap().verification).map_err(|why| why.code), expected);
}

#[test]
fn given_field_that_changes_what_it_gets_when_set_then_it_is_an_error_that_does_not_repeat_the_value() {
    // Given
    let mut bench = Bench::seen(|_| {});
    bench.world.lock().unwrap().effect = changing(|world| world.node(3).value = Some("1.00".to_owned()));

    // When
    let refusal = bench.act(Act::SetValue { element: 2, value: "one".to_owned() }).unwrap_err();

    // Then
    assert_eq!((refusal.code, refusal.may_have_happened), (Code::VerificationFailed, true));
    assert!(!refusal.message.contains("one,") && !refusal.message.contains("1.00"), "{}", refusal.message);
}

#[rstest]
#[case::into_an_element(Some(2), false, (Way::Accessibility, VERIFIED(Property::ElementText)))]
#[case::at_the_focus(None, false, (Way::Accessibility, VERIFIED(Property::FocusedText)))]
#[case::with_keys(None, true, (Way::Synthetic, VERIFIED(Property::FocusedText)))]
fn given_field_when_text_is_typed_then_it_lands_at_the_caret_and_is_read_back(
    #[case] element: Option<usize>,
    #[case] only_keys: bool,
    #[case] expected: (Way, Verification),
) {
    // Given
    let mut bench = Bench::seen(|world| {
        world.only_keys = only_keys;
        world.selection = Some(1..3);
    });

    // When
    let state = bench.act(Act::Type { element, text: "lan".to_owned() });

    // Then
    assert_eq!(told(state), expected);
    assert_eq!(bench.world.lock().unwrap().node(3).value.as_deref(), Some("Alan"));
}

#[rstest]
#[case::lost(3, Doubt::TextMismatch)]
#[case::secret(4, Doubt::SyntheticInput)]
#[case::list(7, Doubt::FocusNotTextField)]
fn given_typed_text_when_it_cannot_be_found_afterwards_then_the_reason_is_told(
    #[case] focused: u64,
    #[case] doubt: Doubt,
) {
    // Given
    let mut bench = Bench::seen(|world| {
        world.focused = Some(focused);
        world.only_keys = true;
        // Nothing arrives.
        world.effect = changing(|_| {});
    });

    // When
    let state = bench.act(Act::Type { element: None, text: "x".to_owned() });

    // Then
    assert_eq!(told(state), (Way::Synthetic, DOUBT(doubt)));
}

#[test]
fn given_text_to_paste_when_the_field_takes_only_keys_then_the_clipboard_is_used() {
    // Given
    let mut bench = Bench::seen(|world| world.only_keys = true);

    // When
    let state = bench.act(Act::Paste { text: " L.".to_owned() });

    // Then
    assert_eq!(told(state), (Way::Clipboard, VERIFIED(Property::FocusedText)));
    assert_eq!(bench.log(), ["paste"]);
}

#[rstest]
#[case::in_background(false, "Return", Err(Code::BackgroundUnavailable), &[])]
#[case::in_front(true, "Return", Ok(()), &["restore Notes", "keys Return"])]
#[case::dangerous(true, "cmd+q", Err(Code::SystemShortcutBlocked), &[])]
#[case::unknown(true, "Banana", Err(Code::InvalidArgument), &[])]
fn given_key_when_pressed_then_refusals_come_before_the_window_is_touched(
    #[case] is_in_front: bool,
    #[case] key: &str,
    #[case] expected: Result<(), Code>,
    #[case] log: &[&str],
) {
    // Given
    let mut bench = Bench::seen(|_| {});
    let act = if_chord(key);

    // When
    let state = if_front(&mut bench, is_in_front, act);

    // Then
    assert_eq!(state.map(drop).map_err(|why| why.code), expected);
    assert_eq!(bench.log(), log);
}

fn if_chord(key: &str) -> Act {
    let key = key.to_owned();
    if key.contains('+') {
        Act::Hotkey { keys: key, allow_system: false }
    } else {
        Act::Press { key, allow_system: false }
    }
}

fn if_front(bench: &mut Bench, is_in_front: bool, act: Act) -> Result<State, Refusal> {
    if is_in_front { bench.act_in_front(act) } else { bench.act(act) }
}

#[rstest]
#[case::exact("Copy", Ok("perform Copy on 3"))]
#[case::other_case("copy", Ok("perform Copy on 3"))]
#[case::unknown("Cut", Err("element 2 has no action `Cut`; it has: Copy, scroll up"))]
fn given_element_with_actions_when_one_is_performed_then_only_a_listed_one_is(
    #[case] action: &str,
    #[case] expected: Result<&str, &str>,
) {
    // Given
    let mut bench = Bench::seen(|world| world.node(3).actions = vec!["Copy".to_owned(), "scroll up".to_owned()]);

    // When
    let state = bench.act(Act::Perform { element: 2, action: action.to_owned() });

    // Then
    let told = state.map(|_| bench.log().pop().unwrap()).map_err(|why| why.message);
    assert_eq!(told, expected.map(str::to_owned).map_err(str::to_owned));
}

#[rstest]
#[case::down(0.5, 0.7, VERIFIED(Property::ScrollPosition))]
#[case::wrong_way(0.5, 0.3, DOUBT(Doubt::ScrollDirectionMismatch))]
#[case::nothing(0.5, 0.5, DOUBT(Doubt::SuspectedNoop))]
#[case::at_the_end(1.0, 1.0, VERIFIED(Property::ScrollPosition))]
fn given_list_when_scrolled_down_then_its_position_tells_whether_it_worked(
    #[case] before: f64,
    #[case] after: f64,
    #[case] expected: Verification,
) {
    // Given
    let mut bench = Bench::seen(|world| world.position = Some(before));
    bench.world.lock().unwrap().effect = changing(move |world| world.position = Some(after));

    // When
    let place = Place::Element(6);
    let state = bench.act(Act::Scroll { place, direction: Direction::Down, pages: 1.0 });

    // Then
    let outcome = state.unwrap().outcome.unwrap();
    assert_eq!((outcome.verification, outcome.scrolled), (expected, Some(Scrolled { before, after })));
    assert_eq!(bench.log(), ["scroll 6 Down 1"]);
}

#[test]
fn given_list_that_only_the_wheel_moves_when_scrolled_in_background_then_nothing_is_sent() {
    // Given
    let mut bench = Bench::seen(|world| world.can_scroll = false);
    let place = Place::Point(Point { x: 20.0, y: 125.0 });

    // When
    let state = bench.act(Act::Scroll { place, direction: Direction::Down, pages: 1.0 });

    // Then
    assert_eq!(state.unwrap_err().code, Code::BackgroundUnavailable);
    assert!(bench.log().is_empty());
}

#[test]
fn given_part_of_a_window_when_read_then_the_rest_can_still_be_acted_on() {
    // Given
    let mut bench = Bench::seen(|_| {});

    // When
    let part = bench.look(Look { element: Some(5), ..Look::default() }).unwrap();
    let state = bench.act(click(1));

    // Then
    assert!(part.tree.contains(
        "Showing element 5 and its descendants.

5 scroll area
	6 row first note

No UI"
    ));
    assert!(state.is_ok(), "{state:?}");
}

#[test]
fn given_many_windows_when_read_then_only_the_last_ones_are_kept() {
    // Given
    let mut bench = Bench::new();
    let ask = Ask::State { target: target(), look: Look::default() };
    bench.world.lock().unwrap().nodes.push(node(99, 1, Kind::Button, "button", "Old"));
    bench.computer.answer("first", ask.clone()).unwrap();
    bench.world.lock().unwrap().nodes.pop();

    // When
    (0..32).for_each(|agent| drop(bench.computer.answer(&agent.to_string(), ask.clone()).unwrap()));

    // Then
    assert_eq!(bench.world.lock().unwrap().kept, (1..=7).collect());
}

#[rstest]
#[case::text(Condition::Text("saved".to_owned()), changing(|world| world.node(7).title = Some("Saved".to_owned())))]
#[case::enabled(Condition::Enabled("Save".to_owned()), changing(|world| world.node(2).is_disabled = false))]
#[case::window(Condition::WindowTitle("export".to_owned()), changing(|world| world.windows.push(window(3, "Export"))))]
fn given_window_when_waited_for_a_change_then_it_ends_with_the_change(
    #[case] condition: Condition,
    #[case] effect: Option<Effect>,
) {
    // Given
    let mut bench = Bench::with(|world| world.node(2).is_disabled = true);
    let (world, clock) = (bench.world.clone(), bench.clock.clone());
    let at = clock.clone();
    *clock.1.lock().unwrap() = Some(Box::new(move || {
        let is_time = at.now() == 1000;
        effect.iter().filter(|_| is_time).for_each(|effect| effect(&mut world.lock().unwrap()));
    }));

    // When
    let longest = Duration::from_secs(10);
    let answer = wait(&*clock, &target(), &condition, longest, |ask| bench.computer.answer("agent", ask));

    // Then
    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(clock.now(), 1000);
}

#[rstest]
#[case::never("Notes", "Saved", Code::WaitTimeout, 1000)]
#[case::not_running("Mail", "Saved", Code::WaitTimeout, 1000)]
#[case::blocked("1Password", "Saved", Code::AppBlocked, 0)]
fn given_condition_that_never_holds_when_waited_then_it_ends_in_time(
    #[case] name: &str,
    #[case] text: &str,
    #[case] expected: Code,
    #[case] after: u64,
) {
    // Given
    let mut bench = Bench::with(|world| world.apps.push(app("1Password", "com.1password.1password", 40)));
    let target = Target { app: name.to_owned(), window: None };
    let condition = Condition::Text(text.to_owned());

    // When
    let clock = bench.clock.clone();
    let answer = wait(&*clock, &target, &condition, Duration::from_secs(1), |ask| bench.computer.answer("agent", ask));

    // Then
    assert_eq!((answer.unwrap_err().code, clock.now()), (expected, after));
}

/// Who is in front before, whether the window is to be brought there, and what happens meanwhile.
#[rstest]
#[case::nobody_moves(OTHER, false, None, Delivery::Background)]
#[case::it_comes_by_itself(OTHER, false, changing(|world| world.front = EDITOR), Delivery::Foreground)]
#[case::somebody_else_comes(OTHER, true, changing(|world| world.front = 99), Delivery::Background)]
#[case::it_was_there(EDITOR, false, None, Delivery::Background)]
#[case::it_was_asked_for(EDITOR, true, None, Delivery::Foreground)]
fn given_action_when_done_then_it_says_whether_the_window_came_forward(
    #[case] front: u32,
    #[case] restores: bool,
    #[case] effect: Option<Effect>,
    #[case] expected: Delivery,
) {
    // Given
    let mut bench = Bench::seen(|world| world.front = front);
    bench.world.lock().unwrap().effect = effect;

    // When
    let state = if_front(&mut bench, restores, click(1));

    // Then
    assert_eq!(state.unwrap().outcome.unwrap().delivery, expected);
}

const NOWHERE: Place = Place::Point(Point { x: f64::NAN, y: 20.0 });
const HERE: Place = Place::Point(Point { x: 20.0, y: 20.0 });

fn click_at(place: Place, count: u8) -> Act {
    Act::Click { place, button: Button::Left, count, modifiers: None }
}

fn scroll_at(place: Place, pages: f64) -> Act {
    Act::Scroll { place, direction: Direction::Down, pages }
}

#[rstest]
#[case::no_number(click_at(NOWHERE, 1))]
#[case::endless(click_at(Place::Point(Point { x: 20.0, y: f64::INFINITY }), 1))]
#[case::above(click_at(Place::Point(Point { x: 20.0, y: -1.0 }), 1))]
#[case::no_click(click_at(HERE, 0))]
#[case::many_clicks(click_at(HERE, 200))]
#[case::scroll_nowhere(scroll_at(NOWHERE, 1.0))]
#[case::no_page(scroll_at(HERE, 0.0))]
#[case::backwards(scroll_at(HERE, -1.0))]
#[case::many_pages(scroll_at(HERE, 1e9))]
#[case::drag_from_nowhere(Act::Drag { from: NOWHERE, to: HERE })]
#[case::drag_to_nowhere(Act::Drag { from: HERE, to: NOWHERE })]
#[case::no_text(Act::Type { element: None, text: String::new() })]
#[case::nothing_to_paste(Act::Paste { text: String::new() })]
fn given_senseless_action_when_asked_then_it_is_refused_before_the_window_is_touched(#[case] act: Act) {
    // Given
    let mut bench = Bench::seen(|_| {});

    // When
    let refusal = bench.act_in_front(act).unwrap_err();

    // Then
    assert_eq!(refusal.code, Code::InvalidArgument);
    assert!(bench.log().is_empty(), "{:?}", bench.log());
}

/// Control and a click are a menu on macOS only.
#[rstest]
#[case::right(Button::Right, None, "a menu for the element needs the window in front, so nothing was sent")]
#[case::control(Button::Left, Some("ctrl"), "only in front")]
fn given_linux_when_clicked_in_background_then_only_a_right_click_is_a_menu(
    #[case] button: Button,
    #[case] modifiers: Option<&str>,
    #[case] expected: &str,
) {
    // Given
    let mut bench = Bench::seen(|world| world.platform = Platform::Linux);
    let modifiers = modifiers.map(str::to_owned);

    // When
    let refusal = bench.act(Act::Click { place: Place::Element(1), button, count: 1, modifiers }).unwrap_err();

    // Then
    assert_eq!((refusal.code, refusal.message.as_str()), (Code::BackgroundUnavailable, expected));
}

#[rstest]
#[case::choice_of_a_group(Kind::RadioButton, "1", VERIFIED(Property::Value))]
#[case::choice_that_is_not_taken(Kind::RadioButton, "0", DOUBT(Doubt::SuspectedNoop))]
#[case::switch(Kind::CheckBox, "1", DOUBT(Doubt::SuspectedNoop))]
fn given_control_that_stays_as_it_is_when_clicked_then_only_a_chosen_one_is_right(
    #[case] kind: Kind,
    #[case] value: &str,
    #[case] expected: Verification,
) {
    // Given
    let mut bench = Bench::seen(|world| {
        *world.node(5) = Node { can_press: true, value: Some(value.to_owned()), ..node(5, 1, kind, "control", "Wrap") };
    });

    // When
    let state = bench.act(click(4));

    // Then
    assert_eq!(told(state), (Way::Accessibility, expected));
}

#[rstest]
#[case::never_told(None, "x", Ok(DOUBT(Doubt::ReadbackUnsupported)))]
#[case::emptied(Some("Ada"), "x", Err(Code::VerificationFailed))]
fn given_field_that_tells_nothing_when_set_then_it_matters_whether_it_ever_did(
    #[case] before: Option<&str>,
    #[case] value: &str,
    #[case] expected: Result<Verification, Code>,
) {
    // Given
    let mut bench = Bench::seen(|world| world.node(3).value = before.map(str::to_owned));
    bench.world.lock().unwrap().effect = changing(|world| world.node(3).value = None);

    // When
    let state = bench.act(Act::SetValue { element: 2, value: value.to_owned() });

    // Then
    assert_eq!(state.map(|state| state.outcome.unwrap().verification).map_err(|why| why.code), expected);
}

#[rstest]
#[case::switch(5, Kind::CheckBox, true)]
#[case::fixed_field(3, Kind::TextField, false)]
fn given_element_that_takes_no_text_when_typed_into_then_nothing_is_written(
    #[case] element: u64,
    #[case] kind: Kind,
    #[case] is_settable: bool,
) {
    // Given
    let mut bench = Bench::seen(|world| {
        world.node(element).kind = kind;
        world.node(element).is_settable = is_settable;
        world.focused = Some(element);
        world.selection = Some(0..0);
    });
    let index = usize::try_from(element - 1).unwrap();

    // When
    let refusal = bench.act(Act::Type { element: Some(index), text: "x".to_owned() }).unwrap_err();
    let at_focus = bench.act(Act::Type { element: None, text: "x".to_owned() }).unwrap();

    // Then
    assert_eq!(refusal.code, Code::ValueNotSettable);
    assert_eq!(at_focus.outcome.unwrap().way, Way::Synthetic);
    assert_eq!(bench.log(), ["type"]);
}

#[rstest]
#[case::key("Return", "press key")]
#[case::shortcut("cmd+a", "hotkey")]
#[case::shortcut_without_a_letter("shift+Return", "hotkey")]
fn given_key_when_pressed_then_the_answer_names_it(#[case] key: &str, #[case] expected: &str) {
    // Given
    let mut bench = Bench::seen(|_| {});

    // When
    let state = bench.act_in_front(if_chord(key));

    // Then
    assert_eq!(state.unwrap().outcome.unwrap().action, expected);
}

/// Two lists next to each other. The second has a row in a group, and the first is above the place that is pointed at.
#[rstest]
#[case::row(Place::Element(9), "scroll 8 Up 1")]
#[case::row_of_the_first(Place::Element(6), "scroll 6 Up 1")]
#[case::point_in_the_second(Place::Point(Point { x: 220.0, y: 20.0 }), "scroll 8 Up 1")]
#[case::point_in_the_first(Place::Point(Point { x: 20.0, y: 125.0 }), "scroll 6 Up 1")]
fn given_two_lists_when_scrolled_then_the_one_around_the_place_moves(#[case] place: Place, #[case] expected: &str) {
    // Given
    let mut bench = Bench::seen(|world| {
        let frame = Some(Rect { x: 300.0, y: 50.0, width: 100.0, height: 100.0 });
        world.nodes.push(Node { frame, ..node(8, 1, Kind::ScrollArea, "scroll area", "") });
        world.nodes.push(node(9, 2, Kind::Group, "group", "today"));
        world.nodes.push(node(10, 3, Kind::Row, "row", "second note"));
        world.position = Some(0.0);
    });

    // When
    let state = bench.act(Act::Scroll { place, direction: Direction::Up, pages: 1.0 });

    // Then
    assert_eq!(told(state), (Way::Accessibility, VERIFIED(Property::ScrollPosition)));
    assert_eq!(bench.log(), [expected]);
}

#[rstest]
#[case::both(None, &["request Accessibility", "request Screenshots"])]
#[case::one(Some(Permission::Screenshots), &["request Screenshots"])]
fn given_missing_permission_when_requested_then_only_that_is_asked_for(
    #[case] only: Option<Permission>,
    #[case] expected: &[&str],
) {
    // Given
    let mut bench = Bench::new();

    // When
    let answer = bench.computer.answer("agent", Ask::Permissions { request: true, only });

    // Then
    assert!(matches!(answer, Ok(Answer::Permissions(_))), "{answer:?}");
    assert_eq!(bench.log(), expected);
}

#[rstest]
#[case::helper_of_the_same_name("notes", EDITOR)]
#[case::only_a_helper("Agent", 5)]
#[case::other_letters("\u{e9}DITEUR", 6)]
fn given_applications_of_one_name_when_named_then_the_one_with_windows_is_meant(
    #[case] name: &str,
    #[case] expected: u32,
) {
    // Given
    let helper = |name: &str, pid| App { is_accessory: true, ..app(name, "org.example.helper", pid) };
    let mut bench = Bench::with(|world| {
        world.apps.insert(0, helper("Notes", 4));
        world.apps.insert(0, helper("Agent", 5));
        world.apps.push(app("\u{c9}diteur", "org.example.editeur", 6));
    });

    // When
    let target = Target { app: name.to_owned(), window: None };
    let state = Bench::state(bench.computer.answer("agent", Ask::State { target, look: Look::default() }));

    // Then
    assert_eq!(state.unwrap().app.pid, expected);
}

#[rstest]
#[case::main_one(|_: &mut World| {}, 1)]
#[case::one_on_the_screen(|world: &mut World| world.windows[0].is_off_screen = true, 2)]
#[case::one_with_a_title(|world: &mut World| { world.windows[0].is_main = false; world.windows[0].title.clear(); }, 2)]
#[case::largest(|world: &mut World| { world.windows[0].is_main = false; world.windows[1].frame.width = 900.0; }, 2)]
#[case::first_of_equal_ones(|world: &mut World| world.windows[0].is_main = false, 1)]
fn given_several_windows_when_none_is_named_then_the_likeliest_is_read(
    #[case] change: fn(&mut World),
    #[case] expected: u64,
) {
    // Given
    let mut bench = Bench::with(change);

    // When
    let state = bench.look(Look::default()).unwrap();

    // Then
    assert_eq!(state.window.id, Some(expected));
}

#[rstest]
#[case::usual(Look::default(), true, true)]
#[case::whole_tree(Look { full_tree: true, ..Look::default() }, false, true)]
#[case::search(Look { query: Some("save".to_owned()), ..Look::default() }, false, false)]
#[case::first_ones(Look { most: Some(2), ..Look::default() }, false, false)]
fn given_look_after_an_action_when_told_then_it_has_the_part_that_was_asked_for(
    #[case] look: Look,
    #[case] tells_changes: bool,
    #[case] has_new_row: bool,
) {
    // Given
    let mut bench = Bench::seen(|world| {
        world.nodes.push(node(8, 1, Kind::StaticText, "text", &"A long text that stays as it is. ".repeat(20)));
    });
    bench.world.lock().unwrap().effect = changing(|world| world.node(7).title = Some("other note".to_owned()));

    // When
    let state =
        Bench::state(bench.computer.answer("agent", Ask::Act { target: target(), act: click(1), look })).unwrap();

    // Then
    assert_eq!(state.changes.is_some(), tells_changes, "{}", state.tree);
    assert_eq!(state.tree.contains("other note"), has_new_row, "{}", state.tree);
}

#[test]
fn given_two_elements_of_one_text_when_one_is_disabled_then_waiting_goes_on() {
    // Given
    let mut bench = Bench::with(|world| {
        world.nodes.push(Node { is_disabled: true, ..node(8, 1, Kind::Button, "button", "Save all") });
    });
    let (clock, condition) = (bench.clock.clone(), Condition::Enabled("Save".to_owned()));

    // When
    let answer =
        wait(&*clock, &target(), &condition, Duration::from_secs(1), |ask| bench.computer.answer("agent", ask));

    // Then
    assert_eq!(answer.unwrap_err().code, Code::WaitTimeout);
}

#[rstest]
#[case::switch("true", "1", true)]
#[case::other_way("false", "1", false)]
#[case::number("2", "2.0", true)]
#[case::other_number("2", "3.0", false)]
#[case::spaces_of_a_browser("a b", "a\u{a0}b", true)]
fn given_value_in_another_form_when_set_then_it_counts_when_it_means_the_same(
    #[case] wanted: &str,
    #[case] held: &'static str,
    #[case] expected: bool,
) {
    // Given
    let mut bench = Bench::seen(|_| {});
    bench.world.lock().unwrap().effect = changing(move |world| world.node(3).value = Some(held.to_owned()));

    // When
    let state = bench.act(Act::SetValue { element: 2, value: wanted.to_owned() });

    // Then
    assert_eq!(state.is_ok(), expected, "{state:?}");
}

#[test]
fn given_field_that_took_a_part_of_the_text_when_typing_then_the_text_is_not_sent_again() {
    // Given
    let mut bench = Bench::seen(|world| world.takes_a_part = true);

    // When
    let refusal = bench.act(Act::Type { element: None, text: "pay 100".to_owned() }).unwrap_err();

    // Then
    assert!(refusal.may_have_happened);
    assert_eq!(bench.log(), ["insert a part"]);
}

/// A list that stands before the row at the same depth is not around it, whether the window or only a part was read last.
#[rstest]
#[case::whole_window(None)]
#[case::part_of_it(Some(7))]
fn given_list_next_to_a_row_when_the_row_is_scrolled_then_the_list_stays(#[case] part: Option<usize>) {
    // Given
    let mut bench = Bench::seen(|world| {
        world.nodes.push(Node { actions: vec!["scroll up".to_owned()], ..node(8, 1, Kind::Group, "group", "notes") });
        world.nodes.push(node(9, 2, Kind::Group, "group", "today"));
        world.nodes.push(node(10, 3, Kind::ScrollArea, "scroll area", ""));
        world.nodes.push(node(11, 2, Kind::Row, "row", "second note"));
    });
    bench.look(Look { element: part, ..Look::default() }).unwrap();

    // When
    let state = bench.act(Act::Scroll { place: Place::Element(10), direction: Direction::Up, pages: 1.0 }).map(drop);

    // Then
    assert_eq!(state, Ok(()));
    assert_eq!(bench.log(), ["scroll 8 Up 1"]);
}
