//! The main window with a daemon that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use gpui::{
    Action, AppContext, Entity, HeadlessAppContext, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, WindowHandle, point, px, size,
};
use gpui_component::Root;
use kw_app::api::{Failure, FailureKind, Reply, Request, State, StreamEvent};
use kw_core::agent::AgentKind;
use kw_core::awake::AwakeMode;
use kw_core::id::SessionId;
use kw_core::layout::{Content, Tab};
use kw_core::project::{Project, Workspace};
use kw_core::removal::{Blocker, Known, RemovalFacts, RemovalMode};
use kw_core::session::Session;
use kw_core::ui::Ui;
use kw_gui::faces::Faces;
use kw_gui::ghostty::{Color, Settings};
use kw_gui::link::Output;
use kw_gui::news::{Herald, Notice};
use kw_gui::pane::Link;
use kw_gui::shell::{NextDecision, Shell, bindings};
use kw_gui::store::{Connection, Store, now};
use rstest::rstest;
use serde_json::{Value, json};
use support::{FakeDaemon, application, shot, wait_for};

struct Desk {
    cx: HeadlessAppContext,
    window: WindowHandle<Root>,
    store: Entity<Store>,
    shell: Entity<Shell>,
    daemon: Arc<FakeDaemon>,
    states: mpsc::Sender<State>,
}

fn session(id: &str, workspace: &str, dir: &str, title: &str) -> Value {
    json!({
        "id": id, "workspace": workspace, "start_dir": dir, "cwd": dir, "command": [], "name": null, "title": title,
        "size": {"cols": 60, "rows": 12}, "started_at": now(), "state": "running",
    })
}

fn state(value: Value) -> State {
    serde_json::from_value(value).unwrap()
}

/// Two projects with worktrees, agents in several states, and an agent with subagents.
fn busy() -> Value {
    let agent = |id: &str, kind: &str, session: &str, workspace: &str, task: &str, activity: Value, crew: Value| {
        json!({
            "id": id, "kind": kind, "session": session, "workspace": workspace, "cwd": "/code/shop/packages/web",
            "conversation": null, "pid": 1, "task": task, "started_at": now() - 600_000, "ended_at": null, "crew": crew,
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

fn desk(ui: Ui, value: Value) -> Desk {
    let reply = move |request: &Request| matches!(request, Request::Ui).then(|| Ok(Reply::Ui(Box::new(ui.clone()))));
    let mut desk = opening(reply, value, |_| {});
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the first state", |cx| store.read_with(cx, |store, _| store.is_ready()));
    desk
}

/// A window that may not know yet how it looked.
fn opening(
    answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
    value: Value,
    before: impl FnOnce(&FakeDaemon),
) -> Desk {
    let (daemon, states) = FakeDaemon::new();
    *daemon.answer.lock().unwrap() = Some(Box::new(answer));
    before(&daemon);
    let screen =
        "~/shop-fix-login/packages/web \x1b[32mfix-login\x1b[0m\r\n$ claude\r\n\r\nI will look at the redirect first.";
    daemon.screens.lock().unwrap().insert(SessionId::new("se_1"), screen.to_owned());
    let mut cx = application();
    let backend = daemon.clone();
    let (mut store, mut own_shell) = (None, None);
    let settings = Settings { background: Some(Color(23, 22, 20)), ..Settings::default() };
    let window = cx.open_window(size(px(1180.0), px(720.0)), |window, cx| {
        gpui_component::init(cx);
        cx.bind_keys(bindings());
        let own = cx.new(|cx| Store::new(backend, cx));
        store = Some(own.clone());
        let shell = cx.new(|cx| Shell::new(own, settings, window, cx));
        own_shell = Some(shell.clone());
        cx.new(|cx| Root::new(shell, window, cx))
    });
    let (window, store, shell) = (window.unwrap(), store.unwrap(), own_shell.unwrap());
    states.send(state(value)).unwrap();
    Desk { cx, window, store, shell, daemon, states }
}

impl Desk {
    /// The keys differ between macOS and the others.
    fn press(&mut self, mac: &'static str, other: &'static str) {
        let keystroke = Keystroke::parse(if cfg!(target_os = "macos") { mac } else { other }).unwrap();
        self.cx.update_window(self.window.into(), |_, window, cx| window.dispatch_keystroke(keystroke, cx)).unwrap();
        self.cx.run_until_parked();
    }

    fn does(&mut self, action: impl Action) {
        self.cx
            .update_window(self.window.into(), |_, window, cx| window.dispatch_action(Box::new(action), cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    /// The clock of a window without a screen stands still.
    fn pass(&mut self, milliseconds: u64) {
        self.cx.advance_clock(std::time::Duration::from_millis(milliseconds));
        self.cx.run_until_parked();
    }

    /// From the top left corner of the window.
    fn click(&mut self, button: MouseButton, x: f32, y: f32) {
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                let (position, modifiers) = (point(px(x), px(y)), Modifiers::default());
                let down = MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
                let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
                window.dispatch_event(PlatformInput::MouseDown(down), cx);
                window.dispatch_event(PlatformInput::MouseUp(up), cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Carries what is at one place to another one.
    fn drag(&mut self, from: (f32, f32), to: (f32, f32), name: &str) {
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

    /// The projects of each group, as the sidebar shows them.
    fn shelves(&self) -> Vec<(String, Vec<String>)> {
        self.store.read_with(&self.cx, |store, _| {
            let shelves = store.shelves().into_iter();
            let names = |projects: Vec<&Project>| projects.into_iter().map(|p| p.name.clone()).collect();
            shelves.map(|shelf| (shelf.name.unwrap_or_default().to_owned(), names(shelf.projects))).collect()
        })
    }

    /// The tabs of each part of the window.
    fn parts(&self) -> Vec<Vec<String>> {
        let name = |tab: &Tab| match &tab.content {
            Content::Terminal(session) => session.to_string(),
            Content::Agents => "agents".to_owned(),
        };
        self.store.read_with(&self.cx, |store, _| {
            store.layout().unwrap().groups().iter().map(|group| group.tabs.iter().map(name).collect()).collect()
        })
    }

    /// Chooses the nth entry of the menu that a right click opens.
    fn choose(&mut self, x: f32, y: f32, nth: usize) {
        self.click(MouseButton::Right, x, y);
        for _ in 0..nth {
            self.press("down", "down");
        }
        self.press("enter", "enter");
    }

    fn write(&mut self, text: &str) {
        for letter in text.chars() {
            let text = letter.to_string();
            let keystroke = Keystroke { key: text.clone(), key_char: Some(text), ..Keystroke::default() };
            self.cx
                .update_window(self.window.into(), |_, window, cx| window.dispatch_keystroke(keystroke, cx))
                .unwrap();
        }
        self.cx.run_until_parked();
    }

    fn opened(&mut self, session: &str) {
        let daemon = self.daemon.clone();
        wait_for(&mut self.cx, session, |_| daemon.times_opened(session) > 0);
        self.cx.run_until_parked();
    }

    /// The daemon answers this way. What it does not say is done without an answer.
    fn answers(&self, answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static) {
        *self.daemon.answer.lock().unwrap() = Some(Box::new(answer));
    }

    /// The next terminal gets this id.
    fn starts(&self, id: &'static str) {
        let new: Session = serde_json::from_value(session(id, "ws_2", "/code/shop", id)).unwrap();
        self.answers(move |request| {
            matches!(request, Request::CreateSession(_)).then(|| Ok(Reply::Session(new.clone())))
        });
    }

    /// The daemon tells its new state, and the window has it.
    fn learns(&mut self, value: Value) {
        let new = state(value);
        self.states.send(new.clone()).unwrap();
        let store = self.store.clone();
        wait_for(&mut self.cx, "the new state", |cx| store.read_with(cx, |store, _| store.state == new));
        self.cx.run_until_parked();
    }

    /// The window has heard that the program of a terminal is over.
    fn ends(&mut self, session: &str) {
        let (shell, session) = (self.shell.clone(), SessionId::new(session));
        wait_for(&mut self.cx, "the end", |cx| {
            shell.read_with(cx, |shell, cx| matches!(shell.link_of(&session, cx), Some(Link::Ended(_))))
        });
    }

    /// A dialog has everything it shows.
    fn is_asked(&mut self) {
        let shell = self.shell.clone();
        wait_for(&mut self.cx, "a dialog", |cx| shell.read_with(cx, |shell, _| shell.is_asking()));
    }

    /// Everything the window has asked for until now has arrived at the daemon, to see that something was not asked for.
    fn settle(&mut self) {
        let marks = |daemon: &FakeDaemon| {
            let requests = daemon.requests.lock().unwrap();
            requests.iter().filter(|request| matches!(request, Request::State)).count()
        };
        let before = marks(&self.daemon);
        self.store.update(&mut self.cx, |store, cx| store.ask(Request::State, cx));
        let daemon = self.daemon.clone();
        wait_for(&mut self.cx, "the mark", |_| marks(&daemon) > before);
        let until = std::time::Instant::now() + std::time::Duration::from_millis(200);
        wait_for(&mut self.cx, "a moment", |_| std::time::Instant::now() > until);
    }

    fn selected(&self) -> String {
        self.store.read_with(&self.cx, |store, _| store.selected().unwrap().id.to_string())
    }

    fn tabs(&self) -> Vec<String> {
        let name = |tab: &Tab| match &tab.content {
            Content::Terminal(session) => session.to_string(),
            Content::Agents => "agents".to_owned(),
        };
        let mut tabs: Vec<_> =
            self.store.read_with(&self.cx, |store, _| store.layout().unwrap().tabs().map(name).collect());
        tabs.sort();
        tabs
    }

    fn asked(&mut self, what: &str, wanted: impl Fn(&Request) -> bool) {
        let daemon = self.daemon.clone();
        wait_for(&mut self.cx, what, |_| daemon.asked(&wanted));
    }
}

fn facts() -> RemovalFacts {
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
    }
}

fn creates(request: &Request, wanted: &str, called: &str) -> bool {
    matches!(request, Request::CreateWorktree { name, project, base: None, .. }
        if name == called && project.as_str() == wanted)
}

fn sees(request: &Request, wanted: &str) -> bool {
    matches!(request, Request::SeeAgent { agent } if agent.as_str() == wanted)
}

fn forgets(request: &Request, wanted: &str) -> bool {
    matches!(request, Request::ForgetSession { session } if session.as_str() == wanted)
}

fn closes(request: &Request, wanted: &str, by_force: bool) -> bool {
    matches!(request, Request::CloseSession { session, force } if session.as_str() == wanted && *force == by_force)
}

fn restarts(request: &Request, wanted: &str) -> bool {
    matches!(request, Request::RestartSession { session, .. } if session.as_str() == wanted)
}

fn tells_the_look_when_asked_again() -> impl Fn(&Request) -> Option<Result<Reply, Failure>> {
    let is_first = AtomicBool::new(true);
    move |request| match request {
        Request::Ui if is_first.swap(false, Ordering::SeqCst) => {
            Some(Err(Failure::new(FailureKind::Unavailable, "too busy")))
        }
        Request::Ui => Some(Ok(Reply::Ui(Box::new(selected("ws_3"))))),
        _ => None,
    }
}

/// Something runs in every terminal.
fn is_busy(request: &Request) -> Option<Result<Reply, Failure>> {
    let is_careful = matches!(request, Request::CloseSession { force: false, .. });
    is_careful.then(|| Err(Failure::new(FailureKind::Conflict, "something runs in terminal")))
}

/// The daemon went away while this terminal ran `command`, with an agent in it that had this conversation.
fn cut_off(command: Value, conversation: Value) -> Value {
    let mut value = busy();
    value["sessions"][0]["state"] = "interrupted".into();
    value["sessions"][0]["command"] = command;
    value["agents"][0]["ended_at"] = now().into();
    value["agents"][0]["cut_off"] = true.into();
    value["agents"][0]["conversation"] = conversation;
    value
}

fn without_agents(mut value: Value) -> Value {
    value["agents"] = json!([]);
    value
}

fn decides(request: &Request, wanted: &str) -> bool {
    matches!(request, Request::Decide { decision, answer } if decision.as_str() == "dec_1" && answer == wanted)
}

/// Agents of a run want to know something from the user.
fn asking(mut value: Value) -> Value {
    let decision = json!({
        "id": "dec_1", "run": "run_1", "task": "task_1", "question": "Which database should the tests use\u{2026}",
        "options": ["SQLite in a temporary folder", "The Postgres of the compose file"], "answer": null,
        "asked_at": now(), "answered_at": null,
    });
    value["teams"] = json!({"runs": [], "tasks": [], "workers": [], "decisions": [decision], "unread": []});
    value
}

/// The state has only the beginning of a long question.
fn whole_question(request: &Request) -> Option<Result<Reply, Failure>> {
    let Request::ShowRun { .. } = request else { return None };
    let mut decision = asking(busy())["teams"]["decisions"][0].clone();
    decision["question"] = "Which database should the tests use? The temporary one is faster.".into();
    let run = json!({
        "id": "run_1", "objective": "Tests", "coordinator": null, "workspace": null, "created_at": now(),
        "closed_at": null,
    });
    let details = json!({"run": run, "tasks": [], "workers": [], "decisions": [decision], "mail": []});
    Some(Ok(Reply::RunDetails(serde_json::from_value(details).unwrap())))
}

/// What the system was told, instead of the real one.
fn listen(desk: &mut Desk) -> Rc<RefCell<Vec<Notice>>> {
    let heard = Rc::new(RefCell::new(Vec::new()));
    let ear = heard.clone();
    desk.cx.update(|cx| cx.set_global(Herald(Rc::new(move |notice, _| ear.borrow_mut().push(notice)))));
    heard
}

fn shown(notice: &Notice) -> Option<[String; 3]> {
    match notice {
        Notice::Show(n) => Some([&n.tag, &n.title, &n.body].map(ToString::to_string)),
        Notice::TakeBack(_) => None,
    }
}

fn worker(session: &str) -> Value {
    json!({
        "id": "wrk_1", "run": "run_1", "task": "task_1", "kind": "codex", "session": session, "workspace": "ws_3",
        "own_terminal": true, "depth": 1, "state": "succeeded", "note": null, "outcome": null, "started_at": now(),
        "ended_at": null,
    })
}

/// Is something orange in the status bar, left of what the agents do?
fn warns(picture: &image::RgbaImage) -> bool {
    let (width, height) = picture.dimensions();
    picture
        .enumerate_pixels()
        .any(|(x, y, color)| x < width / 5 && y > height - 46 && color[0] > 180 && color[1] < 130 && color[2] < 60)
}

fn made_with(request: &Request, made: &Workspace, new: &Session) -> Option<Result<Reply, Failure>> {
    match request {
        Request::CreateWorktree { .. } => Some(Ok(Reply::Workspace(made.clone()))),
        Request::CreateSession(_) => Some(Ok(Reply::Session(new.clone()))),
        _ => None,
    }
}

/// Deleting would lose more than archiving.
fn plan(request: &Request) -> Option<Result<Reply, Failure>> {
    let Request::PlanRemoval { mode, .. } = request else { return None };
    let mut blockers = vec![Blocker::LiveSessions];
    blockers.extend((*mode == RemovalMode::Delete).then_some(Blocker::Uncommitted));
    Some(Ok(Reply::Plan { facts: Box::new(facts()), blockers }))
}

fn removes(request: &Request, place: &str) -> bool {
    matches!(request, Request::RemoveWorktree { path, .. } if path == Path::new(place))
}

fn selected(id: &str) -> Ui {
    Ui { selected: Some(kw_core::id::WorkspaceId::new(id)), ..Ui::default() }
}

#[test]
fn given_busy_projects_when_the_window_opens_then_it_shows_the_place_that_was_open_last() {
    // Given
    let ui = selected("ws_2");

    // When
    let mut desk = desk(ui, busy());
    desk.opened("se_1");
    shot(&mut desk.cx, desk.window.into(), "shell");

    // Then
    let path = desk.store.read_with(&desk.cx, |store, _| store.selected().unwrap().path.clone());
    assert_eq!(path.as_path(), Path::new("/code/shop-fix-login"));
    assert_eq!(desk.daemon.times_opened("se_3"), 0);
}

#[test]
fn given_agent_with_subagents_when_showing_agents_then_they_are_drawn_below_who_started_them() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("cmd-shift-a", "ctrl-alt-a");
    shot(&mut desk.cx, desk.window.into(), "graph");

    // Then
    let tabs = desk.tabs();
    assert_eq!(tabs, ["agents", "se_1", "se_2"].map(str::to_owned));
}

#[test]
fn given_window_when_splitting_twice_then_each_new_terminal_gets_a_part_of_it() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.starts("se_5");
    desk.press("cmd-d", "ctrl-shift-d");
    desk.opened("se_5");
    desk.starts("se_6");
    desk.press("cmd-shift-d", "ctrl-alt-d");
    desk.opened("se_6");
    desk.write("ls");
    shot(&mut desk.cx, desk.window.into(), "splits");

    // Then
    let groups = desk.store.read_with(&desk.cx, |store, _| store.layout().unwrap().groups().len());
    assert_eq!((groups, desk.daemon.typed("se_6").as_str(), desk.daemon.typed("se_5").as_str()), (3, "ls", ""));
}

#[test]
fn given_name_when_creating_a_worktree_then_it_is_shown_with_a_terminal() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let mut made = busy()["workspaces"][2].clone();
    made["id"] = "ws_9".into();
    let made: Workspace = serde_json::from_value(made).unwrap();
    let new: Session = serde_json::from_value(session("se_9", "ws_9", "/code/new", "zsh")).unwrap();
    desk.answers(move |request| made_with(request, &made, &new));

    // When
    desk.press("cmd-n", "ctrl-shift-n");
    desk.write("tidy up");
    shot(&mut desk.cx, desk.window.into(), "new-worktree");
    desk.press("enter", "enter");
    desk.opened("se_9");

    // Then
    assert!(desk.daemon.asked(|request| creates(request, "pr_1", "tidy up")));
    assert_eq!(desk.selected(), "ws_9");
}

#[test]
fn given_changes_that_would_be_lost_when_removing_then_nothing_happens_before_each_is_confirmed() {
    // Given
    let mut desk = desk(selected("ws_3"), busy());
    desk.opened("se_3");
    desk.answers(plan);

    // When
    desk.press("cmd-shift-backspace", "ctrl-shift-backspace");
    desk.asked("the plan for deleting", |request| {
        matches!(request, Request::PlanRemoval { mode: RemovalMode::Delete, .. })
    });
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "removal");
    desk.press("enter", "enter");

    // Then
    assert!(!desk.daemon.asked(|request| matches!(request, Request::RemoveWorktree { .. })));
}

/// The daemon refuses when the worktree is not where the user has seen it, so it has to be told that place.
#[test]
fn given_worktree_that_moves_after_the_question_when_removing_then_the_place_the_user_saw_is_sent() {
    // Given
    let mut desk = desk(selected("ws_3"), busy());
    desk.opened("se_3");
    let nothing_lost = |request: &Request| {
        let is_plan = matches!(request, Request::PlanRemoval { .. });
        is_plan.then(|| Ok(Reply::Plan { facts: Box::new(facts()), blockers: Vec::new() }))
    };
    desk.answers(nothing_lost);
    desk.press("cmd-shift-backspace", "ctrl-shift-backspace");
    desk.is_asked();
    let mut moved = busy();
    moved["workspaces"][2]["path"] = "/code/moved".into();
    desk.learns(moved);

    // When
    desk.press("enter", "enter");

    // Then
    desk.asked("the removal", |request| removes(request, "/code/shop-checkout"));
}

#[test]
fn given_letters_when_searching_then_enter_goes_to_what_was_found() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("cmd-k", "ctrl-shift-k");
    desk.write("notes");
    shot(&mut desk.cx, desk.window.into(), "palette");
    desk.press("enter", "enter");
    desk.opened("se_4");

    // Then
    assert_eq!(desk.selected(), "ws_4");
}

#[test]
fn given_agents_that_wait_when_pressing_the_key_for_the_next_then_the_question_comes_first() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("cmd-shift-u", "ctrl-shift-u");
    let first = desk.selected();
    desk.press("cmd-shift-u", "ctrl-shift-u");
    let second = desk.selected();
    desk.press("cmd-alt-u", "ctrl-alt-u");

    // Then
    assert_eq!([first, second, desk.selected()], ["ws_3", "ws_4", "ws_2"].map(str::to_owned));
    assert!(desk.daemon.asked(|request| sees(request, "ag_3")));
}

#[test]
fn given_shell_that_the_user_leaves_when_it_ends_then_its_terminal_is_forgotten() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.write("exit");
    desk.daemon.print("se_1", Output::Bytes(b"exit\r\n".to_vec()));
    desk.settle();
    desk.daemon.print("se_1", Output::Event(StreamEvent::Exited { code: Some(0) }));

    // Then
    desk.asked("forgets the terminal", |request| forgets(request, "se_1"));
}

/// `kw terminal send` and `kw terminal text` work with terminals nobody has typed into.
#[test]
fn given_shell_that_only_a_program_has_used_when_it_ends_then_its_last_screen_stays() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.daemon.print("se_1", Output::Bytes(b"make test; exit\r\n".to_vec()));
    desk.settle();
    desk.daemon.print("se_1", Output::Event(StreamEvent::Exited { code: Some(0) }));
    desk.ends("se_1");
    desk.settle();

    // Then
    assert!(!desk.daemon.asked(|request| forgets(request, "se_1")));
}

#[test]
fn given_tab_in_front_when_it_goes_away_then_the_next_one_has_the_keyboard() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let mut without = busy();
    without["sessions"].as_array_mut().unwrap().remove(0);

    // When
    desk.learns(without);
    desk.opened("se_2");
    desk.write("ls");

    // Then
    assert_eq!(desk.daemon.typed("se_2"), "ls");
}

#[test]
fn given_terminal_that_cannot_be_shown_when_pressing_a_shortcut_then_the_window_hears_it() {
    // Given
    let reply = |request: &Request| matches!(request, Request::Ui).then(|| Ok(Reply::Ui(Box::new(selected("ws_4")))));
    let mut desk = opening(reply, busy(), |daemon| daemon.broken.lock().unwrap().push(SessionId::new("se_4")));
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the first state", |cx| store.read_with(cx, |store, _| store.is_ready()));
    desk.settle();

    // When
    desk.press("cmd-shift-a", "ctrl-alt-a");

    // Then
    assert_eq!(desk.tabs(), ["agents", "se_4"]);
}

#[test]
fn given_daemon_that_does_not_tell_how_the_window_looked_when_it_tells_later_then_nothing_was_replaced() {
    // Given
    let mut desk = opening(tells_the_look_when_asked_again(), busy(), |_| {});

    // When
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the look", |cx| {
        cx.advance_clock(std::time::Duration::from_millis(100));
        store.read_with(cx, |store, _| store.is_ready())
    });

    // Then
    assert_eq!(desk.selected(), "ws_3");
    assert!(!desk.daemon.asked(|request| matches!(request, Request::SaveUi { .. })));
}

#[test]
fn given_program_that_failed_when_it_is_restarted_then_the_new_run_is_shown() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.daemon.print("se_1", Output::Event(StreamEvent::Exited { code: Some(3) }));
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "ended");
    let mut again = busy();
    again["sessions"][0]["started_at"] = (now() + 1000).into();

    // When
    desk.states.send(state(again)).unwrap();

    // Then
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "opens it again", |_| daemon.times_opened("se_1") == 2);
}

#[test]
fn given_idle_shell_when_closing_its_tab_then_nobody_is_asked() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    desk.asked("closes the terminal", |request| closes(request, "se_1", false));
    desk.settle();
    desk.press("enter", "enter");

    // Then
    assert!(!desk.daemon.asked(|request| closes(request, "se_1", true)));
    assert_eq!(desk.daemon.typed("se_1"), "\r");
}

#[test]
fn given_program_in_a_terminal_when_closing_its_tab_then_it_ends_only_after_the_question() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.answers(is_busy);

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    desk.asked("tries to close", |request| closes(request, "se_1", false));
    desk.is_asked();
    shot(&mut desk.cx, desk.window.into(), "close-terminal");
    // Meant for the terminal, by somebody who has not seen the question.
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.pass(500);
    desk.press("up", "up");
    desk.write("ls");
    desk.press("enter", "enter");
    desk.settle();
    let ended_early = desk.daemon.asked(|request| closes(request, "se_1", true));
    desk.press("tab", "tab");
    desk.press("enter", "enter");

    // Then
    desk.asked("ends it", |request| closes(request, "se_1", true));
    assert!(!ended_early);
}

#[rstest]
#[case::shell(without_agents(cut_off(json!([]), json!(null))))]
#[case::agent_with_a_conversation(cut_off(json!([]), json!("c-1")))]
#[case::agent_the_user_has_named(cut_off(json!(["claude"]), json!("c-1")))]
fn given_terminal_that_was_cut_off_when_it_is_shown_then_it_goes_on_by_itself_but_tries_only_once(
    #[case] value: Value,
) {
    // Given

    // When
    let mut desk = desk(selected("ws_2"), value.clone());
    desk.asked("starts it again", |request| restarts(request, "se_1"));
    desk.learns(value);

    // Then
    let times = desk.daemon.requests.lock().unwrap().iter().filter(|request| restarts(request, "se_1")).count();
    assert_eq!(times, 1);
}

/// Running a command twice may do harm.
#[rstest]
#[case::command_of_the_user("ws_2", json!(["make", "deploy"]), json!(null))]
#[case::nobody_sees_it("ws_4", json!([]), json!("c-1"))]
#[case::agent_that_would_start_anew("ws_2", json!([]), json!(null))]
fn given_terminal_that_was_cut_off_when_it_should_not_go_on_by_itself_then_it_waits(
    #[case] shown: &str,
    #[case] command: Value,
    #[case] conversation: Value,
) {
    // Given
    let value = cut_off(command, conversation);

    // When
    let mut desk = desk(selected(shown), value);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), &format!("cut-off-{shown}"));

    // Then
    assert!(!desk.daemon.asked(|request| restarts(request, "se_1")));
}

#[rstest]
#[case::second_option(&["down", "down"], "", "The Postgres of the compose file")]
#[case::with_tab(&["tab"], "", "SQLite in a temporary folder")]
#[case::own_words(&["down"], "none", "none")]
fn given_question_of_a_run_when_the_user_answers_then_the_run_gets_what_they_said(
    #[case] keys: &[&'static str],
    #[case] own: &str,
    #[case] expected: &str,
) {
    // Given
    let mut desk = desk(selected("ws_1"), asking(busy()));
    desk.answers(whole_question);
    desk.does(NextDecision);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    let too_early = desk.daemon.asked(|request| matches!(request, Request::Decide { .. }));
    keys.iter().for_each(|key| desk.press(key, key));
    desk.write(own);
    shot(&mut desk.cx, desk.window.into(), "decision");
    desk.press("enter", "enter");

    // Then
    desk.asked("the answer", |request| decides(request, expected));
    assert!(!too_early);
}

#[test]
fn given_question_answered_elsewhere_when_the_user_is_typing_then_nothing_goes_to_the_terminal_behind() {
    // Given
    let before = busy();
    let mut desk = desk(selected("ws_2"), asking(before.clone()));
    desk.opened("se_1");
    desk.answers(whole_question);
    desk.does(NextDecision);
    desk.is_asked();

    // When
    desk.learns(before);
    desk.write("yes");
    shot(&mut desk.cx, desk.window.into(), "decision-over");
    desk.press("enter", "enter");
    let behind = desk.daemon.typed("se_1");
    desk.press("escape", "escape");
    desk.write("ls");

    // Then
    assert_eq!((behind.as_str(), desk.daemon.typed("se_1").as_str()), ("", "ls"));
    assert!(!desk.daemon.asked(|request| matches!(request, Request::Decide { .. })));
}

#[rstest]
#[case::other_workspace("cmd-3", "ctrl-3")]
#[case::other_tab("ctrl-tab", "ctrl-tab")]
#[case::close_the_tab("cmd-w", "ctrl-shift-w")]
#[case::agents("cmd-shift-a", "ctrl-alt-a")]
fn given_open_question_when_pressing_a_shortcut_of_the_window_then_the_answer_still_gets_the_keys(
    #[case] mac: &'static str,
    #[case] other: &'static str,
) {
    // Given
    let mut desk = desk(selected("ws_2"), asking(busy()));
    desk.opened("se_1");
    desk.answers(whole_question);
    desk.does(NextDecision);
    desk.is_asked();
    let before = desk.tabs();

    // When
    desk.press(mac, other);
    desk.write("yes");
    desk.press("enter", "enter");

    // Then
    desk.asked("the answer", |request| decides(request, "yes"));
    assert_eq!((desk.selected().as_str(), desk.tabs()), ("ws_2", before));
    assert!(!desk.daemon.asked(|request| closes(request, "se_1", false)));
}

#[test]
fn given_window_in_the_background_when_something_new_waits_then_the_system_tells_without_the_task() {
    // Given
    let mut before = busy();
    before["agents"][1]["status"]["activity"] = json!("working");
    let mut later = asking(before.clone());
    later["agents"][1]["status"]["activity"] = json!({"needs_you": "permission"});
    later["agents"][1]["status"]["since"] = now().into();
    let mut desk = desk(selected("ws_2"), before);
    desk.opened("se_1");
    let heard = listen(&mut desk);

    // When
    desk.learns(later);
    let at_once = heard.borrow().len();
    desk.pass(2_000);

    // Then
    let mut told: Vec<_> = heard.borrow().iter().filter_map(shown).collect();
    told.sort();
    let expected =
        [["ag_2", "Codex asks for permission", "shop / checkout"], ["dec_1", "Your agents need a decision", ""]];
    assert_eq!((at_once, told), (0, expected.map(|news| news.map(str::to_owned)).to_vec()));
}

#[test]
fn given_question_that_was_told_when_it_is_answered_then_the_notification_goes_away() {
    // Given
    let before = busy();
    let mut desk = desk(selected("ws_2"), before.clone());
    let heard = listen(&mut desk);
    desk.learns(asking(before.clone()));
    desk.pass(2_000);

    // When
    desk.learns(before);

    // Then
    assert_eq!(heard.borrow().last(), Some(&Notice::TakeBack("dec_1".into())));
}

#[rstest]
#[case::goes_on_by_itself(json!("working"), json!([]))]
#[case::worker_reports_to_its_coordinator(json!({"done": "completed"}), json!([worker("se_3")]))]
fn given_window_in_the_background_when_nobody_needs_the_user_then_the_system_is_not_told(
    #[case] after: Value,
    #[case] workers: Value,
) {
    // Given
    let mut before = busy();
    before["agents"][1]["status"]["activity"] = json!("working");
    let mut later = before.clone();
    later["agents"][1]["status"]["activity"] = json!({"needs_you": "permission"});
    let mut last = before.clone();
    let mut desk = desk(selected("ws_2"), before);
    let heard = listen(&mut desk);
    last["agents"][1]["status"]["activity"] = after;
    last["teams"] = json!({"runs": [], "tasks": [], "workers": workers, "decisions": [], "unread": []});

    // When
    desk.learns(later);
    desk.learns(last);
    desk.pass(2_000);

    // Then
    assert_eq!(heard.borrow().as_slice(), []);
}

#[test]
fn given_notification_when_clicking_on_it_then_its_agent_is_shown() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let shell = desk.shell.clone();

    // When
    desk.cx
        .update_window(desk.window.into(), |_, window, cx| {
            shell.update(cx, |shell, cx| shell.answer_news("ag_3", window, cx));
        })
        .unwrap();

    // Then
    desk.opened("se_4");
    assert_eq!(desk.selected(), "ws_4");
}

#[test]
fn given_plan_limits_and_working_agents_when_looking_then_both_are_in_the_status_bar() {
    // Given
    let mut value = busy();
    let window = |minutes: u32, used: u8| json!({"minutes": minutes, "used_percent": used, "resets_at": now()});
    value["limits"] = json!([
        {"kind": "claude", "windows": [window(300, 34), window(10_080, 92)], "plan": null, "updated": now()},
        {"kind": "codex", "windows": [window(300, 0)], "plan": "pro", "updated": now()},
    ]);
    // Nobody waits for the user, which has the same color.
    value["agents"][1]["status"]["activity"] = json!("working");

    // When
    let mut desk = desk(selected("ws_2"), value.clone());
    desk.opened("se_1");
    let with = shot(&mut desk.cx, desk.window.into(), "limits");
    value["limits"] = json!([]);
    desk.learns(value);
    let without = shot(&mut desk.cx, desk.window.into(), "no-limits");

    // Then
    assert_eq!((warns(&with), warns(&without)), (true, false));
}

#[test]
fn given_tabs_when_pressing_the_keys_for_them_then_only_what_was_shown_is_opened() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("ctrl-2", "alt-2");
    desk.opened("se_2");
    desk.press("cmd-shift-down", "ctrl-shift-down");
    desk.opened("se_3");

    // Then
    let opened = ["se_1", "se_2", "se_3", "se_4"].map(|session| desk.daemon.times_opened(session));
    assert_eq!((opened, desk.selected()), ([1, 1, 1, 0], "ws_3".to_owned()));
}

#[test]
fn given_daemon_that_is_gone_when_looking_then_the_window_says_so_and_keeps_what_it_knew() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.states = mpsc::channel().0;
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the loss", |cx| {
        store.read_with(cx, |store, _| matches!(store.connection, Connection::Lost(_)))
    });
    shot(&mut desk.cx, desk.window.into(), "lost");

    // Then
    assert_eq!(desk.tabs(), ["se_1", "se_2"].map(str::to_owned));
}

fn groups(request: &Request, wanted: &str, under: &str) -> bool {
    matches!(request, Request::GroupProject { project, group }
        if project.as_str() == wanted && group.as_deref() == Some(under))
}

fn looks(request: &Request, wanted: impl Fn(&Ui) -> bool) -> bool {
    matches!(request, Request::SaveUi { ui } if wanted(ui))
}

fn starts_agent(request: &Request, kind: AgentKind, place: &str) -> bool {
    matches!(request, Request::StartAgent(new)
        if new.kind == kind && new.workspace.as_ref().is_some_and(|id| id.as_str() == place))
}

/// Its `answer` arrives when the test says so.
fn later(desk: &Desk, slow: fn(&Request) -> bool, answer: Result<Reply, Failure>) -> mpsc::Sender<()> {
    let (tell, told) = mpsc::channel();
    let told = std::sync::Mutex::new(told);
    desk.answers(move |request| {
        slow(request).then(|| {
            told.lock().unwrap().recv().unwrap();
            answer.clone()
        })
    });
    tell
}

fn renames(request: &Request, wanted: &str, called: Option<&str>) -> bool {
    matches!(request, Request::RenameSession { session, name }
        if session.as_str() == wanted && name.as_deref() == called)
}

#[rstest]
#[case::agent_in_the_sidebar(90.0, 135.0)]
#[case::tab(360.0, 49.0)]
fn given_running_session_when_renaming_it_with_a_right_click_then_the_daemon_hears_the_name(
    #[case] x: f32,
    #[case] y: f32,
) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.click(MouseButton::Right, x, y);
    shot(&mut desk.cx, desk.window.into(), "session-menu");
    desk.press("escape", "escape");
    desk.choose(x, y, 1);
    desk.write("redirects");
    shot(&mut desk.cx, desk.window.into(), "rename");
    desk.press("enter", "enter");

    // Then
    desk.asked("the new name", |request| renames(request, "se_1", Some("redirects")));
    desk.settle();
    assert!(!desk.shell.read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_session_with_a_name_when_emptying_it_then_it_is_called_what_it_was_before() {
    // Given
    let mut value = busy();
    value["sessions"][0]["name"] = json!("redirects");
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");
    shot(&mut desk.cx, desk.window.into(), "renamed");

    // When
    desk.choose(90.0, 135.0, 1);
    desk.press("backspace", "backspace");
    desk.press("enter", "enter");

    // Then
    desk.asked("no name", |request| renames(request, "se_1", None));
}

/// Where the names of the projects are, without groups.
const SHOP: (f32, f32) = (80.0, 57.0);
const NOTES: (f32, f32) = (80.0, 226.0);

/// Each project in a group, from the top: notes in none, shop in "Work".
fn grouped() -> Value {
    let mut value = busy();
    value["projects"][0]["group"] = json!("Work");
    value["projects"][1]["kind"] = json!("folder");
    value
}

#[test]
fn given_project_when_putting_it_into_a_group_with_a_right_click_then_the_daemon_hears_it() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.choose(80.0, 57.0, 2);
    desk.write("Work");
    desk.press("enter", "enter");

    // Then
    desk.asked("the group", |request| groups(request, "pr_1", "Work"));
}

#[test]
fn given_groups_when_stepping_through_workspaces_then_it_goes_as_the_sidebar_shows_them() {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");
    shot(&mut desk.cx, desk.window.into(), "groups");

    // When
    desk.does(kw_gui::shell::SelectWorkspace(0));
    let first = desk.selected();
    desk.does(kw_gui::shell::NextWorkspace);
    let second = desk.selected();

    // Then
    assert_eq!([first, second], ["ws_4", "ws_1"].map(str::to_owned));
}

#[test]
fn given_group_when_clicking_on_its_name_then_what_is_in_it_is_hidden_the_next_time_too() {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");

    // When
    desk.click(MouseButton::Left, 60.0, 126.0);
    shot(&mut desk.cx, desk.window.into(), "closed-group");
    desk.does(kw_gui::shell::NextWorkspace);
    desk.pass(1000);

    // Then
    assert_eq!(desk.selected(), "ws_4");
    desk.asked("the look", |request| looks(request, |ui| ui.collapsed_groups.contains("Work")));
}

fn names(groups: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    let own = |projects: &[&str]| projects.iter().map(|name| (*name).to_owned()).collect();
    groups.iter().map(|(name, projects)| ((*name).to_owned(), own(projects))).collect()
}

#[rstest]
#[case::up(NOTES, SHOP)]
#[case::down(SHOP, NOTES)]
fn given_two_projects_when_dragging_one_onto_the_other_then_they_change_places_and_that_is_kept(
    #[case] from: (f32, f32),
    #[case] to: (f32, f32),
) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.drag(from, to, "drag-project");
    desk.pass(1000);

    // Then
    assert_eq!(desk.shelves(), names(&[("", &["notes", "shop"])]));
    desk.asked("the look", |request| {
        looks(request, |ui| ui.project_order.first().is_some_and(|id| id.as_str() == "pr_2"))
    });
}

#[rstest]
#[case::its_name((60.0, 128.0))]
#[case::a_project_in_it((90.0, 200.0))]
fn given_group_when_dropping_a_project_on_it_then_the_daemon_hears_it(#[case] to: (f32, f32)) {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");

    // When
    desk.drag(SHOP, to, "drag-into-group");

    // Then
    desk.asked("the group", |request| groups(request, "pr_2", "Work"));
}

#[test]
fn given_sidebar_when_making_a_group_with_a_right_click_then_it_is_there_before_a_project_is_in_it() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.choose(120.0, 560.0, 1);
    desk.write("Work");
    shot(&mut desk.cx, desk.window.into(), "new-group");
    desk.press("enter", "enter");
    desk.pass(1000);
    shot(&mut desk.cx, desk.window.into(), "empty-group");

    // Then
    assert_eq!(desk.shelves(), names(&[("", &["shop", "notes"]), ("Work", &[])]));
    desk.asked("the look", |request| looks(request, |ui| ui.groups == ["Work"]));
}

fn renames_group(request: &Request, from: &str, to: Option<&str>) -> bool {
    matches!(request, Request::RenameGroup { from: old, to: new } if old == from && new.as_deref() == to)
}

#[rstest]
#[case::of_a_new_one("cmd", 0)]
#[case::of_one_that_is_there("ctrl", 1)]
fn given_empty_name_of_a_group_when_pressing_enter_then_the_dialog_still_works(
    #[case] _name: &str,
    #[case] which: usize,
) {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");
    let open: [fn(&mut Desk); 2] = [|desk| desk.choose(120.0, 560.0, 1), |desk| desk.choose(60.0, 128.0, 1)];
    open[which](&mut desk);
    desk.press("cmd-a", "ctrl-a");
    desk.press("backspace", "backspace");
    desk.press("enter", "enter");

    // When
    desk.write("Paid");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let shell = desk.shell.clone();
    assert!(!shell.read_with(&desk.cx, |shell, _| shell.is_asking()));
    let is_told = desk.daemon.asked(|request| matches!(request, Request::RenameGroup { .. }));
    assert_eq!((is_told, desk.shelves().iter().any(|(name, _)| name == "Paid")), (which == 1, true));
}

#[test]
fn given_ordered_groups_when_another_client_renames_one_then_it_keeps_its_place_and_the_old_name_is_gone() {
    // Given
    let mut value = busy();
    value["projects"][0]["group"] = json!("Work");
    value["projects"][1]["group"] = json!("Play");
    let ui = Ui { groups: vec!["Work".to_owned(), "Play".to_owned()], ..selected("ws_2") };
    let mut desk = desk(ui, value.clone());

    // When
    value["projects"][0]["group"] = json!("Paid");
    desk.learns(value);

    // Then
    let expected = [("Paid", ["shop"]), ("Play", ["notes"])];
    assert_eq!(desk.shelves(), expected.map(|(name, own)| (name.to_owned(), own.map(str::to_owned).to_vec())));
}

#[test]
fn given_agent_in_a_terminal_of_no_workspace_when_looking_then_the_window_shows_it() {
    // Given
    let mut value = busy();
    value["sessions"][2]["workspace"] = Value::Null;
    value["agents"][1]["workspace"] = Value::Null;

    // When
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");

    // Then
    shot(&mut desk.cx, desk.window.into(), "no-project");
    let own = |store: &Store| store.homeless().map(|agent| agent.id.to_string()).collect::<Vec<_>>();
    assert_eq!(desk.store.read_with(&desk.cx, |store, _| own(store)), ["ag_2"]);
}

#[test]
fn given_open_syllable_when_the_terminal_is_opened_anew_then_it_is_sent_there() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let mut korean = |key: &str| desk.write(key);
    ["\u{3134}", "\u{3155}", "\u{3147}"].into_iter().for_each(&mut korean);

    // When
    desk.daemon.print("se_1", Output::Event(StreamEvent::Lagged));
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "a new view", |_| daemon.times_opened("se_1") > 1);
    desk.cx.run_until_parked();
    desk.press("enter", "enter");

    // Then
    assert_eq!(desk.daemon.typed("se_1"), "\u{b155}\r");
}

#[test]
fn given_closed_group_when_renaming_and_then_removing_it_then_the_daemon_hears_both_and_projects_stay() {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");
    desk.click(MouseButton::Left, 60.0, 128.0);

    // When
    desk.choose(60.0, 128.0, 1);
    desk.write("Paid");
    desk.press("enter", "enter");
    desk.asked("the new name", |request| renames_group(request, "Work", Some("Paid")));
    desk.settle();
    let renamed = desk.shelves();
    let is_closed = desk.store.read_with(&desk.cx, |store, _| store.ui.collapsed_groups.contains("Paid"));
    desk.choose(60.0, 128.0, 2);
    desk.asked("no group", |request| renames_group(request, "Paid", None));
    desk.settle();

    // Then
    assert_eq!((renamed, is_closed), (names(&[("", &["notes"]), ("Paid", &["shop"])]), true));
    assert_eq!(desk.shelves(), names(&[("", &["notes", "shop"])]));
}

#[test]
fn given_agents_outside_of_our_terminals_when_looking_then_only_our_own_are_there() {
    // Given
    let mut value = busy();
    value["agents"][1]["session"] = Value::Null;
    // It works in a folder of no project, in a terminal of ours.
    value["agents"][2]["workspace"] = Value::Null;

    // When
    let desk = desk(selected("ws_2"), value);

    // Then
    let shown = desk.store.read_with(&desk.cx, |store, _| {
        let own = |workspace: &Workspace| store.agents_in(&workspace.id).map(|a| a.id.to_string()).collect::<Vec<_>>();
        (store.state.agents.len(), store.state.workspaces.iter().map(own).collect::<Vec<_>>())
    });
    assert_eq!(shown, (2, vec![vec![], vec!["ag_1".to_owned()], vec![], vec!["ag_3".to_owned()]]));
}

#[rstest]
#[case::button_right(1140.0)]
#[case::button_down(1166.0)]
fn given_terminal_when_clicking_on_the_button_that_splits_then_both_are_seen(#[case] x: f32) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.starts("se_9");

    // When
    desk.click(MouseButton::Left, x, 49.0);
    desk.opened("se_9");
    shot(&mut desk.cx, desk.window.into(), "split");

    // Then
    assert_eq!(desk.parts(), [vec!["se_1", "se_2"], vec!["se_9"]]);
}

#[test]
fn given_two_tabs_when_dragging_one_to_an_edge_and_back_to_the_middle_then_it_is_beside_and_then_a_tab_again() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-tab-to-edge");
    let split = desk.parts();
    desk.drag((760.0, 49.0), (500.0, 400.0), "drag-tab-to-middle");

    // Then
    assert_eq!(split, [vec!["se_2"], vec!["se_1"]]);
    assert_eq!(desk.parts(), [vec!["se_2", "se_1"]]);
}

#[test]
fn given_computer_that_stays_awake_with_agents_when_clicking_on_that_then_it_always_does() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.click(MouseButton::Left, 1130.0, 708.0);

    // Then
    desk.asked("the choice", |request| matches!(request, Request::StayAwake { mode: AwakeMode::Always }));
}

fn green(picture: &image::RgbaImage) -> usize {
    picture.pixels().filter(|color| color[1] > 200 && color[0] < 60 && color[2] < 60).count()
}

#[test]
fn given_project_on_github_when_its_owner_has_a_picture_then_it_stands_beside_the_name() {
    // Given
    let mut png = std::io::Cursor::new(Vec::new());
    let picture = image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 255, 0, 255]));
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let before = green(&shot(&mut desk.cx, desk.window.into(), "no-face"));
    let find = move |owner: &str| (owner == "acme").then(|| png.get_ref().clone());
    desk.cx.update(|cx| cx.set_global(Faces(Arc::new(find))));

    // When
    let mut value = busy();
    value["projects"][0]["forge"] = json!({"host": "github.com", "owner": "Acme", "repo": "shop"});
    value["projects"][1]["forge"] = json!({"host": "github.com", "owner": "nobody", "repo": "notes"});
    desk.learns(value);

    // Then
    let window = desk.window.into();
    // 16 by 16 pixels, on a screen with two for each in both directions, without its corners.
    wait_for(&mut desk.cx, "the picture", |cx| green(&shot(cx, window, "face")) > 900);
    assert_eq!(before, 0);
}

fn other_worktree() -> Reply {
    let mut workspace = busy()["workspaces"][1].clone();
    workspace["id"] = json!("ws_9");
    Reply::Workspace(serde_json::from_value(workspace).unwrap())
}

#[rstest]
#[case::done(Ok(other_worktree()))]
#[case::failed(Err(Failure::new(FailureKind::Conflict, "there is one already")))]
fn given_dialog_that_was_closed_when_its_answer_arrives_then_the_next_dialog_does_not_change(
    #[case] answer: Result<Reply, Failure>,
) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let tell = later(&desk, |request| matches!(request, Request::CreateWorktree { .. }), answer);
    desk.press("cmd-n", "ctrl-shift-n");
    desk.write("one");
    desk.press("enter", "enter");
    desk.asked("the worktree", |request| creates(request, "pr_1", "one"));
    desk.press("escape", "escape");
    desk.press("cmd-n", "ctrl-shift-n");
    desk.write("two");

    // When
    tell.send(()).unwrap();
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "late-answer");
    desk.answers(|_| None);
    desk.press("enter", "enter");

    // Then
    desk.asked("the second worktree", |request| creates(request, "pr_1", "two"));
    assert_eq!(desk.selected(), "ws_2");
    assert!(!desk.daemon.asked(|request| matches!(request, Request::CreateSession(_))));
}

#[test]
fn given_other_dialog_when_hearing_that_something_runs_in_a_closed_tab_then_the_dialog_stays() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let refusal = Err(Failure::new(FailureKind::Conflict, "a program runs in it"));
    let tell = later(&desk, |request| closes(request, "se_1", false), refusal);
    desk.press("cmd-w", "ctrl-shift-w");
    desk.asked("tries to close", |request| closes(request, "se_1", false));
    desk.press("cmd-n", "ctrl-shift-n");

    // When
    tell.send(()).unwrap();
    desk.settle();
    desk.write("two");
    desk.press("enter", "enter");

    // Then
    desk.asked("the worktree", |request| creates(request, "pr_1", "two"));
}

#[test]
fn given_open_dialog_when_clicking_on_a_notification_then_the_dialog_stays_where_it_is() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.press("cmd-n", "ctrl-shift-n");
    let (shell, window) = (desk.shell.clone(), desk.window.into());

    // When
    desk.cx
        .update_window(window, |_, window, cx| shell.update(cx, |shell, cx| shell.answer_news("ag_2", window, cx)))
        .unwrap();
    desk.cx.run_until_parked();

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert!(desk.shell.read_with(&desk.cx, |shell, _| shell.is_asking()));
}

fn saves(desk: &Desk) -> Vec<Option<String>> {
    let requests = desk.daemon.requests.lock().unwrap();
    let saved = requests.iter().filter_map(|request| match request {
        Request::SaveUi { ui } => Some(ui.selected.as_ref().map(ToString::to_string)),
        _ => None,
    });
    saved.collect()
}

#[test]
fn given_daemon_that_takes_long_to_store_the_look_when_it_changes_often_then_only_the_newest_follows() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let tell = later(&desk, |request| matches!(request, Request::SaveUi { .. }), Ok(Reply::Done));
    desk.does(kw_gui::shell::SelectWorkspace(0));
    desk.pass(1000);
    desk.asked("the first look", |request| matches!(request, Request::SaveUi { .. }));

    // When
    desk.does(kw_gui::shell::SelectWorkspace(1));
    desk.pass(1000);
    desk.does(kw_gui::shell::SelectWorkspace(2));
    desk.pass(1000);
    tell.send(()).unwrap();
    tell.send(()).unwrap();

    // Then
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the newest look", |_| {
        daemon.asked(|request| looks(request, |ui| ui.selected == selected("ws_3").selected))
    });
    assert_eq!(saves(&desk), ["ws_1", "ws_3"].map(|id| Some(id.to_owned())));
}

#[test]
fn given_workspace_that_goes_away_when_starting_an_agent_then_it_starts_where_the_dialog_was_opened() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let kinds = json!(["claude", "codex", "grok", "pi", "gemini", "opencode", "cursor", "copilot"]);
    let kinds: Vec<AgentKind> = serde_json::from_value(kinds).unwrap();
    desk.answers(move |request| {
        matches!(request, Request::InstalledAgents).then(|| Ok(Reply::Installed(kinds.clone())))
    });
    desk.press("cmd-alt-t", "ctrl-alt-t");
    desk.is_asked();
    shot(&mut desk.cx, desk.window.into(), "start-agent");
    let mut without = busy();
    without["workspaces"].as_array_mut().unwrap().remove(1);
    desk.learns(without);

    // When
    desk.press("down", "down");
    desk.press("enter", "enter");

    // Then
    desk.asked("the agent", |request| starts_agent(request, AgentKind::Codex, "ws_2"));
}

#[test]
fn given_terminal_that_an_ending_daemon_did_not_start_again_when_the_next_one_answers_then_it_is_tried_there() {
    // Given
    let value = without_agents(cut_off(json!([]), json!(null)));
    let mut desk = desk(selected("ws_2"), value.clone());
    let tries = |desk: &Desk| desk.daemon.requests.lock().unwrap().iter().filter(|r| restarts(r, "se_1")).count();
    desk.asked("starts it again", |request| restarts(request, "se_1"));

    // When
    let (next, states) = mpsc::channel();
    *desk.daemon.states.lock().unwrap() = Some(states);
    desk.states = next;
    desk.states.send(state(value)).unwrap();
    let daemon = desk.daemon.clone();
    let tried = |_: &mut gpui::HeadlessAppContext| {
        daemon.requests.lock().unwrap().iter().filter(|r| restarts(r, "se_1")).count() > 1
    };
    wait_for(&mut desk.cx, "another try", tried);
    desk.settle();

    // Then
    assert_eq!(tries(&desk), 2);
}

#[test]
fn given_group_the_window_knows_when_the_only_project_of_another_one_goes_there_then_both_groups_stay() {
    // Given
    let mut value = grouped();
    value["projects"][1]["group"] = json!("Play");
    let mut desk = desk(selected("ws_4"), value.clone());
    desk.store.update(&mut desk.cx, |store, cx| store.add_group("Paid", cx));

    // When
    desk.store
        .update(&mut desk.cx, |store, cx| store.move_into(&kw_core::id::ProjectId::new("pr_1"), Some("Paid"), cx));
    value["projects"][0]["group"] = json!("Paid");
    desk.learns(value);

    // Then
    assert_eq!(desk.shelves(), names(&[("Play", &["notes"]), ("Work", &[]), ("Paid", &["shop"])]));
}

#[test]
fn given_two_groups_when_another_client_puts_both_into_a_new_one_then_that_is_there_once() {
    // Given
    let mut value = grouped();
    value["projects"][1]["group"] = json!("Play");
    let mut desk = desk(selected("ws_4"), value.clone());
    desk.store.update(&mut desk.cx, |store, cx| store.add_group("Work", cx));

    // When
    value["projects"][0]["group"] = json!("Paid");
    value["projects"][1]["group"] = json!("Paid");
    desk.learns(value);

    // Then
    let shelves = desk.shelves();
    assert_eq!(shelves.iter().filter(|(name, _)| name == "Paid").count(), 1, "{shelves:?}");
}
