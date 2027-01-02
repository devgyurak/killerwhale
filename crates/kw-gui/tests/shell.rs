//! The main window with a daemon that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use gpui::{KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseMoveEvent, PlatformInput, point, px};
use kw_app::api::{Failure, FailureKind, Reply, Request, StreamEvent};
use kw_core::agent::AgentKind;
use kw_core::awake::AwakeMode;
use kw_core::evidence::CheckPlan;
use kw_core::id::{ProjectId, SessionId, WorkspaceId};
use kw_core::layout::{Axis, Content, Edge, Layout, Node, Tab};
use kw_core::notes::Note;
use kw_core::order::Place;
use kw_core::path::FileName;
use kw_core::project::{Project, Workspace};
use kw_core::removal::{Blocker, RemovalMode};
use kw_core::session::Session;
use kw_core::settings::Settings;
use kw_core::ui::{Draft, FilesUi, FirstSteps, Side, TerminalLook, TestsQuestion, Ui};
use kw_gui::faces::Faces;
use kw_gui::ghostty::Places;
use kw_gui::link::Output;
use kw_gui::links::Target;
use kw_gui::motion;
use kw_gui::news::{Herald, Notice};
use kw_gui::shell::{LargerText, NextDecision, ShowAround, ShowKeys, ToggleSidebar, UsualText, Zoom};
use kw_gui::store::{Connection, now};
use kw_gui::theme::Palette;
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, chosen, desk, desk_of, desk_with, facts, opening, selected, session, state};
use support::{shot, wait_for};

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
        .any(|(x, y, color)| x > width / 2 && y > height - 46 && color[0] > 165 && color[1] < 60 && color[2] < 60)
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
    desk.asked("a worktree", |request| creates(request, "pr_1", "tidy up"));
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
    desk.asked("has seen the agent", |request| sees(request, "ag_3"));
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
    let shell = desk.shell().clone();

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
    let window =
        |minutes: u32, used: u8| json!({"minutes": minutes, "used_percent": used, "resets_at": now() + 178_000_000});
    let mut fable = window(10_080, 96);
    fable["model"] = json!("Fable");
    value["limits"] = json!([
        {"kind": "claude", "windows": [window(300, 34), window(10_080, 92), fable], "plan": null, "updated": now()},
        {"kind": "codex", "windows": [window(300, 0)], "plan": "pro", "updated": now()},
    ]);
    // Nobody waits for the user, which has the same color.
    value["agents"][1]["status"]["activity"] = json!("working");

    // When
    let mut desk = desk(selected("ws_2"), value.clone());
    desk.opened("se_1");
    let with = shot(&mut desk.cx, desk.window.into(), "limits");
    value["limits"][0]["windows"].as_array_mut().unwrap().pop();
    desk.learns(value.clone());
    let without_fable = shot(&mut desk.cx, desk.window.into(), "limits-of-all-models");
    value["limits"] = json!([]);
    desk.learns(value);
    let without = shot(&mut desk.cx, desk.window.into(), "no-limits");

    // Then
    assert_eq!((warns(&with), warns(&without)), (true, false));
    assert!(with != without_fable, "the limit of a single model is not there");
}

/// Nearly used up, until this time.
fn used_until(resets_at: u64) -> Value {
    let mut value = busy();
    let window = json!({"minutes": 10_080, "used_percent": 92, "resets_at": resets_at});
    value["limits"] = json!([{"kind": "claude", "windows": [window], "plan": null, "updated": now()}]);
    value["agents"][1]["status"]["activity"] = json!("working");
    value
}

#[test]
fn given_plan_that_has_reset_since_the_last_report_when_looking_then_it_is_shown_as_unused() {
    // Given
    let values = [now() + 7_200_000, now()].map(used_until);

    // When
    let warned = values.map(|value| {
        let mut desk = desk(selected("ws_2"), value);
        desk.opened("se_1");
        warns(&shot(&mut desk.cx, desk.window.into(), "limit-reset"))
    });

    // Then
    assert_eq!(warned, [true, false]);
}

#[test]
fn given_window_where_nothing_happens_when_a_minute_passes_then_it_is_drawn_again_for_the_times_in_it() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.settle();
    let (shell, drawn) = (desk.shell(), std::rc::Rc::new(std::cell::Cell::new(0)));
    let count = drawn.clone();
    let _watch = desk.cx.update(|cx| cx.observe(&shell, move |_, _| count.set(count.get() + 1)));

    // When
    desk.cx.advance_clock(std::time::Duration::from_secs(61));
    desk.cx.run_until_parked();

    // Then
    assert_eq!(drawn.get(), 1);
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
#[case::agent_in_the_sidebar(90.0, 154.0)]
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
    assert!(!desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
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
    desk.choose(90.0, 154.0, 1);
    desk.press("backspace", "backspace");
    desk.press("enter", "enter");

    // Then
    desk.asked("no name", |request| renames(request, "se_1", None));
}

/// Where the names of the projects are, without groups.
const SHOP: (f32, f32) = (80.0, 63.0);
const NOTES: (f32, f32) = (80.0, 256.0);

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
    desk.choose(80.0, 57.0, 3);
    desk.write("Work");
    desk.press("enter", "enter");

    // Then
    desk.asked("the group", |request| groups(request, "pr_1", "Work"));
}

#[test]
fn given_project_when_refreshing_it_with_a_right_click_then_the_daemon_looks_again() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.choose(80.0, 57.0, 2);

    // Then
    let shop = Request::RefreshProject { project: ProjectId::new("pr_1") };
    desk.asked("a refresh", |request| *request == shop);
}

#[test]
fn given_deleted_folders_when_looking_then_only_worktrees_with_something_in_them_are_left() {
    // Given
    let mut value = busy();
    value["workspaces"][0]["present"] = json!(false);
    value["workspaces"][1]["present"] = json!(false);
    value["workspaces"][2]["present"] = json!(false);
    value["sessions"][1]["workspace"] = json!("ws_1");
    value["sessions"][2]["workspace"] = Value::Null;
    value["agents"][1]["workspace"] = Value::Null;

    // When
    let desk = desk(selected("ws_3"), value);

    // Then
    let (shown, chosen) = desk.store.read_with(&desk.cx, |store, _| {
        let own = store.workspaces_of(&ProjectId::new("pr_1")).map(|w| w.name.clone()).collect::<Vec<_>>();
        (own, store.selected().map(|w| w.name.clone()))
    });
    // The main one is the project itself, and a terminal still runs in the other one.
    assert_eq!((shown, chosen), (vec!["main".to_owned(), "fix-login".to_owned()], Some("main".to_owned())));
}

#[test]
fn given_deleted_folders_when_text_or_notes_of_the_user_are_left_then_their_worktrees_stay() {
    // Given
    let mut value = busy();
    value["workspaces"][1]["present"] = json!(false);
    value["workspaces"][2]["present"] = json!(false);
    value["sessions"] = json!([]);
    value["agents"] = json!([]);
    let draft =
        Draft { path: FileName("a.md".into()), text: "mine".to_owned(), form: kw_core::text::Form::default(), over: 0 };
    let files = FilesUi { drafts: vec![draft], ..FilesUi::default() };
    let note = Note { path: "a.md".into(), first: 1, last: 1, text: "why?".to_owned(), unverified: false };
    let ui = Ui {
        files: [(WorkspaceId::new("ws_2"), files)].into(),
        notes: [(WorkspaceId::new("ws_3"), vec![note])].into(),
        ..selected("ws_1")
    };

    // When
    let desk = desk(ui, value);

    // Then
    let shown = desk.store.read_with(&desk.cx, |store, _| {
        store.workspaces_of(&ProjectId::new("pr_1")).map(|w| w.id.to_string()).collect::<Vec<_>>()
    });
    assert_eq!(shown, ["ws_1", "ws_2", "ws_3"]);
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
    desk.click(MouseButton::Left, 60.0, 168.0);
    shot(&mut desk.cx, desk.window.into(), "closed-group");
    desk.does(kw_gui::shell::NextWorkspace);
    desk.pass(1000);

    // Then
    assert_eq!(desk.selected(), "ws_4");
    desk.asked("the look", |request| looks(request, |ui| ui.collapsed_groups.contains("Work")));
}

/// The places in the look that the daemon has got last.
fn kept_places(desk: &Desk) -> Vec<String> {
    let requests = desk.daemon.requests.lock().unwrap();
    let look = |request: &Request| match request {
        Request::SaveUi { ui } => Some(ui.order.clone()),
        _ => None,
    };
    let name = |place: Place| match place {
        Place::Group(name) => name,
        Place::Project(id) => id.to_string(),
    };
    requests.iter().rev().find_map(look).unwrap_or_default().into_iter().map(name).collect()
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
    // What the start has changed is kept by now, so that only the drag can be what comes next.
    desk.pass(1000);

    // When
    desk.drag(from, to, "drag-project");
    desk.pass(1000);

    // Then
    assert_eq!(desk.shelves(), names(&[("", &["notes", "shop"])]));
    assert_eq!(kept_places(&desk), ["pr_2", "pr_1"]);
}

/// The name of the group below notes, which is in none.
const WORK: (f32, f32) = (60.0, 168.0);
/// With an open project of no group on top, a closed one in "Work", and nothing in "Play".
const NOTES_ON_TOP: (f32, f32) = (80.0, 57.0);
const ABOVE_PLAY: (f32, f32) = (60.0, 230.0);
const PLAY: (f32, f32) = (60.0, 250.0);
const BELOW_ALL: (f32, f32) = (120.0, 560.0);
/// The end of a list that is longer than the window.
const LAST_ROW: f32 = 641.0;

fn with_blog(mut value: Value, group: Option<&str>) -> Value {
    let blog = json!({"id": "pr_3", "name": "blog", "root": "/code/blog", "kind": "folder", "start_dir": null,
        "group": group, "added_at": now()});
    value["projects"].as_array_mut().unwrap().push(blog);
    value
}

/// The daemon of the test adds "blog", and says no to everything else.
fn adds_blog(desk: &Desk, group: Option<&'static str>) {
    let blog: Project = serde_json::from_value(with_blog(busy(), group)["projects"][2].clone()).unwrap();
    desk.answers(move |request| match request {
        Request::AddProject { path, .. } if path.ends_with("blog") => Some(Ok(Reply::Project(Box::new(blog.clone())))),
        Request::AddProject { .. } => Some(Err(Failure::new(FailureKind::Invalid, "it is in no git repository"))),
        _ => None,
    });
}

fn adds(request: &Request, name: &str, under: Option<&str>) -> bool {
    matches!(request, Request::AddProject { path, group, .. } if path.ends_with(name) && group.as_deref() == under)
}

fn trouble(desk: &Desk) -> Option<String> {
    desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string))
}

#[test]
fn given_groups_when_a_project_of_none_comes_then_it_is_the_last_one_and_that_is_kept() {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());

    // When
    desk.learns(with_blog(grouped(), None));
    desk.pass(1000);

    // Then
    assert_eq!(desk.shelves(), names(&[("", &["notes"]), ("Work", &["shop"]), ("", &["blog"])]));
    let last = Place::Project(ProjectId::new("pr_3"));
    desk.asked("the look", |request| looks(request, |ui| ui.order.last() == Some(&last)));
}

#[rstest]
#[case::between_two_groups(NOTES_ON_TOP, ABOVE_PLAY, &[("Work", &["shop"][..]), ("", &["notes"]), ("Play", &[])], ["Work", "pr_2", "Play"])]
#[case::below_everything(NOTES_ON_TOP, BELOW_ALL, &[("Work", &["shop"][..]), ("Play", &[]), ("", &["notes"])], ["Work", "Play", "pr_2"])]
#[case::group_onto_a_project_of_none(PLAY, NOTES_ON_TOP, &[("Play", &[][..]), ("", &["notes"]), ("Work", &["shop"])], ["Play", "pr_2", "Work"])]
#[case::group_below_everything(WORK, BELOW_ALL, &[("", &["notes"][..]), ("Play", &[]), ("Work", &["shop"])], ["pr_2", "Play", "Work"])]
fn given_groups_and_a_project_of_none_when_dragging_one_of_them_then_it_can_stand_anywhere(
    #[case] from: (f32, f32),
    #[case] to: (f32, f32),
    #[case] expected: &[(&str, &[&str])],
    #[case] kept: [&str; 3],
) {
    // Given
    let ui = Ui { groups: ["Work", "Play"].map(str::to_owned).to_vec(), ..selected("ws_4") };
    let ui = Ui { collapsed: [ProjectId::new("pr_1")].into(), ..ui };
    let mut desk = desk(ui, grouped());
    desk.opened("se_4");
    // What the start has changed is kept by now, so that only the drag can be what comes next.
    desk.pass(1000);

    // When
    desk.drag(from, to, "drag-between");
    desk.pass(1000);

    // Then
    assert_eq!(desk.shelves(), names(expected));
    assert_eq!(kept_places(&desk), kept);
    assert!(!desk.daemon.asked(|request| matches!(request, Request::GroupProject { .. })));
}

#[test]
fn given_group_below_a_project_of_none_when_clicking_on_its_name_then_it_closes() {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");

    // When
    desk.click(MouseButton::Left, WORK.0, WORK.1);

    // Then
    let closed = desk.store.read_with(&desk.cx, |store, _| store.ui.collapsed_groups.clone());
    assert_eq!(closed, ["Work".to_owned()].into());
}

/// The daemon tells every change on another connection than the answers.
#[test]
fn given_group_that_was_taken_away_when_a_state_from_before_comes_then_its_project_stays_where_the_group_was() {
    // Given
    let ui = Ui { groups: ["Work", "Play"].map(str::to_owned).to_vec(), ..selected("ws_4") };
    let mut desk = desk(ui, grouped());
    desk.opened("se_4");
    let mut without = grouped();
    without["projects"][0]["group"] = Value::Null;

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.group_renamed("Work", None, cx));
    desk.learns(grouped());
    desk.learns(without);
    desk.pass(1000);

    // Then
    assert_eq!(desk.shelves(), names(&[("", &["notes", "shop"]), ("Play", &[])]));
    assert_eq!(kept_places(&desk), ["pr_2", "pr_1", "Play"]);
}

#[test]
fn given_project_of_a_group_when_the_daemon_does_not_let_it_out_then_it_has_no_place_of_its_own() {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");
    desk.answers(|request| {
        let refused = || Err(Failure::new(FailureKind::Unavailable, "the disk is full"));
        matches!(request, Request::GroupProject { .. }).then(refused)
    });

    // When
    desk.drag((90.0, 211.0), BELOW_ALL, "drag-out-refused");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the reason", |cx| shell.read_with(cx, |shell, _| shell.trouble().is_some()));
    desk.pass(1000);

    // Then
    assert_eq!(kept_places(&desk), ["pr_2", "Work"]);
}

/// More projects than there is room for, all closed except for "blog". "Work" is below those of no group.
fn many(group: Option<&str>) -> (Ui, Value) {
    let project = |at: usize| {
        json!({"id": format!("pr_{at}"), "name": format!("p{at}"), "root": format!("/code/p{at}"), "kind": "folder",
            "start_dir": null, "group": null, "added_at": at})
    };
    let mut value = busy();
    value["projects"].as_array_mut().unwrap().extend((10..50).map(project));
    let collapsed = value["projects"].as_array().unwrap().iter();
    let collapsed = collapsed.map(|project| ProjectId::new(project["id"].as_str().unwrap())).collect();
    let ui = Ui { collapsed, groups: vec!["Work".to_owned()], ..selected("ws_4") };
    (ui, with_blog(value, group))
}

#[rstest]
#[case::to_none(None)]
#[case::to_a_group(Some("Work"))]
fn given_more_projects_than_there_is_room_for_when_adding_one_then_the_list_goes_to_it(
    #[case] group: Option<&'static str>,
) {
    // Given
    let (ui, after) = many(group);
    let mut before = after.clone();
    before["projects"].as_array_mut().unwrap().pop();
    let mut desk = desk(ui, before);
    adds_blog(&desk, group);

    // When
    let shell = desk.shell();
    let into = group.map(str::to_owned);
    shell.update(&mut desk.cx, |shell, cx| shell.add_folders(vec!["/code/blog".into()], into, cx));
    desk.asked("the project", |request| adds(request, "blog", group));
    desk.learns(after);
    desk.pass(100);
    shot(&mut desk.cx, desk.window.into(), "added-below-many");
    desk.click(MouseButton::Left, 80.0, LAST_ROW);

    // Then
    let is_closed = desk.store.read_with(&desk.cx, |store, _| store.ui.collapsed.contains(&ProjectId::new("pr_3")));
    assert!(is_closed);
}

#[test]
fn given_project_of_a_group_when_dropping_it_below_everything_then_it_leaves_the_group_and_stays_there() {
    // Given
    let no_group = Request::GroupProject { project: ProjectId::new("pr_1"), group: None };
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");

    // When
    desk.drag((90.0, 211.0), BELOW_ALL, "drag-out");
    desk.asked("no group", |request| *request == no_group);
    let mut value = grouped();
    value["projects"][0]["group"] = Value::Null;
    desk.learns(value);

    // Then
    assert_eq!(desk.shelves(), names(&[("", &["notes"]), ("Work", &[]), ("", &["shop"])]));
}

#[test]
fn given_closed_group_when_dropping_a_folder_on_it_then_the_project_is_added_there_and_seen() {
    // Given
    let ui = Ui { collapsed_groups: ["Work".to_owned()].into(), ..selected("ws_4") };
    let mut desk = desk(ui, grouped());
    desk.opened("se_4");
    adds_blog(&desk, Some("Work"));

    // When
    desk.drops(&[Path::new("/code/blog")], WORK, "drop-on-group");
    desk.asked("the project", |request| adds(request, "blog", Some("Work")));
    desk.learns(with_blog(grouped(), Some("Work")));
    // It opens with the answer, which another thread brings.
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the open group", |cx| store.read_with(cx, |store, _| store.ui.collapsed_groups.is_empty()));

    // Then
    assert_eq!(desk.shelves(), names(&[("", &["notes"]), ("Work", &["shop", "blog"])]));
    assert!(!desk.daemon.asked(|request| matches!(request, Request::GroupProject { .. })));
}

#[test]
fn given_daemon_that_does_not_know_the_group_of_a_new_project_when_adding_it_there_then_it_is_told_again() {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());
    adds_blog(&desk, None);

    // When
    let shell = desk.shell();
    let group = Some("Work".to_owned());
    shell.update(&mut desk.cx, |shell, cx| shell.add_folders(vec!["/code/blog".into()], group, cx));

    // Then
    desk.asked("the group", |request| groups(request, "pr_3", "Work"));
}

#[test]
fn given_several_things_when_dropping_them_below_all_projects_then_what_fails_is_named_and_the_rest_is_added() {
    // Given
    let place = tempfile::tempdir().unwrap();
    let [file, plain, blog] = ["list.txt", "plain", "blog"].map(|name| place.path().join(name));
    std::fs::write(&file, "x").unwrap();
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");
    adds_blog(&desk, None);

    // When
    desk.drops(&[&file, &plain, &blog], BELOW_ALL, "drop-below");
    desk.asked("the last one", |request| adds(request, "blog", None));
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the reasons", |cx| shell.read_with(cx, |shell, _| shell.trouble().is_some()));
    shot(&mut desk.cx, desk.window.into(), "dropped");

    // Then
    let expected = "list.txt is not a folder\nplain: it is in no git repository";
    assert_eq!(trouble(&desk).as_deref(), Some(expected));
    assert!(!desk.daemon.asked(|request| adds(request, "list.txt", None)));
}

#[test]
fn given_closed_group_when_adding_a_folder_fails_then_it_stays_closed_and_the_reason_is_told() {
    // Given
    let ui = Ui { collapsed_groups: ["Work".to_owned()].into(), ..selected("ws_4") };
    let mut desk = desk(ui, grouped());
    adds_blog(&desk, Some("Work"));

    // When
    let shell = desk.shell();
    let group = Some("Work".to_owned());
    shell.update(&mut desk.cx, |shell, cx| shell.add_folders(vec!["/code/plain".into()], group, cx));
    wait_for(&mut desk.cx, "the reason", |cx| shell.read_with(cx, |shell, _| shell.trouble().is_some()));

    // Then
    let is_closed = desk.store.read_with(&desk.cx, |store, _| store.ui.collapsed_groups.contains("Work"));
    assert_eq!((trouble(&desk).as_deref(), is_closed), (Some("it is in no git repository"), true));
}

#[rstest]
#[case::its_name(WORK)]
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
    let open: [fn(&mut Desk); 2] = [|desk| desk.choose(120.0, 560.0, 1), |desk| desk.choose(60.0, 168.0, 2)];
    open[which](&mut desk);
    desk.press("cmd-a", "ctrl-a");
    desk.press("backspace", "backspace");
    desk.press("enter", "enter");

    // When
    desk.write("Paid");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let shell = desk.shell().clone();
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
    let own = |store: &kw_gui::store::Store| store.homeless().map(|agent| agent.id.to_string()).collect::<Vec<_>>();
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
    desk.is_live("se_1");
    desk.press("enter", "enter");

    // Then
    assert_eq!(desk.daemon.typed("se_1"), "\u{b155}\r");
}

#[test]
fn given_closed_group_when_renaming_and_then_removing_it_then_the_daemon_hears_both_and_projects_stay() {
    // Given
    let mut desk = desk(selected("ws_4"), grouped());
    desk.opened("se_4");
    desk.click(MouseButton::Left, 60.0, 168.0);

    // When
    desk.choose(60.0, 168.0, 2);
    desk.write("Paid");
    desk.press("enter", "enter");
    desk.asked("the new name", |request| renames_group(request, "Work", Some("Paid")));
    desk.settle();
    let renamed = desk.shelves();
    let is_closed = desk.store.read_with(&desk.cx, |store, _| store.ui.collapsed_groups.contains("Paid"));
    desk.choose(60.0, 168.0, 3);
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

/// Middles of what stands on the right of the title bar.
const MORE: (f32, f32) = (777.0, 17.0);
const PANEL: (f32, f32) = (1156.0, 17.0);

/// Chooses the nth entry of the menu beside the button for agents.
fn make(desk: &mut Desk, nth: usize) {
    desk.click(MouseButton::Left, MORE.0, MORE.1);
    shot(&mut desk.cx, desk.window.into(), "title-bar-menu");
    for _ in 0..nth {
        desk.press("down", "down");
    }
    desk.press("enter", "enter");
}

/// How the window is split.
fn axis(desk: &Desk) -> Option<Axis> {
    desk.store.read_with(&desk.cx, |store, _| match store.layout()?.root {
        Node::Split { axis, .. } => Some(axis),
        Node::Group(_) => None,
    })
}

#[rstest]
#[case::right(2, Axis::Row)]
#[case::down(3, Axis::Column)]
fn given_menu_beside_the_agent_when_choosing_a_split_then_a_terminal_is_on_that_side(
    #[case] nth: usize,
    #[case] expected: Axis,
) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.starts("se_9");

    // When
    make(&mut desk, nth);
    desk.opened("se_9");

    // Then
    assert_eq!(axis(&desk), Some(expected));
    assert_eq!(desk.parts(), [vec!["se_1", "se_2"], vec!["se_9"]]);
}

#[rstest]
#[case::changes(("cmd-shift-g", "ctrl-shift-g"), Side::Changes)]
#[case::files(("cmd-shift-e", "ctrl-shift-e"), Side::Files)]
fn given_panel_that_its_own_key_has_hidden_when_pressing_the_key_for_any_panel_then_it_is_there_again(
    #[case] (mac, other): (&'static str, &'static str),
    #[case] expected: Side,
) {
    // Given
    let mut desk = desk(Ui { last_side: Some(Side::Search), ..selected("ws_2") }, busy());
    desk.opened("se_1");
    let side = |desk: &Desk| desk.store.read_with(&desk.cx, |store, _| store.ui.side);
    desk.press(mac, other);
    desk.press(mac, other);
    let hidden = side(&desk);

    // When
    desk.press("cmd-l", "ctrl-shift-l");

    // Then
    assert_eq!((hidden, side(&desk)), (None, Some(expected)));
}

#[test]
fn given_no_worktree_when_clicking_on_the_button_of_the_panel_then_it_is_kept_for_later() {
    // Given
    let first_steps = FirstSteps { done: 3, are_over: true };
    let mut desk = desk(Ui { side: Some(Side::Changes), first_steps, ..Ui::default() }, nothing_yet());
    desk.settle();

    // When
    desk.click(MouseButton::Left, PANEL.0, PANEL.1);

    // Then
    let sides = desk.store.read_with(&desk.cx, |store, _| (store.ui.side, store.ui.last_side));
    assert_eq!(sides, (Some(Side::Changes), None));
}

#[test]
fn given_smallest_window_and_long_name_of_a_project_when_clicking_on_the_button_of_the_panel_then_it_is_there() {
    // Given
    let mut value = busy();
    value["projects"][0]["name"] = json!("a-project-with-a-name-of-forty-letters-x");
    let mut desk = desk_of((640.0, 460.0), selected("ws_2"), value, |_| None);
    desk.opened("se_1");
    shot(&mut desk.cx, desk.window.into(), "title-bar-narrow");

    // When
    desk.click(MouseButton::Left, 616.0, 17.0);

    // Then
    assert_eq!(desk.store.read_with(&desk.cx, |store, _| store.ui.side), Some(Side::Files));
}

#[test]
fn given_panel_with_the_changes_when_clicking_on_its_button_twice_then_it_goes_and_has_them_again() {
    // Given
    let mut desk = desk(Ui { side: Some(Side::Changes), ..selected("ws_2") }, busy());
    desk.opened("se_1");
    let side = |desk: &Desk| desk.store.read_with(&desk.cx, |store, _| store.ui.side);

    // When
    desk.click(MouseButton::Left, PANEL.0, PANEL.1);
    let hidden = side(&desk);
    desk.click(MouseButton::Left, PANEL.0, PANEL.1);
    shot(&mut desk.cx, desk.window.into(), "title-bar-panel");

    // Then
    assert_eq!((hidden, side(&desk)), (None, Some(Side::Changes)));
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

fn shares_of(layout: &Layout) -> Vec<u32> {
    let Node::Split { parts, .. } = &layout.root else { return Vec::new() };
    parts.iter().map(|part| part.share).collect()
}

/// How the first split shares its room, as it is kept.
fn shares(desk: &Desk) -> Vec<u32> {
    desk.store.read_with(&desk.cx, |store, _| shares_of(store.layout().unwrap()))
}

fn saves_shares(request: &Request, shares: &[u32]) -> bool {
    matches!(request, Request::SaveUi { ui } if shares_of(&ui.layouts[&WorkspaceId::new("ws_2")]) == shares)
}

fn dragged_to(x: f32) -> PlatformInput {
    let (position, pressed_button) = (point(px(x), px(400.0)), Some(MouseButton::Left));
    PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button, modifiers: Modifiers::default() })
}

/// As the window shows it.
fn shown_shares(desk: &Desk) -> Vec<u32> {
    desk.shell().read_with(&desk.cx, |shell, cx| shares_of(&shell.shown_layout(cx).unwrap()))
}

/// The border is at 727 at first, in a split from 280 to 1174.
#[rstest]
#[case::several_moves(727.0, &[750.0, 780.0, 800.0, 816.0], 850.0, [600, 400], [638, 362])]
#[case::held_beside_it_and_back(725.0, &[750.0, 816.0, 725.0], 725.0, [500, 500], [500, 500])]
#[case::one_move(727.0, &[816.0], 850.0, [600, 400], [638, 362])]
fn given_two_terminals_when_dragging_their_border_faster_than_the_window_draws_then_it_follows_and_is_kept_at_the_end(
    #[case] from: f32,
    #[case] moves: &[f32],
    #[case] to: f32,
    #[case] held: [u32; 2],
    #[case] expected: [u32; 2],
) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-before");

    // When
    let moves: Vec<_> = moves.iter().map(|x| (*x, 400.0)).collect();
    desk.drags_between_two_pictures((from, 400.0), &moves);
    let while_held = (shown_shares(&desk), shares(&desk));
    desk.lets_go((to, 400.0));

    // Then
    assert_eq!(while_held, (held.to_vec(), vec![500, 500]));
    assert_eq!((shown_shares(&desk), shares(&desk)), (expected.to_vec(), expected.to_vec()));
}

/// The second split is within the left part of the first one.
#[test]
fn given_split_within_a_split_when_dragging_the_border_of_the_inner_one_then_only_that_moves() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-inner");
    desk.store.update(&mut desk.cx, |store, cx| {
        store.change_layout(
            |layout| {
                let first = layout.groups()[0].id;
                layout.focus = first;
                layout.split(Edge::Down, Content::Agents);
            },
            cx,
        );
    });
    desk.settle();
    let middle = desk.shell().read_with(&desk.cx, |shell, cx| shares_of(&shell.shown_layout(cx).unwrap()));

    // When
    desk.drags_between_two_pictures((500.0, 364.0), &[(500.0, 400.0), (900.0, 430.0)]);
    desk.lets_go((900.0, 430.0));
    shot(&mut desk.cx, desk.window.into(), "drag-border-column");

    // Then
    let inner = desk.store.read_with(&desk.cx, |store, _| {
        let Node::Split { parts, .. } = &store.layout().unwrap().root else { return Vec::new() };
        let Node::Split { parts, .. } = &parts[0].node else { return Vec::new() };
        parts.iter().map(|part| part.share).collect()
    });
    assert_eq!((middle, shares(&desk), inner), (vec![500, 500], vec![500, 500], vec![600, 400]));
}

#[test]
fn given_held_border_when_another_workspace_is_shown_before_letting_go_then_the_border_there_stays() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-other");
    let other = WorkspaceId::new("ws_1");
    desk.store.update(&mut desk.cx, |store, _| {
        let same = store.layout().unwrap().clone();
        store.ui.layouts.insert(other.clone(), same);
    });
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (727.0, 400.0)]);

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&other, cx));
    desk.cx.run_until_parked();
    desk.store.update(&mut desk.cx, |store, _| {
        let same = store.ui.layouts[&WorkspaceId::new("ws_2")].clone();
        store.ui.layouts.insert(other, same);
    });
    desk.lets_go((900.0, 400.0));

    // Then
    assert_eq!(shares(&desk), [500, 500]);
}

#[test]
fn given_border_that_was_only_clicked_when_dragging_the_edge_of_the_sidebar_then_the_border_stays() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-clicked");
    desk.click(MouseButton::Left, 727.0, 400.0);

    // When
    desk.drags_between_two_pictures((280.0, 400.0), &[(290.0, 400.0), (320.0, 400.0)]);
    desk.lets_go((320.0, 400.0));

    // Then
    let sidebar = desk.store.read_with(&desk.cx, |store, _| store.ui.sidebar_width);
    assert_eq!((sidebar, shares(&desk)), (Some(320), vec![500, 500]));
}

#[test]
fn given_pressed_border_when_the_mouse_moves_without_a_button_then_it_stays() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-hovered");
    desk.drags_between_two_pictures((727.0, 400.0), &[]);

    // When
    [(816.0, 400.0), (900.0, 400.0)].iter().for_each(|place| desk.hovers_at(*place));

    // Then
    assert_eq!(shares(&desk), [500, 500]);
}

#[test]
fn given_pressed_border_when_nobody_tells_that_it_was_let_go_of_then_the_next_drag_is_what_it_seems() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-pressed");
    desk.drags_between_two_pictures((727.0, 400.0), &[]);

    // When
    desk.drags_between_two_pictures((280.0, 400.0), &[(290.0, 400.0), (320.0, 400.0)]);
    desk.lets_go((320.0, 400.0));

    // Then
    let sidebar = desk.store.read_with(&desk.cx, |store, _| store.ui.sidebar_width);
    assert_eq!((sidebar, shares(&desk)), (Some(320), vec![500, 500]));
}

#[rstest]
#[case::the_mouse_moves_first(&[(900.0, 400.0)])]
#[case::the_next_is_a_click(&[])]
fn given_held_border_when_nobody_tells_that_the_button_was_let_go_of_then_it_stays_where_it_was(
    #[case] places: &[(f32, f32)],
) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-lost");
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (816.0, 400.0)]);

    // When
    places.iter().for_each(|place| desk.hovers_at(*place));
    desk.click(MouseButton::Left, 1000.0, 400.0);

    // Then
    assert_eq!(shares(&desk), [600, 400]);
}

#[test]
fn given_held_border_when_another_workspace_was_shown_in_between_then_letting_go_moves_nothing() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-back");
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (816.0, 400.0)]);

    // When
    ["ws_1", "ws_2"].iter().for_each(|id| {
        desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new(*id), cx));
        desk.cx.run_until_parked();
    });
    desk.lets_go((900.0, 400.0));

    // Then
    assert_eq!(shares(&desk), [600, 400]);
}

#[test]
fn given_held_border_when_one_part_is_shown_alone_then_it_is_let_go_of_at_once() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-zoomed");
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (816.0, 400.0)]);

    // When
    desk.does(Zoom);
    let while_alone = shares(&desk);
    desk.lets_go((900.0, 400.0));
    desk.does(Zoom);
    desk.hovers_at((1000.0, 400.0));

    // Then
    assert_eq!((while_alone, shares(&desk)), (vec![600, 400], vec![600, 400]));
}

#[rstest]
#[case::it_has_moved(&[(750.0, 400.0), (816.0, 400.0)], 816.0)]
#[case::it_was_only_pressed(&[], 727.0)]
fn given_held_border_when_the_sidebar_goes_away_then_it_stays_below_the_mouse(
    #[case] places: &[(f32, f32)],
    #[case] mouse: f32,
) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-wider");
    desk.daemon.sizes("se_1");
    desk.drags_between_two_pictures((727.0, 400.0), places);

    // When
    desk.does(ToggleSidebar);
    desk.settle();
    let (while_held, told) = (shown_shares(&desk), desk.daemon.sizes("se_1"));
    desk.lets_go((mouse, 400.0));

    // Then
    assert!(while_held[0] > 600 && told.is_empty(), "{while_held:?} {told:?}");
    assert_eq!(shares(&desk), while_held);
}

#[test]
fn given_terminal_beside_a_border_when_dragging_that_then_its_program_is_told_the_size_once_at_the_end() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-sizes");
    let before = *desk.daemon.sizes("se_1").last().unwrap();

    // When
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (816.0, 400.0)]);
    shot(&mut desk.cx, desk.window.into(), "drag-border-held");
    let while_held = desk.daemon.sizes("se_1");
    desk.lets_go((900.0, 400.0));
    desk.settle();

    // Then
    let after = desk.daemon.sizes("se_1");
    assert_eq!((while_held, after.len()), (Vec::new(), 1));
    assert!(after[0].cols < before.cols && after[0].rows == before.rows, "{before:?} {after:?}");
}

#[test]
fn given_terminal_connected_anew_during_a_drag_when_dragging_on_then_its_program_is_told_the_size_at_the_end() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-anew");
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (780.0, 400.0)]);
    desk.daemon.print("se_1", Output::Event(StreamEvent::Lagged));
    let daemon = desk.daemon.clone();
    let count = || daemon.opened.lock().unwrap()[&SessionId::new("se_1")].len();
    wait_for(&mut desk.cx, "the new view", |_| count() == 2);
    desk.settle();
    let first = desk.daemon.sizes("se_1");

    // When
    [800.0, 850.0, 900.0].iter().for_each(|x| {
        desk.cx.update_window(desk.window.into(), |_, window, cx| window.dispatch_event(dragged_to(*x), cx)).unwrap();
        desk.cx.run_until_parked();
    });
    let while_held = desk.daemon.sizes("se_1");
    desk.lets_go((900.0, 400.0));
    desk.settle();

    // Then
    assert_eq!((first.len(), while_held, desk.daemon.sizes("se_1").len()), (1, Vec::new(), 1));
}

/// The field to find something is wider than it.
#[test]
fn given_narrow_terminal_when_looking_for_something_then_the_whole_field_is_there() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "narrow-find-before");
    desk.drags_between_two_pictures((727.0, 400.0), &[(900.0, 400.0), (1000.0, 400.0)]);
    desk.lets_go((1000.0, 400.0));
    desk.settle();
    let beside = |desk: &mut Desk, name| {
        image::imageops::crop_imm(&shot(&mut desk.cx, desk.window.into(), name), 1700, 140, 280, 40).to_image()
    };
    let before = beside(&mut desk, "narrow-find-closed");

    // When
    desk.press("cmd-f", "ctrl-shift-f");
    desk.settle();

    // Then
    assert!(beside(&mut desk, "narrow-find-open") != before);
}

/// It keeps its size meanwhile, so its last rows have no room.
#[test]
fn given_terminal_below_another_when_moving_the_border_down_then_it_does_not_run_over_the_status_bar() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (700.0, 660.0), "drag-border-stacked");
    let size = *desk.daemon.sizes("se_1").last().unwrap();
    desk.daemon.print("se_1", Output::Event(StreamEvent::Resized { size }));
    desk.daemon.print("se_1", Output::Bytes("\r\n\x1b[7mthe last rows\x1b[0m".repeat(60).into_bytes()));
    desk.settle();
    let status_bar = |desk: &mut Desk, name| {
        image::imageops::crop_imm(&shot(&mut desk.cx, desk.window.into(), name), 0, 1394, 2360, 46).to_image()
    };
    let before = status_bar(&mut desk, "drag-border-stacked-before");

    // When
    desk.drags_between_two_pictures((700.0, 364.0), &[(700.0, 400.0), (700.0, 520.0)]);

    let while_held = status_bar(&mut desk, "drag-border-stacked-held");
    desk.lets_go((700.0, 520.0));

    // Then
    // The daemon has not told the new size yet.
    let after = status_bar(&mut desk, "drag-border-stacked-after");
    assert_eq!((shares(&desk)[0] > 600, before == while_held, before == after), (true, true, true));
}

#[test]
fn given_held_border_when_the_application_ends_then_it_is_kept_where_it_was_seen() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-quit");
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (816.0, 400.0)]);

    // When
    desk.cx.update(|cx| cx.shutdown());

    // Then
    assert!(desk.daemon.asked(|request| saves_shares(request, &[600, 400])));
}

#[test]
fn given_held_border_when_something_was_between_its_sides_for_a_while_then_it_is_held_no_more() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-between");
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (816.0, 400.0)]);

    // When
    desk.store.update(&mut desk.cx, |store, cx| {
        store.change_layout(
            |layout| {
                layout.focus = layout.groups()[0].id;
                layout.split(Edge::Right, Content::Agents);
            },
            cx,
        );
    });
    desk.cx.run_until_parked();
    desk.store.update(&mut desk.cx, |store, cx| {
        store.change_layout(
            |layout| {
                let between = layout.find(&Content::Agents).unwrap();
                layout.close(between);
            },
            cx,
        );
    });
    desk.cx.run_until_parked();
    let before = shares(&desk);
    desk.lets_go((900.0, 400.0));

    // Then
    assert_eq!((before.len(), shown_shares(&desk), shares(&desk)), (2, before.clone(), before));
}

/// The window still shows the layout from before.
#[test]
fn given_border_that_is_gone_when_pressing_where_it_was_drawn_then_the_one_in_its_place_stays() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-gone");
    desk.store.update(&mut desk.cx, |store, _| {
        let layout = store.ui.layouts.get_mut(&WorkspaceId::new("ws_2")).unwrap();
        let first = layout.tabs().next().unwrap().id;
        layout.split(Edge::Right, Content::Agents);
        layout.close(first);
    });

    // When
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (816.0, 400.0)]);
    desk.lets_go((816.0, 400.0));

    // Then
    assert_eq!(shares(&desk), [250, 250]);
}

/// The window still shows two of them.
#[test]
fn given_last_terminal_when_pressing_where_a_border_was_drawn_then_its_program_is_told_the_new_size() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.drag((330.0, 49.0), (1150.0, 400.0), "drag-border-last");
    let before = *desk.daemon.sizes("se_1").last().unwrap();
    desk.store.update(&mut desk.cx, |store, _| {
        let layout = store.ui.layouts.get_mut(&WorkspaceId::new("ws_2")).unwrap();
        let first = layout.tabs().next().unwrap().id;
        layout.close(first);
    });

    // When
    desk.drags_between_two_pictures((727.0, 400.0), &[(750.0, 400.0), (816.0, 400.0)]);
    desk.shell().update(&mut desk.cx, |_, cx| cx.notify());
    desk.settle();
    desk.lets_go((816.0, 400.0));
    desk.settle();

    // Then
    let after = desk.daemon.sizes("se_1");
    assert!(after.last().is_some_and(|after| after.cols > before.cols), "{before:?} {after:?}");
}

/// Its ground is lower than the row, but nothing may go past it.
#[rstest]
#[case::middle(49.0)]
#[case::above_its_ground(35.5)]
#[case::below_its_ground(62.5)]
fn given_two_tabs_when_dropping_the_second_anywhere_on_the_first_then_it_comes_before_it(#[case] y: f32) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.drag((540.0, 49.0), (330.0, y), "drag-tab-onto-tab");

    // Then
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
    let (shell, window) = (desk.shell(), desk.window.into());

    // When
    desk.cx
        .update_window(window, |_, window, cx| shell.update(cx, |shell, cx| shell.answer_news("ag_2", window, cx)))
        .unwrap();
    desk.cx.run_until_parked();

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert!(desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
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
    let kinds = json!(["claude", "codex", "grok", "pi", "gemini", "opencode", "copilot"]);
    let kinds: Vec<AgentKind> = serde_json::from_value(kinds).unwrap();
    desk.answers(move |request| {
        matches!(request, Request::InstalledAgents | Request::InstalledAgentsIn { .. })
            .then(|| Ok(Reply::Installed(kinds.clone())))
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

fn chooses(request: &Request, wanted: impl Fn(&Settings) -> bool) -> bool {
    matches!(request, Request::ChangeSettings { to, .. } if wanted(to))
}

fn wears(desk: &Desk) -> TerminalLook {
    desk.store.read_with(&desk.cx, |store, _| store.settings.terminal.clone())
}

/// The color of the terminal that is shown, beside its text.
fn ground(desk: &mut Desk, name: &str) -> [u8; 3] {
    let picture = shot(&mut desk.cx, desk.window.into(), name);
    let [red, green, blue, _] = picture.get_pixel(1400, 1300).0;
    [red, green, blue]
}

#[test]
fn given_dialog_for_the_look_when_choosing_a_ground_then_the_terminal_has_it_at_once_and_undo_brings_the_old_back() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.does(kw_gui::shell::ChangeLook);
    let before = ground(&mut desk, "look");

    // When
    desk.click(MouseButton::Left, 832.0, 242.0);
    let changed = ground(&mut desk, "look-changed");
    let look = wears(&desk);
    desk.click(MouseButton::Left, 800.0, 301.0);
    desk.press("cmd-a", "ctrl-a");
    desk.write("#0d1b2a");
    let typed = ground(&mut desk, "look-typed");
    desk.pass(2_000);

    // Then
    assert_eq!((before, typed), ([23, 22, 20], [13, 27, 42]));
    assert_eq!(look.background, Some(changed));
    desk.asked("the look", |request| chooses(request, |settings| settings.terminal.background == Some([13, 27, 42])));
}

#[test]
fn given_terminal_when_pressing_the_keys_for_the_size_then_its_letters_change_and_the_choice_is_kept() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("cmd-=", "ctrl-=");
    desk.press("cmd-=", "ctrl-=");
    desk.press("cmd--", "ctrl--");
    let larger = wears(&desk).larger;
    desk.pass(2_000);
    desk.press("cmd-0", "ctrl-0");

    // Then
    assert_eq!((larger, wears(&desk).larger), (1, 0));
    desk.asked("the look", |request| chooses(request, |settings| settings.terminal.larger == 1));
}

/// In pixels, of the text that everything else is measured by.
fn text_height(desk: &mut Desk) -> f32 {
    desk.settle();
    let size = desk.window.update(&mut desk.cx, |_, window, _| window.rem_size());
    f32::from(size.unwrap())
}

#[test]
fn given_window_when_making_its_text_larger_and_usual_again_then_the_terminal_stays_as_it_is() {
    // Given
    let mut desk = desk(Ui { side: Some(Side::Changes), ..selected("ws_2") }, busy());
    desk.opened("se_1");

    // When
    desk.does(LargerText);
    desk.does(LargerText);
    let larger = text_height(&mut desk);
    desk.pass(2_000);
    desk.asked("the size", |request| chooses(request, |settings| settings.text == Some(130)));
    shot(&mut desk.cx, desk.window.into(), "text-larger");
    desk.does(UsualText);
    let usual = text_height(&mut desk);

    // Then
    assert_eq!([larger, usual].map(|size| format!("{size:.1}")), ["16.9", "13.0"]);
    assert_eq!(wears(&desk), TerminalLook::default());
}

#[test]
fn given_size_of_the_text_from_the_last_time_when_opening_the_window_then_it_has_that_size() {
    // Given
    let ui = Ui { side: Some(Side::Files), ..selected("ws_2") };
    let settings = Settings { text: Some(175), ..Settings::default() };

    // When
    let mut desk = desk(ui, chosen(settings, busy()));
    desk.opened("se_1");
    let size = text_height(&mut desk);

    // Then
    shot(&mut desk.cx, desk.window.into(), "text-largest");
    assert_eq!(format!("{size:.2}"), "22.75");
}

#[test]
fn given_largest_letters_when_making_them_larger_then_they_stay() {
    // Given
    let look = TerminalLook { larger: 40, ..TerminalLook::default() };
    let mut desk = desk(selected("ws_2"), chosen(Settings { terminal: look, ..Settings::default() }, busy()));
    desk.opened("se_1");

    // When
    desk.press("cmd-=", "ctrl-=");

    // Then
    assert_eq!(wears(&desk).larger, 40);
}

#[test]
fn given_ground_that_was_chosen_when_choosing_a_theme_then_the_ground_is_that_of_the_theme() {
    // Given
    let themes = tempfile::tempdir().unwrap();
    std::fs::write(themes.path().join("Seaweed"), "background = 102030\n").unwrap();
    let look = TerminalLook { background: Some([1, 2, 3]), ..TerminalLook::default() };
    let mut desk = desk(selected("ws_2"), chosen(Settings { terminal: look, ..Settings::default() }, busy()));
    desk.opened("se_1");
    let places = Places { themes: vec![themes.path().to_path_buf()], ..Places::default() };
    let shell = desk.shell();
    shell.update(&mut desk.cx, |shell, cx| shell.follow_ghostty(places, cx));
    desk.does(kw_gui::shell::ChangeLook);
    desk.settle();

    // When
    desk.click(MouseButton::Left, 800.0, 439.0);
    desk.write("sea");
    shot(&mut desk.cx, desk.window.into(), "look-theme");
    desk.click(MouseButton::Left, 680.0, 475.0);

    // Then
    let look = wears(&desk);
    assert_eq!((look.theme.as_deref(), look.background), (Some("Seaweed"), None));
    assert_eq!(ground(&mut desk, "look-theme-chosen"), [16, 32, 48]);
}

fn nothing_yet() -> Value {
    json!({"projects": [], "workspaces": [], "archives": [], "sessions": [], "agents": []})
}

/// Claude Code and Codex are installed. The folder that is added is in no repository unless it is called `shop`.
fn newcomer(ui: Ui, value: Value) -> Desk {
    let project: Project = serde_json::from_value(busy()["projects"][0].clone()).unwrap();
    let new: Session = serde_json::from_value(session("se_9", "ws_1", "/code/shop", "claude")).unwrap();
    desk_with(ui, value, move |request| match request {
        Request::InstalledAgents | Request::InstalledAgentsIn { .. } => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude, AgentKind::Codex])))
        }
        Request::AddProject { path, as_folder: false, .. } if !path.ends_with("shop") => {
            Some(Err(Failure::new(FailureKind::Invalid, "not in a git repository")))
        }
        Request::AddProject { .. } => Some(Ok(Reply::Project(Box::new(project.clone())))),
        Request::SuggestCheck { .. } => Some(Ok(Reply::Suggestion(Some("cargo test".to_owned())))),
        Request::StartAgent(_) | Request::CreateSession(_) => Some(Ok(Reply::Session(new.clone()))),
        _ => None,
    })
}

fn steps(desk: &Desk) -> FirstSteps {
    desk.store.read_with(&desk.cx, |store, _| store.ui.first_steps)
}

#[test]
fn given_new_user_when_answering_all_questions_then_the_first_project_opens_with_their_agent() {
    // Given
    let mut desk = newcomer(Ui::default(), nothing_yet());
    desk.is_asked();
    shot(&mut desk.cx, desk.window.into(), "welcome");

    // When
    desk.press("enter", "enter");
    shot(&mut desk.cx, desk.window.into(), "welcome-agent");
    desk.press("enter", "enter");
    shot(&mut desk.cx, desk.window.into(), "welcome-look");
    desk.press("enter", "enter");
    shot(&mut desk.cx, desk.window.into(), "welcome-project");
    let done = steps(&desk);
    desk.adds_first("/code/shop");
    desk.asked("the project", |request| matches!(request, Request::AddProject { .. }));
    desk.states.send(state(with_nothing_open())).unwrap();
    desk.asked("a command", |request| matches!(request, Request::SuggestCheck { .. }));
    desk.pass(600);
    shot(&mut desk.cx, desk.window.into(), "welcome-tests");
    let before = desk.daemon.asked(|request| matches!(request, Request::StartAgent(_) | Request::SetCheck(_)));
    desk.press("enter", "enter");

    // Then
    desk.asked("the tests", |request| *request == Request::SetCheck(tests_of_shop("cargo test")));
    desk.asked("the agent", |request| starts_agent(request, AgentKind::Claude, "ws_1"));
    assert_eq!((done, steps(&desk).are_over, before), (FirstSteps { done: 2, are_over: false }, true, false));
    // It begins once the answers of the daemon are there.
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the tour", |cx| shell.read_with(cx, |shell, cx| shell.tour_words(cx).is_some()));
    assert_eq!(stop(&desk), Some("Your projects and agents"));
}

fn with_nothing_open() -> Value {
    let mut known = busy();
    known["agents"] = json!([]);
    known["sessions"] = json!([]);
    known
}

fn tests_of_shop(command: &str) -> CheckPlan {
    let (project, command) = (ProjectId::new("pr_1"), command.to_owned());
    CheckPlan { project, command, setup: None, is_automatic: true, swaps: false, minutes: 30 }
}

/// Somebody new who has just added their first project.
fn asked_about_tests() -> Desk {
    let ui = Ui { first_steps: FirstSteps { done: 2, are_over: false }, ..Ui::default() };
    let mut desk = newcomer(ui, nothing_yet());
    desk.is_asked();
    desk.adds_first("/code/shop");
    desk.asked("a command", |request| matches!(request, Request::SuggestCheck { .. }));
    desk.states.send(state(with_nothing_open())).unwrap();
    desk.settle();
    desk
}

fn sets_tests(request: &Request) -> bool {
    matches!(request, Request::SetCheck(_))
}

#[test]
fn given_question_about_tests_when_an_enter_comes_right_after_the_folder_then_it_is_no_consent() {
    // Given
    let mut desk = asked_about_tests();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert!(!desk.daemon.asked(sets_tests));
    assert!(desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_question_about_tests_when_saying_no_then_nothing_runs_and_the_project_opens_and_it_is_not_asked_again() {
    // Given
    let mut desk = asked_about_tests();

    // When
    desk.click(MouseButton::Left, NOT_NOW.0, NOT_NOW.1);
    desk.asked("a terminal", |request| matches!(request, Request::CreateSession(_)));
    desk.pass(1000);
    shot(&mut desk.cx, desk.window.into(), "welcome-tests-no");

    // Then
    let answered = [(ProjectId::new("pr_1"), TestsQuestion::Answered)].into();
    desk.asked("the look", |request| looks(request, |ui| ui.tests_questions == answered));
    assert!(!desk.daemon.asked(sets_tests));
}

const NOT_NOW: (f32, f32) = (307.0, 478.0);

#[test]
fn given_new_user_when_going_on_from_the_welcome_then_nothing_has_been_chosen_for_them_yet() {
    // Given
    let mut desk = newcomer(Ui::default(), nothing_yet());
    desk.is_asked();

    // When
    desk.press("enter", "enter");

    // Then
    let chosen = desk.store.read_with(&desk.cx, |store, _| store.settings.starts_with);
    assert_eq!((chosen, steps(&desk)), (None, FirstSteps::default()));
    assert!(desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_folder_outside_of_a_repository_when_adding_it_first_then_it_is_offered_as_a_plain_folder() {
    // Given
    let ui = Ui { first_steps: FirstSteps { done: 2, are_over: false }, ..Ui::default() };
    let mut desk = newcomer(ui, nothing_yet());
    desk.is_asked();

    // When
    desk.adds_first("/code/letters");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "welcome-plain");

    // Then
    let is_open = desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking());
    assert_eq!((is_open, steps(&desk).are_over), (true, false));
}

#[rstest]
#[case::in_no_repository(FailureKind::Invalid, true)]
#[case::something_else(FailureKind::Unavailable, false)]
fn given_first_project_that_fails_when_clicking_below_the_reason_then_only_one_without_git_is_added_as_a_folder(
    #[case] kind: FailureKind,
    #[case] expected: bool,
) {
    // Given
    let ui = Ui { first_steps: FirstSteps { done: 2, are_over: false }, ..Ui::default() };
    let mut desk = newcomer(ui, nothing_yet());
    desk.is_asked();
    // As long as the reason for a plain folder, so that a button would be at the same place.
    let reason = "The daemon could not read what is in this folder, because the disk that it is on does not answer any more, and will not for a while.";
    desk.answers(move |request| {
        let is_first = matches!(request, Request::AddProject { as_folder: false, .. });
        is_first.then(|| Err(Failure::new(kind, reason)))
    });
    desk.adds_first("/code/letters");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), &format!("welcome-failed-{expected}"));

    // When
    desk.click(MouseButton::Left, 350.0, 350.0);
    desk.settle();

    // Then
    let is_added = desk.daemon.asked(|request| matches!(request, Request::AddProject { as_folder: true, .. }));
    assert_eq!(is_added, expected);
}

#[test]
fn given_last_question_when_a_project_came_from_elsewhere_then_going_on_ends_the_questions() {
    // Given
    let ui = Ui { first_steps: FirstSteps { done: 2, are_over: false }, ..Ui::default() };
    let mut desk = newcomer(ui, nothing_yet());
    desk.is_asked();
    desk.learns(busy());

    // When
    desk.press("enter", "enter");

    // Then
    assert!(steps(&desk).are_over);
    assert!(!desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_first_questions_when_pressing_escape_then_they_are_left_only_after_another_question() {
    // Given
    let mut desk = newcomer(Ui::default(), nothing_yet());
    desk.is_asked();

    // When
    desk.press("escape", "escape");
    shot(&mut desk.cx, desk.window.into(), "welcome-leaving");
    let is_open = desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking());
    desk.press("enter", "enter");

    // Then
    assert!(is_open);
    assert_eq!(steps(&desk), FirstSteps::default());
}

fn stop(desk: &Desk) -> Option<&'static str> {
    desk.shell().read_with(&desk.cx, |shell, cx| shell.tour_words(cx)).map(|(title, _)| title)
}

/// Draws the card that is shown, and goes on to the next one. Returns what it said.
fn step(desk: &mut Desk, name: &str) -> (&'static str, String) {
    shot(&mut desk.cx, desk.window.into(), &format!("tour-{name}"));
    let words = desk.shell().read_with(&desk.cx, |shell, cx| shell.tour_words(cx));
    desk.press("enter", "enter");
    words.unwrap_or_default()
}

/// The same key again and again, as the system tells it while the user holds it.
fn hold(desk: &mut Desk, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    let event = KeyDownEvent { keystroke, is_held: true, prefer_character_input: false };
    let window = desk.window.into();
    desk.cx.update_window(window, |_, window, cx| window.dispatch_event(PlatformInput::KeyDown(event), cx)).unwrap();
    desk.cx.run_until_parked();
}

/// Somebody new, whose first project has just come with a terminal in it.
fn beginner(ui: Ui) -> Desk {
    let first_steps = FirstSteps { done: 3, are_over: true };
    let mut desk = desk(Ui { first_steps, ..ui }, nothing_yet());
    desk.settle();
    desk.learns(busy());
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.opened("se_1");
    desk.settle();
    desk
}

#[test]
fn given_first_project_when_its_terminal_opens_then_every_part_of_the_window_is_explained_once() {
    // Given
    let mut desk = beginner(Ui::default());

    // When
    let seen = [
        step(&mut desk, "projects").0,
        step(&mut desk, "agent").0,
        step(&mut desk, "more").0,
        step(&mut desk, "views").0,
        step(&mut desk, "panel").0,
        step(&mut desk, "away").0,
        step(&mut desk, "tabs").0,
        step(&mut desk, "status").0,
    ];
    desk.write("ls");

    // Then
    let expected = [
        "Your projects and agents",
        "Start an agent",
        "Make a worktree or a terminal",
        "See all of it at once",
        "Files and changes",
        "While you were away",
        "Work side by side",
        "What is left of your plans",
    ];
    assert_eq!(seen, expected);
    assert!(!desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
    assert_eq!(desk.daemon.typed("se_1"), "ls");
    assert!(desk.store.read_with(&desk.cx, |store, _| store.ui.is_shown_around));
}

#[test]
fn given_tour_when_going_back_and_leaving_it_then_the_terminal_has_the_keys() {
    // Given
    let mut desk = beginner(Ui::default());

    // When
    desk.press("right", "right");
    desk.press("right", "right");
    desk.press("left", "left");
    let back = stop(&desk);
    desk.press("escape", "escape");
    desk.write("ls");

    // Then
    assert_eq!((back, stop(&desk)), (Some("Start an agent"), None));
    assert_eq!(desk.daemon.typed("se_1"), "ls");
}

#[rstest]
#[case::next(587.0, Some("Start an agent"))]
#[case::skip(525.0, None)]
#[case::beside_the_card(900.0, Some("Your projects and agents"))]
fn given_tour_when_clicking_then_only_its_buttons_do_something(#[case] x: f32, #[case] expected: Option<&str>) {
    // Given
    let mut desk = beginner(Ui::default());

    // When
    // First on the button for an agent, below the tour.
    desk.click(MouseButton::Left, 710.0, 17.0);
    desk.click(MouseButton::Left, x, 450.0);

    // Then
    assert_eq!(stop(&desk), expected);
}

#[test]
fn given_small_window_with_large_letters_when_shown_around_then_the_buttons_are_still_there() {
    // Given
    let ui = Ui { is_shown_around: true, ..selected("ws_2") };
    let mut desk = desk_of((640.0, 400.0), ui, busy(), |_| None);
    desk.opened("se_1");
    desk.chooses(|settings| settings.text = Some(175));

    // When
    desk.does(ShowAround);
    desk.settle();
    // To the one with the longest text.
    desk.press("right", "right");
    desk.press("right", "right");
    shot(&mut desk.cx, desk.window.into(), "tour-small");
    desk.click(MouseButton::Left, 550.0, 345.0);

    // Then
    assert_eq!(stop(&desk), Some("Files and changes"));
}

#[test]
fn given_open_dialog_when_the_first_terminal_comes_then_the_tour_waits_until_it_is_closed() {
    // Given
    let first_steps = FirstSteps { done: 3, are_over: true };
    let mut desk = desk(Ui { first_steps, ..Ui::default() }, nothing_yet());
    desk.settle();
    desk.does(ShowKeys);

    // When
    desk.learns(busy());
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();
    let behind = stop(&desk);
    desk.press("escape", "escape");
    desk.settle();

    // Then
    assert_eq!((behind, stop(&desk)), (None, Some("Your projects and agents")));
}

#[test]
fn given_open_list_of_commands_when_the_first_terminal_comes_then_the_chosen_command_goes_before_the_tour() {
    // Given
    let first_steps = FirstSteps { done: 3, are_over: true };
    let mut desk = desk(Ui { first_steps, ..Ui::default() }, nothing_yet());
    desk.settle();
    desk.press("cmd-k", "ctrl-shift-k");
    desk.learns(busy());
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();

    // When
    desk.write("sidebar");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    // Without the sidebar it begins with the next card.
    assert_eq!(stop(&desk), Some("Start an agent"));
}

#[test]
fn given_folder_without_git_when_shown_around_then_nothing_is_said_about_worktrees_or_commits() {
    // Given
    let mut value = busy();
    value["projects"][0]["kind"] = json!("folder");
    let mut desk = desk(Ui { is_shown_around: true, ..selected("ws_2") }, value);
    desk.opened("se_1");

    // When
    desk.does(ShowAround);
    desk.settle();
    let words = [
        step(&mut desk, "plain-projects").1,
        step(&mut desk, "plain-agent").1,
        step(&mut desk, "plain-more").1,
        step(&mut desk, "plain-views").1,
        step(&mut desk, "plain-panel").1,
        step(&mut desk, "plain-tabs").1,
        step(&mut desk, "plain-status").1,
    ]
    .join(" ");

    // Then
    assert!(words.contains("Agents shows who works on what"), "{words}");
    assert!(!words.contains("worktree") && !words.contains("branch") && !words.contains("commit"), "{words}");
}

#[test]
fn given_tour_when_a_key_is_held_then_it_does_not_run_through_all_of_it() {
    // Given
    let mut desk = beginner(Ui::default());

    // When
    desk.press("enter", "enter");
    hold(&mut desk, "enter");
    hold(&mut desk, "enter");

    // Then
    assert_eq!(stop(&desk), Some("Start an agent"));
}

#[test]
fn given_window_without_a_project_when_asking_to_be_shown_around_then_it_comes_again_with_the_first_one() {
    // Given
    let first_steps = FirstSteps { done: 3, are_over: true };
    let mut desk = desk(Ui { first_steps, ..Ui::default() }, nothing_yet());
    desk.settle();

    // When
    desk.does(ShowAround);
    desk.settle();
    desk.press("escape", "escape");
    let between = stop(&desk);
    desk.learns(busy());
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();

    // Then
    assert_eq!((between, stop(&desk)), (None, Some("Your projects and agents")));
}

#[test]
fn given_sidebar_over_the_content_when_going_on_from_it_then_it_does_not_cover_the_next_part() {
    // Given
    let ui = Ui { is_shown_around: true, sidebar_width: Some(420), ..selected("ws_2") };
    let mut desk = desk_of((640.0, 480.0), ui, busy(), |_| None);
    desk.opened("se_1");
    desk.does(ToggleSidebar);

    // When
    desk.does(ShowAround);
    desk.settle();
    let first = step(&mut desk, "over").0;
    desk.settle();
    let count = desk.shell().read_with(&desk.cx, |shell, _| shell.tour_count());
    shot(&mut desk.cx, desk.window.into(), "tour-over-next");
    desk.press("left", "left");

    // Then
    assert_eq!((first, stop(&desk)), ("Your projects and agents", Some("Start an agent")));
    // The sidebar is not there any more.
    assert_eq!(count, Some((1, 7)));
}

#[test]
fn given_closed_sidebar_when_asking_to_be_shown_around_then_it_begins_with_what_is_there() {
    // Given
    let mut desk = desk(Ui { is_shown_around: true, ..selected("ws_2") }, busy());
    desk.opened("se_1");
    desk.does(ToggleSidebar);

    // When
    desk.does(ShowAround);
    desk.settle();

    // Then
    assert_eq!(stop(&desk), Some("Start an agent"));
}

#[test]
fn given_user_who_was_shown_around_when_a_first_project_comes_then_nothing_is_explained_again() {
    // Given
    let ui = Ui { is_shown_around: true, ..Ui::default() };

    // When
    let desk = beginner(ui);

    // Then
    assert_eq!(stop(&desk), None);
}

#[test]
fn given_user_with_projects_when_the_daemon_comes_late_then_nothing_is_explained() {
    // Given
    let reply = |request: &Request| matches!(request, Request::Ui).then(|| Ok(Reply::Ui(Box::new(selected("ws_2")))));
    let kept = Rc::new(RefCell::new(None));
    let own = kept.clone();
    let mut desk = opening(reply, busy(), move |daemon| *own.borrow_mut() = daemon.states.lock().unwrap().take());
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the loss", |cx| {
        store.read_with(cx, |store, _| matches!(store.connection, Connection::Lost(_)))
    });

    // When
    *desk.daemon.states.lock().unwrap() = kept.take();
    desk.opened("se_1");

    // Then
    assert_eq!(stop(&desk), None);
}

#[test]
fn given_user_with_projects_when_the_window_opens_then_nothing_is_explained() {
    // Given
    let ui = selected("ws_2");

    // When
    let mut desk = desk(ui, busy());
    desk.opened("se_1");

    // Then
    assert_eq!(stop(&desk), None);
}

#[rstest]
#[case::has_projects(Ui::default(), busy())]
#[case::has_answered(Ui { first_steps: FirstSteps { done: 3, are_over: true }, ..Ui::default() }, nothing_yet())]
fn given_user_who_knows_their_way_when_the_window_opens_then_nothing_is_asked(#[case] ui: Ui, #[case] value: Value) {
    // Given

    // When
    let mut desk = newcomer(ui, value);
    desk.settle();

    // Then
    assert!(!desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_terminal_when_looking_for_text_then_a_bar_opens_and_escape_gives_the_keys_back() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.press("cmd-f", "ctrl-shift-f");
    desk.write("redirect");
    desk.press("enter", "enter");
    let picture = shot(&mut desk.cx, desk.window.into(), "terminal-find");
    desk.press("escape", "escape");
    desk.write("ls");

    // Then
    // The match on the third line has the color of the one that is chosen.
    let color = picture.get_pixel(880, 235).0;
    assert!(color[0] > 140 && color[1] < 120 && color[2] < 60, "{color:?}");
    assert_eq!(desk.daemon.typed("se_1"), "ls");
}

/// A workspace in a real folder, with a terminal in `packages/web` that names a file.
fn desk_in(folder: &Path) -> Desk {
    let path = folder.to_str().unwrap();
    let mut value = busy();
    value["workspaces"][1]["path"] = json!(path);
    value["sessions"][0]["cwd"] = json!(format!("{path}/packages/web"));
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");
    desk
}

fn follows(desk: &mut Desk, path: &str, line: Option<u32>) {
    let shell = desk.shell();
    let target = Target::File { path: path.into(), line, column: None };
    desk.cx
        .update_window(desk.window.into(), |_, window, cx| {
            shell.update(cx, |shell, cx| shell.open_target(&SessionId::new("se_1"), &target, window, cx));
        })
        .unwrap();
}

#[rstest]
#[case::from_the_folder_of_the_terminal("src/app.ts", "file packages/web/src/app.ts")]
#[case::from_the_root("docs/a.md", "file docs/a.md")]
#[case::of_a_diff("b/docs/a.md", "file docs/a.md")]
#[case::of_a_diff_when_both_have_one("b/package.json", "file package.json")]
#[case::when_both_have_one("package.json", "file packages/web/package.json")]
fn given_file_named_in_a_terminal_when_following_it_then_it_opens_from_where_it_is(
    #[case] path: &str,
    #[case] expected: &str,
) {
    // Given
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("packages/web/src")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("packages/web/src/app.ts"), "a\nb\n").unwrap();
    std::fs::write(root.join("docs/a.md"), "a\n").unwrap();
    std::fs::write(root.join("package.json"), "{}\n").unwrap();
    std::fs::write(root.join("packages/web/package.json"), "{}\n").unwrap();
    let mut desk = desk_in(&root);

    // When
    follows(&mut desk, path, Some(2));
    let (store, wanted) = (desk.store.clone(), expected.to_owned());
    let is_file = |tab: &Tab| matches!(tab.content, Content::File(_));
    wait_for(&mut desk.cx, "the file", |cx| {
        store.read_with(cx, |store, _| store.layout().unwrap().tabs().any(is_file))
    });

    // Then
    assert!(desk.tabs().contains(&wanted), "{:?}", desk.tabs());
}

#[test]
fn given_file_outside_of_the_workspace_when_following_it_then_it_is_told_and_not_opened() {
    // Given
    let (folder, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(other.path().join("secret"), "x").unwrap();
    let mut desk = desk_in(&folder.path().canonicalize().unwrap());

    // When
    follows(&mut desk, other.path().join("secret").to_str().unwrap(), None);
    let shell = desk.shell();
    wait_for(&mut desk.cx, "a message", |cx| shell.read_with(cx, |shell, _| shell.trouble().is_some()));

    // Then
    assert!(!desk.tabs().iter().any(|tab| tab.starts_with("file")), "{:?}", desk.tabs());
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

fn has_rung(desk: &Desk, session: &str) -> bool {
    desk.shell().read_with(&desk.cx, |shell, _| shell.has_rung(&SessionId::new(session)))
}

#[test]
fn given_terminal_behind_another_when_it_rings_then_its_tab_has_a_bell_until_somebody_looks() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.is_live("se_1");
    desk.press("ctrl-tab", "ctrl-tab");
    desk.is_live("se_2");

    // When
    desk.daemon.print("se_1", Output::Bytes(b"\x07".to_vec()));
    desk.daemon.print("se_2", Output::Bytes(b"\x07".to_vec()));
    desk.settle();
    let behind = [has_rung(&desk, "se_1"), has_rung(&desk, "se_2")];
    shot(&mut desk.cx, desk.window.into(), "bell");
    desk.press("ctrl-tab", "ctrl-tab");
    desk.settle();

    // Then
    assert_eq!(behind, [true, false]);
    assert!(!has_rung(&desk, "se_1"));
}

#[rstest]
#[case::usual("", "")]
#[case::follows_the_mouse("\u{1b}[?1000h\u{1b}[?1006h", "x")]
fn given_program_when_right_clicking_then_a_menu_opens_unless_the_program_gets_the_mouse(
    #[case] output: &str,
    #[case] expected: &str,
) {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.daemon.print("se_1", Output::Bytes(output.as_bytes().to_vec()));
    desk.settle();

    // When
    desk.click(MouseButton::Right, 700.0, 300.0);
    // An open menu has the keyboard.
    desk.write("x");

    // Then
    let typed = desk.daemon.typed("se_1");
    assert_eq!(typed.contains("\u{1b}[<2;"), !expected.is_empty(), "{typed:?}");
    assert_eq!(&typed[typed.len() - expected.len()..], expected);
    assert_eq!(typed.is_empty(), expected.is_empty());
}

/// The mark of the agent that works, and the row of the one that waits. Both in points.
fn part(desk: &mut Desk, [x, y, width, height]: [u32; 4], name: &str) -> image::RgbaImage {
    let picture = shot(&mut desk.cx, desk.window.into(), name);
    image::imageops::crop_imm(&picture, 2 * x, 2 * y, 2 * width, 2 * height).to_image()
}

/// Where the rows of names in the sidebar are, from the top, in points.
fn sidebar_rows(picture: &image::RgbaImage) -> Vec<(f32, f32)> {
    let (width, height) = picture.dimensions();
    let differs = |[x, y]: [u32; 2]| {
        let ink = picture.get_pixel(x, y).0;
        let ground = picture.get_pixel(8, y).0;
        (0..3).map(|at| i32::from(ink[at]) - i32::from(ground[at])).map(i32::abs).sum::<i32>() > 70
    };
    let has_ink = |y: u32| (16..460.min(width)).step_by(2).any(|x| differs([x, y]));
    let mut rows: Vec<(u32, u32)> = Vec::new();
    for y in 60..height - 100 {
        if !has_ink(y) {
            continue;
        }
        match rows.last_mut() {
            Some((_, end)) if y - *end <= 4 => *end = y,
            _ => rows.push((y, y)),
        }
    }
    rows.into_iter().map(|(from, to)| (from as f32 / 2.0, to as f32 / 2.0)).collect()
}

#[test]
fn given_sidebar_with_two_projects_when_drawn_then_projects_stand_further_apart_than_rows_inside_one() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    let picture = shot(&mut desk.cx, desk.window.into(), "sidebar-rhythm");
    let rows = sidebar_rows(&picture);

    // Then
    assert_eq!(rows.len(), 9, "{rows:?}");
    let gaps: Vec<f32> = rows.windows(2).map(|pair| pair[1].0 - pair[0].1).collect();
    let between_projects = gaps[5];
    let inside: Vec<f32> = gaps.iter().enumerate().filter(|(at, _)| *at != 5).map(|(_, gap)| *gap).collect();
    let largest_inside = inside.iter().copied().fold(0.0_f32, f32::max);
    assert!(between_projects > largest_inside + 10.0, "{rows:?} {gaps:?}");
}

#[test]
fn given_sidebar_with_named_groups_when_drawn_then_room_stands_above_the_group_header() {
    // Given
    let mut value = busy();
    value["projects"][0]["group"] = json!("Work");
    value["projects"][1]["group"] = json!("Play");
    let ui = Ui { groups: vec!["Work".to_owned(), "Play".to_owned()], ..selected("ws_2") };
    let mut desk = desk(ui, value);
    desk.opened("se_1");

    // When
    let picture = shot(&mut desk.cx, desk.window.into(), "sidebar-groups");
    let rows = sidebar_rows(&picture);
    let gaps: Vec<f32> = rows.windows(2).map(|pair| pair[1].0 - pair[0].1).collect();
    // Then
    assert_eq!(rows.len(), 11, "{rows:?}");
    assert!(gaps[6] >= 30.0, "{rows:?} {gaps:?}");
}

fn with_archive_and_no_project() -> Value {
    let mut value = busy();
    value["sessions"][2]["workspace"] = Value::Null;
    value["agents"][1]["workspace"] = Value::Null;
    let workspace = value["workspaces"][0].clone();
    value["archives"] = json!([{
        "id": "ar_1", "repo": "/code/shop", "workspace": workspace,
        "snapshot": {"head": "a".repeat(40), "index": "b".repeat(40), "work": "c".repeat(40)},
        "archived_at": now(), "kept": false,
    }]);
    value
}

#[test]
fn given_sidebar_with_no_project_and_archives_when_drawn_then_both_headings_have_room() {
    // Given
    let mut desk = desk(selected("ws_2"), with_archive_and_no_project());
    desk.opened("se_1");

    // When
    let picture = shot(&mut desk.cx, desk.window.into(), "sidebar-headings");
    let rows = sidebar_rows(&picture);
    let gaps: Vec<f32> = rows.windows(2).map(|pair| pair[1].0 - pair[0].1).collect();
    // Then
    assert_eq!(rows.len(), 11, "{rows:?}");
    assert!(gaps[7] >= 30.0, "{rows:?} {gaps:?}");
    assert!(gaps[9] >= 27.5, "{rows:?} {gaps:?}");
}

fn active_terminal(desk: &Desk) -> String {
    desk.store.read_with(&desk.cx, |store, _| {
        match store.layout().and_then(|layout| layout.current()).map(|tab| &tab.content) {
            Some(Content::Terminal(session)) => session.to_string(),
            _ => String::new(),
        }
    })
}

#[test]
fn given_sidebar_rows_when_clicking_on_their_first_and_last_point_then_the_worktree_and_agent_still_open() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.does(kw_gui::shell::SelectTab(1));
    desk.settle();
    let before = active_terminal(&desk);

    // When
    desk.click(MouseButton::Left, 90.0, 141.0);
    let agent_first = (desk.selected(), active_terminal(&desk));
    desk.does(kw_gui::shell::SelectTab(1));
    desk.settle();
    desk.click(MouseButton::Left, 90.0, 168.0);
    let agent_last = (desk.selected(), active_terminal(&desk));
    desk.click(MouseButton::Left, 90.0, 81.0);
    let worktree_first = desk.selected();
    desk.click(MouseButton::Left, 90.0, 125.0);
    let back = desk.selected();
    desk.click(MouseButton::Left, 90.0, 110.0);
    let worktree_last = desk.selected();

    // Then
    assert_eq!(before, "se_2");
    assert_eq!(agent_first, ("ws_2".to_owned(), "se_1".to_owned()));
    assert_eq!(agent_last, ("ws_2".to_owned(), "se_1".to_owned()));
    assert_eq!((worktree_first.as_str(), back.as_str(), worktree_last.as_str()), ("ws_1", "ws_2", "ws_1"));
}

#[test]
fn given_worktree_with_an_outcome_line_when_clicking_on_its_first_and_last_point_then_it_still_opens() {
    // Given
    let mut value = busy();
    value["checks"] = json!([{"workspace": "ws_1", "evidence": null, "standing": "fresh", "stage": "waiting"}]);
    let mut desk = desk(selected("ws_2"), value);

    // When
    desk.click(MouseButton::Left, 90.0, 81.0);
    let top = desk.selected();
    desk.click(MouseButton::Left, 90.0, 139.0);
    let back = desk.selected();
    desk.click(MouseButton::Left, 90.0, 124.0);
    let bottom = desk.selected();

    // Then
    assert_eq!((top.as_str(), back.as_str(), bottom.as_str()), ("ws_1", "ws_2", "ws_1"));
}

const WORKING: [u32; 4] = [35, 149, 12, 12];

/// The mark is drawn anew at each of them.
fn tick(desk: &mut Desk, times: u32) {
    for _ in 0..times {
        desk.cx.run_until_parked();
        desk.cx.advance_clock(motion::STEP);
    }
    desk.cx.run_until_parked();
}

/// Pictures of the mark of an agent: now, half a breath later, and after a whole one.
fn breaths(desk: &mut Desk) -> [image::RgbaImage; 3] {
    let now = part(desk, WORKING, "breath-in");
    tick(desk, 15);
    let half = part(desk, WORKING, "breath-out");
    tick(desk, 14);
    [now, half, part(desk, WORKING, "breath-in-again")]
}

fn moving(is_unwanted: fn() -> bool, value: Value) -> Desk {
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");
    let shell = desk.shell();
    desk.cx.update_window(desk.window.into(), |_, window, _| window.activate_window()).unwrap();
    shell.update(&mut desk.cx, |shell, cx| shell.follow_motion(is_unwanted, cx));
    desk.settle();
    desk
}

#[test]
fn given_working_agent_when_time_goes_by_then_its_mark_breathes() {
    // Given
    let mut desk = moving(|| false, busy());

    // When
    let [now, half, whole] = breaths(&mut desk);

    // Then
    assert!(now != half, "it stands still");
    assert!(now == whole, "it does not come back");
}

#[rstest]
#[case::less_motion(|| true, "working")]
#[case::nobody_works(|| false, "idle")]
fn given_nothing_that_may_move_when_time_goes_by_then_all_stands_still(
    #[case] is_unwanted: fn() -> bool,
    #[case] activity: &str,
) {
    // Given
    let mut value = busy();
    value["agents"][0]["status"]["activity"] = json!(activity);
    let mut desk = moving(is_unwanted, value);

    // When
    let [now, half, whole] = breaths(&mut desk);

    // Then
    assert!(now == half && half == whole, "something moves");
    assert!(!is_moving(&desk), "the window is drawn anew for nothing");
}

fn is_moving(desk: &Desk) -> bool {
    desk.shell().read_with(&desk.cx, |shell, _| shell.is_moving())
}

fn shine(desk: &mut Desk) -> f32 {
    desk.cx.update(|cx| Palette::get(cx).breath)
}

/// Whoever starts to work later must not begin with a faint mark.
#[test]
fn given_mark_that_has_faded_when_the_agent_stops_then_nothing_is_drawn_any_more_and_marks_are_whole() {
    // Given
    let mut desk = moving(|| false, busy());
    tick(&mut desk, 15);
    let (faded, was_moving) = (shine(&mut desk), is_moving(&desk));
    let mut value = busy();
    value["agents"][0]["status"]["activity"] = json!("idle");

    // When
    desk.learns(value);
    tick(&mut desk, 2);

    // Then
    assert!(was_moving && faded < 0.5, "{faded}");
    assert!(!is_moving(&desk));
    assert!(shine(&mut desk) >= 1.0);
}

#[test]
fn given_window_that_is_not_in_front_when_an_agent_works_then_nothing_moves() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    desk.shell().update(&mut desk.cx, |shell, cx| shell.follow_motion(|| false, cx));
    desk.settle();
    tick(&mut desk, 5);

    // Then
    assert!(!is_moving(&desk));
}

/// Letters in the color of the signal, right of where names begin and above the line of the last half hour.
fn has_word(picture: &image::RgbaImage) -> bool {
    let is_signal = |[red, green, blue, _]: [u8; 4]| red > 140 && green < 110 && blue < 80;
    picture.pixels().any(|pixel| is_signal(pixel.0))
}

/// A narrow sidebar has no room for what the ground of the row already says.
#[rstest]
#[case::narrow(180, 80, false)]
#[case::usual(280, 200, true)]
fn given_width_of_the_sidebar_when_an_agent_waits_then_its_name_goes_before_the_word_for_what(
    #[case] width: u32,
    #[case] x: u32,
    #[case] expected: bool,
) {
    // Given
    let mut desk = desk(Ui { sidebar_width: Some(width), ..selected("ws_2") }, busy());
    desk.opened("se_1");

    // When
    let end_of_row = part(&mut desk, [x, 203, width - x - 10, 18], "waits");

    // Then
    assert_eq!(has_word(&end_of_row), expected);
}

/// Its corners are covered, because what is on it is cut off only in straight lines.
#[test]
fn given_dark_terminal_when_looking_at_the_corner_of_the_sheet_then_the_terminal_does_not_reach_it() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");

    // When
    let picture = shot(&mut desk.cx, desk.window.into(), "corner");
    let [around, corner, inside] = [(557, 1300), (561, 1386), (600, 1340)].map(|(x, y)| *picture.get_pixel(x, y));

    // Then
    assert_eq!(corner, around);
    assert_ne!(corner, inside);
}

#[test]
fn given_agent_that_a_limit_has_stopped_when_it_goes_on_later_then_the_switch_for_that_is_in_the_palette() {
    // Given
    let mut value = busy();
    let at = kw_gui::store::now() + 7_500_000;
    value["comebacks"] = json!([{"agent": "ag_3", "at": at, "trouble": null}]);
    value["has_comebacks"] = json!(true);
    let mut desk = desk(selected("ws_2"), value);
    shot(&mut desk.cx, desk.window.into(), "comeback");

    // When
    desk.does(kw_gui::shell::ToggleComebacks);

    // Then
    desk.asked("it is turned off", |request| *request == Request::TurnComebacks { is_on: false });
}

#[test]
fn given_settings_changed_in_the_file_when_the_daemon_tells_then_the_window_follows_and_what_is_wrong_is_said() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    let mut value = chosen(Settings { text: Some(175), ..Settings::default() }, busy());
    value["settings"]["problems"] = json!(["line 3: nothing is called colour"]);

    // When
    desk.learns(value);
    let size = text_height(&mut desk);
    shot(&mut desk.cx, desk.window.into(), "settings-problem");

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string));
    assert_eq!(format!("{size:.2}"), "22.75");
    assert_eq!(trouble.as_deref(), Some("settings.toml: line 3: nothing is called colour"));
}

#[test]
fn given_settings_that_cannot_be_written_when_changing_one_then_it_is_as_before_and_the_reason_is_said() {
    // Given
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.answers(|request| {
        let refusal = || Failure::new(FailureKind::Unavailable, "cannot change settings.toml: line 2: no value");
        matches!(request, Request::ChangeSettings { .. }).then(|| Err(refusal()))
    });

    // When
    desk.does(LargerText);
    let size = text_height(&mut desk);

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string));
    assert_eq!(format!("{size:.1}"), "13.0");
    assert_eq!(trouble.as_deref(), Some("cannot change settings.toml: line 2: no value"));
}

/// The right button of the question below the title bar.
const ON_BY_THEMSELVES: (f32, f32) = (1095.0, 52.0);

#[test]
fn given_user_who_was_never_asked_when_a_limit_has_stopped_an_agent_then_the_window_asks_and_keeps_the_answer() {
    // Given
    let mut value = busy();
    let at = kw_gui::store::now() + 7_500_000;
    value["unasked_comebacks"] = json!([{"agent": "ag_3", "at": at, "trouble": null}]);
    let mut desk = desk(selected("ws_2"), value);
    shot(&mut desk.cx, desk.window.into(), "comeback-question");

    // When
    desk.click(MouseButton::Left, ON_BY_THEMSELVES.0, ON_BY_THEMSELVES.1);

    // Then
    desk.asked("they go on", |request| *request == Request::TurnComebacks { is_on: true });
}
