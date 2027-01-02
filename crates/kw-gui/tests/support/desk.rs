//! The main window with a daemon that the test plays.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};

use gpui::{
    Action, App, AppContext, Entity, ExternalPaths, FileDropEvent, HeadlessAppContext, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, WindowHandle,
    point, px, size,
};
use gpui_component::Root;
use kw_app::api::{Failure, Reply, Request, State};
use kw_core::id::SessionId;
use kw_core::languages::Tool;
use kw_core::layout::{Content, Tab};
use kw_core::project::Project;
use kw_core::removal::{Known, RemovalFacts};
use kw_core::session::Session;
use kw_core::settings::Settings;
use kw_core::ui::Ui;
use kw_gui::ghostty::{Color, Settings as TerminalSettings};
use kw_gui::languages::{Hear, NotStarted, Starter};
use kw_gui::pane::Link;
use kw_gui::shell::Shell;
use kw_gui::shortcuts;
use kw_gui::store::Store;
pub use kw_gui::store::now;
use kw_lsp::Client;
use serde_json::{Value, json};

use super::{FakeDaemon, application, shot, wait_for};

pub struct Desk {
    pub cx: HeadlessAppContext,
    pub window: WindowHandle<Root>,
    pub store: Entity<Store>,
    pub daemon: Arc<FakeDaemon>,
    pub states: mpsc::Sender<State>,
}

pub fn session(id: &str, workspace: &str, dir: &str, title: &str) -> Value {
    json!({
        "id": id, "workspace": workspace, "start_dir": dir, "cwd": dir, "command": [], "name": null, "title": title,
        "size": {"cols": 60, "rows": 12}, "started_at": now(), "title_at": now(), "title_front": null,
        "state": "running",
    })
}

/// The same state for somebody who has chosen these settings.
pub fn chosen(settings: Settings, mut value: Value) -> Value {
    value["settings"] = json!({"settings": settings, "is_readable": true});
    value
}

pub fn state(value: Value) -> State {
    serde_json::from_value(value).unwrap()
}

/// Two projects with worktrees, agents in several states, and an agent with subagents.
pub fn busy() -> Value {
    let agent = |id: &str, kind: &str, session: &str, workspace: &str, task: &str, activity: Value, crew: Value| {
        json!({
            "id": id, "kind": kind, "session": session, "workspace": workspace, "cwd": "/code/shop/packages/web",
            "conversation": null, "pid": 1, "task": task, "started_at": now() - 600_000, "began_at": now() - 700_000,
            "title_owner": false, "in_front": false, "ended_at": null, "crew": crew,
            "status": {"activity": activity, "source": "hook", "since": now() - 120_000, "seen": false, "updated": now()},
        })
    };
    let member = |id: &str, parent: Value, kind: &str, task: &str| {
        json!({
            "id": id, "parent": parent, "kind": kind, "task": task, "workspace": null, "cwd": null,
            "started_at": now() - 90_000, "ended_at": null,
        })
    };
    let workspace = |id: &str, project: &str, path: &str, name: &str, is_main: bool| {
        json!({
            "id": id, "project": project, "path": path, "name": name, "branch": name, "head": null, "is_main": is_main,
            "locked": false, "present": true, "ignores_case": true, "created_by_us": true, "base_ref": null,
            "port_base": 41000, "pinned": false, "note": "", "created_at": now(),
        })
    };
    json!({
        "projects": [
            {"id": "pr_1", "name": "shop", "root": "/code/shop", "kind": "git", "start_dir": null, "added_at": now()},
            {"id": "pr_2", "name": "notes", "root": "/code/notes", "kind": "git", "start_dir": null, "added_at": now()},
        ],
        "workspaces": [
            workspace("ws_1", "pr_1", "/code/shop", "main", true),
            workspace("ws_2", "pr_1", "/code/shop-fix-login", "fix-login", false),
            workspace("ws_3", "pr_1", "/code/shop-checkout", "checkout", false),
            workspace("ws_4", "pr_2", "/code/notes", "main", true),
        ],
        "archives": [],
        "sessions": [
            session("se_1", "ws_2", "/code/shop-fix-login/packages/web", "zsh"),
            session("se_2", "ws_2", "/code/shop-fix-login", "npm run dev"),
            session("se_3", "ws_3", "/code/shop-checkout", "codex"),
            session("se_4", "ws_4", "/code/notes", "claude"),
        ],
        "agents": [
            agent("ag_1", "claude", "se_1", "ws_2", "Fix the login redirect", json!("working"), json!([
                member("a", json!("agent"), "Explore", "Find the redirect"),
                member("b", json!({"subagent": "a"}), "Explore", "Read the router"),
                member("c", json!("unknown"), "code-reviewer", "Check the change"),
            ])),
            agent("ag_2", "codex", "se_3", "ws_3", "Port the checkout", json!({"needs_you": "permission"}), json!([])),
            agent("ag_3", "claude", "se_4", "ws_4", "Sort the notes", json!({"done": "completed"}), json!([])),
        ],
    })
}

pub fn desk(ui: Ui, value: Value) -> Desk {
    desk_with(ui, value, |_| None)
}

/// A daemon that answers this way from the beginning.
pub fn desk_with(
    ui: Ui,
    value: Value,
    answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
) -> Desk {
    desk_with_tools(ui, value, answer, Arc::new(NoTools))
}

/// A daemon that lets watches open and answers everything else this way.
pub fn desk_with_watching(
    ui: Ui,
    value: Value,
    answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
) -> Desk {
    let reply = move |request: &Request| match request {
        Request::Ui => Some(Ok(Reply::Ui(Box::new(ui.clone())))),
        _ => answer(request),
    };
    let mut desk = open_with(
        reply,
        value,
        |daemon| {
            daemon.allows_watch.store(true, Ordering::SeqCst);
        },
        Arc::new(NoTools),
        USUAL,
        |_| {},
    );
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the first state", |cx| store.read_with(cx, |store, _| store.is_ready()));
    desk
}

/// Of the window.
const USUAL: (f32, f32) = (1180.0, 720.0);

/// Nothing is installed.
pub struct NoTools;

impl Starter for NoTools {
    fn start(&self, _: &'static Tool, _: &Path, _: Hear) -> Result<Client, NotStarted> {
        Err(NotStarted::NotInstalled)
    }
}

pub fn desk_with_tools(
    ui: Ui,
    value: Value,
    answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
    starter: Arc<dyn Starter>,
) -> Desk {
    let reply = move |request: &Request| match request {
        Request::Ui => Some(Ok(Reply::Ui(Box::new(ui.clone())))),
        _ => answer(request),
    };
    let mut desk = open_with(reply, value, |_| {}, starter, USUAL, |_| {});
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the first state", |cx| store.read_with(cx, |store, _| store.is_ready()));
    desk
}

/// With what the application has before there is a window.
pub fn desk_with_globals(ui: Ui, value: Value, globals: impl FnOnce(&mut App)) -> Desk {
    let reply = move |request: &Request| match request {
        Request::Ui => Some(Ok(Reply::Ui(Box::new(ui.clone())))),
        _ => None,
    };
    let mut desk = open_with(reply, value, |_| {}, Arc::new(NoTools), USUAL, globals);
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the first state", |cx| store.read_with(cx, |store, _| store.is_ready()));
    desk
}

/// A window of another size.
pub fn desk_of(
    size: (f32, f32),
    ui: Ui,
    value: Value,
    answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
) -> Desk {
    let reply = move |request: &Request| match request {
        Request::Ui => Some(Ok(Reply::Ui(Box::new(ui.clone())))),
        _ => answer(request),
    };
    let mut desk = open_with(reply, value, |_| {}, Arc::new(NoTools), size, |_| {});
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the first state", |cx| store.read_with(cx, |store, _| store.is_ready()));
    desk
}

/// A window that may not know yet how it looked.
pub fn opening(
    answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
    value: Value,
    before: impl FnOnce(&FakeDaemon),
) -> Desk {
    open_with(answer, value, before, Arc::new(NoTools), USUAL, |_| {})
}

fn open_with(
    answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
    value: Value,
    before: impl FnOnce(&FakeDaemon),
    starter: Arc<dyn Starter>,
    (width, height): (f32, f32),
    globals: impl FnOnce(&mut App),
) -> Desk {
    let (daemon, states) = FakeDaemon::new();
    *daemon.answer.lock().unwrap() = Some(Arc::new(answer));
    before(&daemon);
    let screen =
        "~/shop-fix-login/packages/web \x1b[32mfix-login\x1b[0m\r\n$ claude\r\n\r\nI will look at the redirect first.";
    daemon.screens.lock().unwrap().insert(SessionId::new("se_1"), screen.to_owned());
    let mut cx = application();
    cx.update(globals);
    let backend = daemon.clone();
    let mut store = None;
    let settings = TerminalSettings { background: Some(Color(23, 22, 20)), ..TerminalSettings::default() };
    let window = cx.open_window(size(px(width), px(height)), |window, cx| {
        gpui_component::init(cx);
        kw_gui::syntax::prepare();
        shortcuts::install(cx);
        let own = cx.new(|cx| Store::new(backend, cx));
        store = Some(own.clone());
        let shell = cx.new(|cx| Shell::new(own, settings, starter, window, cx));
        cx.new(|cx| Root::new(shell, window, cx))
    });
    let (window, store) = (window.unwrap(), store.unwrap());
    states.send(state(value)).unwrap();
    Desk { cx, window, store, daemon, states }
}

impl Desk {
    pub fn shell(&self) -> Entity<Shell> {
        self.window.read_with(&self.cx, |root, _| root.view().clone().downcast::<Shell>().unwrap()).unwrap()
    }

    /// The keys differ between macOS and the others.
    pub fn press(&mut self, mac: &'static str, other: &'static str) {
        let keystroke = Keystroke::parse(if cfg!(target_os = "macos") { mac } else { other }).unwrap();
        self.cx.update_window(self.window.into(), |_, window, cx| window.dispatch_keystroke(keystroke, cx)).unwrap();
        self.cx.run_until_parked();
    }

    /// Changes the settings, as a dialog would.
    pub fn chooses(&mut self, change: impl FnOnce(&mut Settings)) {
        self.store.update(&mut self.cx, |store, cx| store.change_settings(change, cx));
        self.settle();
    }

    pub fn does(&mut self, action: impl Action) {
        self.does_one(&action);
    }

    /// For a test that has a case for each of several actions.
    pub fn does_one(&mut self, action: &dyn Action) {
        let action = action.boxed_clone();
        self.cx.update_window(self.window.into(), |_, window, cx| window.dispatch_action(action, cx)).unwrap();
        self.cx.run_until_parked();
    }

    pub fn write(&mut self, text: &str) {
        for letter in text.chars() {
            let text = letter.to_string();
            let keystroke = Keystroke { key: text.clone(), key_char: Some(text), ..Keystroke::default() };
            self.cx
                .update_window(self.window.into(), |_, window, cx| window.dispatch_keystroke(keystroke, cx))
                .unwrap();
        }
        self.cx.run_until_parked();
    }

    pub fn opened(&mut self, session: &str) {
        let daemon = self.daemon.clone();
        wait_for(&mut self.cx, session, |_| daemon.times_opened(session) > 0);
        self.is_live(session);
    }

    /// What the daemon has answered is shown. Keys that come before go to what was there until then.
    pub fn is_live(&mut self, session: &str) {
        let (shell, session) = (self.shell(), kw_core::id::SessionId::new(session));
        wait_for(&mut self.cx, "a terminal", |cx| {
            shell.read_with(cx, |shell, cx| !matches!(shell.link_of(&session, cx), None | Some(Link::Connecting)))
        });
    }

    /// The daemon answers this way. What it does not say is done without an answer.
    pub fn answers(&self, answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static) {
        *self.daemon.answer.lock().unwrap() = Some(Arc::new(answer));
    }

    /// The next terminal gets this id.
    pub fn starts(&self, id: &'static str) {
        let new: Session = serde_json::from_value(session(id, "ws_2", "/code/shop", id)).unwrap();
        self.answers(move |request| {
            matches!(request, Request::CreateSession(_)).then(|| Ok(Reply::Session(new.clone())))
        });
    }

    /// The daemon tells its new state, and the window has it.
    pub fn learns(&mut self, value: Value) {
        let new = state(value);
        self.states.send(new.clone()).unwrap();
        let store = self.store.clone();
        // The daemon counts the changes of the settings by itself.
        let is_there = |store: &Store| State { settings: new.settings.clone(), ..store.state.clone() } == new;
        wait_for(&mut self.cx, "the new state", |cx| store.read_with(cx, |store, _| is_there(store)));
        self.cx.run_until_parked();
    }

    /// From the top left corner of the window.
    pub fn click(&mut self, button: MouseButton, x: f32, y: f32) {
        self.clicks(button, x, y, 1);
    }

    pub fn clicks(&mut self, button: MouseButton, x: f32, y: f32, click_count: usize) {
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                let (position, modifiers) = (point(px(x), px(y)), Modifiers::default());
                let down = MouseDownEvent { button, position, modifiers, click_count, first_mouse: false };
                let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
                window.dispatch_event(PlatformInput::MouseDown(down), cx);
                window.dispatch_event(PlatformInput::MouseUp(up), cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Carries what is at one place to another one.
    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32), name: &str) {
        let place = |(x, y): (f32, f32)| point(px(x), px(y));
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        let moved =
            |position| PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(button), modifiers });
        let position = place(from);
        let down = MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
        let up = MouseUpEvent { button, position: place(to), modifiers, click_count: 1 };
        let near = place((from.0 + 6.0, from.1 + 6.0));
        for event in [PlatformInput::MouseDown(down), moved(near), moved(place(to)), moved(place(to))] {
            self.cx.update_window(self.window.into(), |_, window, cx| window.dispatch_event(event, cx)).unwrap();
            self.cx.run_until_parked();
        }
        shot(&mut self.cx, self.window.into(), name);
        self.cx
            .update_window(self.window.into(), |_, window, cx| window.dispatch_event(PlatformInput::MouseUp(up), cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Presses the mouse and moves it to these places before the window draws again: it tells more often where it is.
    pub fn drags_between_two_pictures(&mut self, from: (f32, f32), places: &[(f32, f32)]) {
        let place = |(x, y): (f32, f32)| point(px(x), px(y));
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        let down = MouseDownEvent { button, position: place(from), modifiers, click_count: 1, first_mouse: false };
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                window.dispatch_event(PlatformInput::MouseDown(down), cx)
            })
            .unwrap();
        self.cx.run_until_parked();
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                for to in places {
                    let moved = MouseMoveEvent { position: place(*to), pressed_button: Some(button), modifiers };
                    window.dispatch_event(PlatformInput::MouseMove(moved), cx);
                }
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Without having told before that the mouse is there.
    pub fn lets_go(&mut self, (x, y): (f32, f32)) {
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        let up = MouseUpEvent { button, position: point(px(x), px(y)), modifiers, click_count: 1 };
        self.cx
            .update_window(self.window.into(), |_, window, cx| window.dispatch_event(PlatformInput::MouseUp(up), cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Moves the mouse without a button.
    pub fn hovers_at(&mut self, (x, y): (f32, f32)) {
        let moved =
            MouseMoveEvent { position: point(px(x), px(y)), pressed_button: None, modifiers: Modifiers::default() };
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                window.dispatch_event(PlatformInput::MouseMove(moved), cx)
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Drops files of another application, as the system tells about it.
    pub fn drops(&mut self, files: &[&Path], (x, y): (f32, f32), name: &str) {
        self.hovers(files, (x, y));
        shot(&mut self.cx, self.window.into(), name);
        let last = PlatformInput::FileDrop(FileDropEvent::Submit { position: point(px(x), px(y)) });
        self.cx.update_window(self.window.into(), |_, window, cx| window.dispatch_event(last, cx)).unwrap();
        self.cx.run_until_parked();
    }

    /// They are above this place and not let go yet.
    pub fn hovers(&mut self, files: &[&Path], (x, y): (f32, f32)) {
        let (position, paths) =
            (point(px(x), px(y)), ExternalPaths(files.iter().map(|file| file.to_path_buf()).collect()));
        let steps = [FileDropEvent::Entered { position, paths }, FileDropEvent::Pending { position }];
        for step in steps {
            let step = PlatformInput::FileDrop(step);
            self.cx.update_window(self.window.into(), |_, window, cx| window.dispatch_event(step, cx)).unwrap();
            self.cx.run_until_parked();
        }
    }

    /// The projects of each group, as the sidebar shows them.
    pub fn shelves(&self) -> Vec<(String, Vec<String>)> {
        self.store.read_with(&self.cx, |store, _| {
            let shelves = store.shelves().into_iter();
            let names = |projects: Vec<&Project>| projects.into_iter().map(|p| p.name.clone()).collect();
            shelves.map(|shelf| (shelf.name.unwrap_or_default().to_owned(), names(shelf.projects))).collect()
        })
    }

    /// The tabs of each part of the window.
    pub fn parts(&self) -> Vec<Vec<String>> {
        let name = |tab: &Tab| match &tab.content {
            Content::Terminal(session) => session.to_string(),
            _ => "other".to_owned(),
        };
        self.store.read_with(&self.cx, |store, _| {
            store.layout().unwrap().groups().iter().map(|group| group.tabs.iter().map(name).collect()).collect()
        })
    }

    /// Chooses the nth entry of the menu that a right click opens.
    pub fn choose(&mut self, x: f32, y: f32, nth: usize) {
        self.click(MouseButton::Right, x, y);
        for _ in 0..nth {
            self.press("down", "down");
        }
        self.press("enter", "enter");
    }

    /// The window has heard that the program of a terminal is over.
    pub fn ends(&mut self, session: &str) {
        let (shell, session) = (self.shell(), SessionId::new(session));
        wait_for(&mut self.cx, "the end", |cx| {
            shell.read_with(cx, |shell, cx| matches!(shell.link_of(&session, cx), Some(Link::Ended(_))))
        });
    }

    /// The folder that somebody has chosen in the dialog of the system.
    pub fn adds_first(&mut self, path: &str) {
        let (shell, path) = (self.shell(), path.into());
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                shell.update(cx, |shell, cx| shell.add_first(path, false, window, cx));
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// A dialog has everything it shows.
    pub fn scroll(&mut self, x: f32, y: f32, down: f32) {
        self.scroll_by(x, y, (0.0, down));
    }

    /// To the right and down, as far as the content goes along.
    pub fn scroll_by(&mut self, x: f32, y: f32, way: (f32, f32)) {
        let delta = ScrollDelta::Pixels(point(px(way.0), px(way.1)));
        let event = ScrollEvent { position: point(px(x), px(y)), delta, ..ScrollEvent::default() };
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                window.dispatch_event(PlatformInput::Scroll(event), cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    pub fn is_asked(&mut self) {
        let shell = self.shell();
        wait_for(&mut self.cx, "a dialog", |cx| shell.read_with(cx, |shell, _| shell.is_asking()));
    }

    /// Everything the window has asked for until now has arrived at the daemon, to see that something was not asked for.
    pub fn settle(&mut self) {
        let marks = |daemon: &FakeDaemon| {
            let requests = daemon.requests.lock().unwrap();
            requests.iter().filter(|request| matches!(request, Request::State)).count()
        };
        let before = marks(&self.daemon);
        self.store.update(&mut self.cx, |store, cx| store.ask(Request::State, cx));
        let daemon = self.daemon.clone();
        wait_for(&mut self.cx, "the mark", |_| marks(&daemon) > before);
        // Some tests hold an answer back on purpose.
        let start = std::time::Instant::now();
        let latest = start + std::time::Duration::from_secs(2);
        let is_answered = |daemon: &FakeDaemon| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0;
        let until = start + std::time::Duration::from_millis(200);
        wait_for(&mut self.cx, "the answers", |_| {
            let now = std::time::Instant::now();
            now > latest || (now >= until && is_answered(&daemon))
        });
        self.cx.run_until_parked();
    }

    /// Advances the fake clock in small steps until the condition holds, without reaching the polling pause.
    pub fn pass_until(&mut self, what: &str, is_there: impl Fn(&Self) -> bool) {
        self.pass_until_up_to(what, 1_900, is_there);
    }

    /// Advances the fake clock in small steps until the condition holds, up to this many milliseconds.
    pub fn pass_until_up_to(&mut self, what: &str, most: u64, is_there: impl Fn(&Self) -> bool) {
        let mut passed = 0;
        while passed < most {
            if is_there(self) {
                return;
            }
            self.pass(100);
            passed += 100;
        }
        assert!(is_there(self), "waited in vain: {what}");
    }

    /// The clock of the window only moves here. Whatever waits for it goes on.
    pub fn pass(&mut self, milliseconds: u64) {
        self.cx.run_until_parked();
        self.cx.advance_clock(std::time::Duration::from_millis(milliseconds));
        self.settle();
    }

    pub fn selected(&self) -> String {
        self.store.read_with(&self.cx, |store, _| store.selected().unwrap().id.to_string())
    }

    pub fn tabs(&self) -> Vec<String> {
        let name = |tab: &Tab| match &tab.content {
            Content::Terminal(session) => session.to_string(),
            Content::Agents => "agents".to_owned(),
            Content::Merges => "merges".to_owned(),
            Content::Overlay => "all worktrees".to_owned(),
            Content::Review(_) => "review".to_owned(),
            Content::File(file) => format!("file {}", file.0.display()),
            Content::Subagent(member) => format!("subagent {}", member.id),
        };
        let mut tabs: Vec<_> =
            self.store.read_with(&self.cx, |store, _| store.layout().unwrap().tabs().map(name).collect());
        tabs.sort();
        tabs
    }

    pub fn asked(&mut self, what: &str, wanted: impl Fn(&Request) -> bool) {
        let daemon = self.daemon.clone();
        wait_for(&mut self.cx, what, |_| daemon.asked(&wanted));
    }
}

pub fn selected(id: &str) -> Ui {
    Ui { selected: Some(kw_core::id::WorkspaceId::new(id)), ..Ui::default() }
}

/// Of a worktree with a terminal and changes.
pub fn facts() -> RemovalFacts {
    let (none, no) = (Known::Yes(0), Known::Yes(false));
    RemovalFacts {
        is_main: false,
        is_folder_project: false,
        locked: false,
        missing: false,
        contains_other_worktree: false,
        live_sessions: Known::Yes(1),
        outside_programs: none,
        uncommitted: Known::Yes(4),
        orphan_commits: none,
        unpushed_commits: none,
        ignored_files: none,
        operation_in_progress: no,
        submodules: no,
        hidden_changes: no,
        unsaved_files: 0,
    }
}
