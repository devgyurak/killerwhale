//! The main window with a daemon that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::Path;
use std::sync::{Arc, mpsc};

use gpui::{AppContext, Entity, HeadlessAppContext, Keystroke, WindowHandle, px, size};
use gpui_component::Root;
use kw_app::api::{Failure, FailureKind, Reply, Request, State, StreamEvent};
use kw_core::layout::{Content, Tab};
use kw_core::project::Workspace;
use kw_core::removal::{Blocker, Known, RemovalFacts, RemovalMode};
use kw_core::session::Session;
use kw_core::ui::Ui;
use kw_gui::ghostty::{Color, Settings};
use kw_gui::link::Output;
use kw_gui::shell::{Shell, bindings};
use kw_gui::store::{Connection, Store, now};
use rstest::rstest;
use serde_json::{Value, json};
use support::{FakeDaemon, application, shot, wait_for};

struct Desk {
    cx: HeadlessAppContext,
    window: WindowHandle<Root>,
    store: Entity<Store>,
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
    let (daemon, states) = FakeDaemon::new();
    let reply = move |request: &Request| matches!(request, Request::Ui).then(|| Ok(Reply::Ui(Box::new(ui.clone()))));
    *daemon.answer.lock().unwrap() = Some(Box::new(reply));
    let screen =
        "~/shop-fix-login/packages/web \x1b[32mfix-login\x1b[0m\r\n$ claude\r\n\r\nI will look at the redirect first.";
    daemon.screens.lock().unwrap().insert(kw_core::id::SessionId::new("se_1"), screen.to_owned());
    let mut cx = application();
    let backend = daemon.clone();
    let mut store = None;
    let settings = Settings { background: Some(Color(23, 22, 20)), ..Settings::default() };
    let window = cx.open_window(size(px(1180.0), px(720.0)), |window, cx| {
        gpui_component::init(cx);
        cx.bind_keys(bindings());
        let own = cx.new(|cx| Store::new(backend, cx));
        store = Some(own.clone());
        let shell = cx.new(|cx| Shell::new(own, settings, window, cx));
        cx.new(|cx| Root::new(shell, window, cx))
    });
    let (window, store) = (window.unwrap(), store.unwrap());
    states.send(state(value)).unwrap();
    wait_for(&mut cx, "the first state", |cx| store.read_with(cx, |store, _| store.is_ready()));
    Desk { cx, window, store, daemon, states }
}

impl Desk {
    /// The keys differ between macOS and the others.
    fn press(&mut self, mac: &'static str, other: &'static str) {
        let keystroke = Keystroke::parse(if cfg!(target_os = "macos") { mac } else { other }).unwrap();
        self.cx.update_window(self.window.into(), |_, window, cx| window.dispatch_keystroke(keystroke, cx)).unwrap();
        self.cx.run_until_parked();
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

    /// Lets other threads hand over what they have.
    fn settle(&mut self) {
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
    desk.settle();
    let mut moved = busy();
    moved["workspaces"][2]["path"] = "/code/moved".into();
    desk.states.send(state(moved)).unwrap();
    desk.settle();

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
    desk.daemon.print("se_1", Output::Bytes(b"exit\r\n".to_vec()));
    desk.settle();
    desk.daemon.print("se_1", Output::Event(StreamEvent::Exited { code: Some(0) }));

    // Then
    desk.asked("forgets the terminal", |request| forgets(request, "se_1"));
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
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "close-terminal");
    let ended_early = desk.daemon.asked(|request| closes(request, "se_1", true));
    desk.press("enter", "enter");

    // Then
    desk.asked("ends it", |request| closes(request, "se_1", true));
    assert!(!ended_early);
}

#[rstest]
#[case::shell(json!([]), json!(null))]
#[case::agent_with_a_conversation(json!(["claude"]), json!("c-1"))]
fn given_terminal_that_was_cut_off_when_it_is_shown_then_it_goes_on_by_itself_but_tries_only_once(
    #[case] command: Value,
    #[case] conversation: Value,
) {
    // Given
    let value = cut_off(command, conversation);

    // When
    let mut desk = desk(selected("ws_2"), value.clone());
    desk.asked("starts it again", |request| restarts(request, "se_1"));
    desk.states.send(state(value)).unwrap();
    desk.settle();

    // Then
    let times = desk.daemon.requests.lock().unwrap().iter().filter(|request| restarts(request, "se_1")).count();
    assert_eq!(times, 1);
}

/// Running a command twice may do harm, and an agent without its conversation would start anew.
#[rstest]
#[case::command_of_the_user("ws_2", json!(["make", "deploy"]), json!(null))]
#[case::nobody_sees_it("ws_4", json!([]), json!(null))]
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
