//! What the window tells after the user was away.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::sync::{Arc, Mutex};

use gpui::MouseButton;

use kw_app::api::{Failure, FailureKind, Look, Reply, Request};
use kw_core::absence::{LookedAt, Sign};
use kw_core::attendance::{Entry, Going, Reminder, Stage};
use kw_core::id::WorkspaceId;
use kw_core::layout::Content;
use kw_core::project::Millis;
use kw_core::pull_request::PullAnswer;
use kw_core::source_control::{BaseState, Digest, Scope};
use kw_core::ui::Ui;
use kw_gui::shell::{NextNews, ShowNews, ShowSettings, SplitRight, ToggleSidebar};
use kw_gui::store::{Connection, Store, now};
use rstest::rstest;
use serde_json::{Value, json};

use support::desk::{Desk, busy, desk, desk_of, desk_with, selected, state};
use support::{shot, wait_for};

const MINUTE: Millis = 60_000;

fn event(workspace: &str, subject: Value, what: Value, minutes_ago: Millis) -> Value {
    event_at(workspace, subject, what, now() - minutes_ago * MINUTE)
}

fn event_at(workspace: &str, subject: Value, what: Value, at: Millis) -> Value {
    json!({"workspace": workspace, "subject": subject, "what": what, "at": at})
}

/// An agent waits, another one is done, and a check has failed, all in the last half hour.
fn eventful() -> Value {
    let mut value = busy();
    value["projects"][0]["forge"] = json!({"host": "github.com", "owner": "acme", "repo": "shop"});
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
        event("ws_2", json!("check"), json!("check_failed"), 25),
        event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10),
    ]});
    value
}

/// The worktree "checkout" has an open pull request.
fn with_pull() -> Value {
    let mut value = busy();
    value["projects"][0]["forge"] = json!({"host": "github.com", "owner": "acme", "repo": "shop"});
    value["news"] = json!({"open_pulls": ["ws_3"]});
    value
}

fn is_about_pull(request: &Request) -> bool {
    matches!(request, Request::Look { workspace, look: Look::PullRequest } if workspace.as_str() == "ws_3")
}

/// The user has used the window the last time so many minutes ago, with this worktree in it.
fn left(minutes_ago: Millis) -> Ui {
    Ui { last_input: Some(now() - minutes_ago * MINUTE), ..selected("ws_2") }
}

/// The user comes to the window.
fn front(desk: &mut Desk) {
    note(desk, Sign::Front, 0);
}

/// Something happens so many minutes later.
fn note(desk: &mut Desk, sign: Sign, minutes: Millis) {
    desk.store.update(&mut desk.cx, |store, cx| store.note(sign, now() + minutes * MINUTE, cx));
    desk.settle();
}

fn words(desk: &Desk) -> Option<String> {
    desk.shell().read_with(&desk.cx, |shell, cx| shell.news_words(cx))
}

fn listed(desk: &Desk) -> Vec<(String, String)> {
    desk.shell().read_with(&desk.cx, |shell, cx| shell.news_listed(cx))
}

fn places(desk: &Desk) -> Vec<String> {
    listed(desk).into_iter().map(|(_, place)| place).collect()
}

/// Worktrees, and what else the daemon has heard of.
fn seen(desk: &Desk) -> Vec<String> {
    let seen = |request: &Request| match request {
        Request::SeeNews { seen: LookedAt::Worktree { workspace, .. } } => Some(workspace.to_string()),
        Request::SeeNews { seen: LookedAt::These(events) } => {
            Some(events.iter().map(|event| event.what.text()).collect::<Vec<_>>().join(", "))
        }
        _ => None,
    };
    desk.daemon.requests.lock().unwrap().iter().filter_map(seen).collect()
}

#[test]
fn given_news_when_the_window_is_opened_again_then_one_line_tells_it_and_the_list_begins_with_who_waits() {
    // Given
    let mut desk = desk(left(42), eventful());

    // When
    front(&mut desk);

    // Then
    let line = "Away for 42 minutes \u{b7} 1 waits for you \u{b7} 1 check failed \u{b7} 1 done";
    assert_eq!(words(&desk).as_deref(), Some(line));
    let told = [
        ("Codex asks for permission", "shop / checkout"),
        ("The check has failed", "shop / fix-login"),
        ("Claude Code is done", "notes / main"),
    ];
    assert_eq!(listed(&desk), told.map(|(what, place)| (what.to_owned(), place.to_owned())));
    shot(&mut desk.cx, desk.window.into(), "away-line");
}

#[rstest]
#[case::short_break(9, &[], false)]
#[case::long_break(11, &[], true)]
#[case::locked_screen(1, &[Sign::Locked, Sign::Unlocked], true)]
#[case::closed_window(1, &[Sign::Closed, Sign::Front], true)]
#[case::another_application(1, &[Sign::Back, Sign::Front], false)]
fn given_user_at_the_window_when_they_leave_then_only_a_real_absence_is_told(
    #[case] minutes: Millis,
    #[case] signs: &[Sign],
    #[case] is_told: bool,
) {
    // Given
    let mut desk = desk(selected("ws_2"), eventful());
    front(&mut desk);
    note(&mut desk, Sign::Input, 0);
    let before = words(&desk);

    // When
    signs.iter().for_each(|sign| note(&mut desk, *sign, minutes));
    note(&mut desk, Sign::Input, minutes);

    // Then
    assert_eq!((before, words(&desk).is_some()), (None, is_told));
}

#[test]
fn given_only_output_while_away_when_coming_back_then_there_is_no_line() {
    // Given
    let mut desk = desk(left(42), busy());

    // When
    front(&mut desk);

    // Then
    assert_eq!((words(&desk), listed(&desk)), (None, vec![]));
}

#[test]
fn given_news_when_using_the_worktree_that_was_open_then_it_stays_in_the_line_until_it_is_opened() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);

    // When
    note(&mut desk, Sign::Input, 0);
    let while_typing = (seen(&desk), places(&desk));
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();

    // Then
    let all = ["shop / checkout", "shop / fix-login", "notes / main"].map(str::to_owned).to_vec();
    // The daemon still has it for the next window, should this one end now.
    assert_eq!(while_typing, (vec![], all));
    assert_eq!(seen(&desk), ["ws_2"]);
    assert_eq!(places(&desk), ["shop / checkout", "notes / main"]);
}

#[test]
fn given_line_when_opening_the_list_and_what_waits_then_that_agent_is_shown_and_the_rest_stays() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    let typed = desk.daemon.typed("se_1");

    // When
    desk.does(ShowNews);
    shot(&mut desk.cx, desk.window.into(), "away-list");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(
        (desk.selected(), places(&desk)),
        ("ws_3".to_owned(), vec!["shop / fix-login".to_owned(), "notes / main".into()])
    );
    assert_eq!(desk.daemon.typed("se_1"), typed);
}

#[test]
fn given_list_when_marking_all_as_seen_then_the_daemon_forgets_all_of_it() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.does(ShowNews);

    // When
    let store = desk.store.clone();
    let (all, none) = (words(&desk).is_some(), seen(&desk));
    store.update(&mut desk.cx, kw_gui::store::Store::see_all_news);
    desk.settle();

    // Then
    assert!(all);
    let told = "Codex asks for permission, The check has failed, Claude Code is done";
    assert_eq!((none, seen(&desk), words(&desk)), (vec![], vec![told.to_owned()], None));
}

#[test]
fn given_keyboard_in_a_terminal_when_the_line_comes_then_what_is_typed_still_goes_there() {
    // Given
    let mut desk = desk(left(42), eventful());
    desk.opened("se_1");
    front(&mut desk);

    // When
    desk.write("ls");

    // Then
    assert!(words(&desk).is_some());
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the keys", |_| daemon.typed("se_1") == "ls");
}

#[test]
fn given_pull_requests_without_a_network_when_coming_back_then_they_are_said_to_be_unknown() {
    // Given
    let mut desk = desk_with(left(42), with_pull(), |request| {
        let is_about_any = matches!(request, Request::Look { look: Look::PullRequest, .. });
        is_about_any.then_some(Err(Failure::new(FailureKind::Unavailable, "no network")))
    });

    // When
    front(&mut desk);
    desk.pass(70_000);

    // Then
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the line", |cx| shell.read_with(cx, |shell, cx| shell.news_words(cx).is_some()));
    assert_eq!(words(&desk).as_deref(), Some("Away for 42 minutes \u{b7} 1 pull request not known"));
    assert_eq!(listed(&desk), [("Pull request not known: no network".to_owned(), "shop / checkout".to_owned())]);
}

/// GitHub says nothing about one of them, and there is no pull request for the others.
fn refuses_checkout(request: &Request) -> Option<Result<Reply, Failure>> {
    let refusal = || Err(Failure::new(FailureKind::Unavailable, "no access"));
    let is_about_any = matches!(request, Request::Look { look: Look::PullRequest, .. });
    is_about_any.then(|| if is_about_pull(request) { refusal() } else { Ok(Reply::PullRequest(PullAnswer::None)) })
}

#[test]
fn given_one_repository_that_github_refuses_when_others_are_answered_then_that_one_stays_unknown() {
    // Given
    let mut desk = desk_with(left(42), with_pull(), refuses_checkout);
    front(&mut desk);
    desk.pass(60_000);

    // When
    let told: Vec<_> = (0..10).map(|_| (desk.pass(20_000), words(&desk)).1).collect();

    // Then
    let line = "Away for 42 minutes \u{b7} 1 pull request not known";
    assert_eq!(told, vec![Some(line.to_owned()); 10]);
    let others = desk
        .daemon
        .count(|request| matches!(request, Request::Look { look: Look::PullRequest, .. }) && !is_about_pull(request));
    assert!(others > 0);
}

#[test]
fn given_two_pull_requests_when_github_has_refused_only_one_so_far_then_the_other_is_not_said_to_be_refused() {
    // Given
    let mut value = with_pull();
    value["news"] = json!({"open_pulls": ["ws_1", "ws_3"]});
    let mut desk = desk_with(left(42), value, |request| {
        let is_about_any = matches!(request, Request::Look { look: Look::PullRequest, .. });
        is_about_any.then_some(Err(Failure::new(FailureKind::Unavailable, "no access")))
    });

    // When
    front(&mut desk);
    desk.pass(5_000);

    // Then
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the line", |cx| shell.read_with(cx, |shell, cx| shell.news_words(cx).is_some()));
    let mut texts: Vec<_> = listed(&desk).into_iter().map(|(text, _)| text).collect();
    texts.sort();
    let other = "Pull request not known: not asked yet, because another question failed: no access";
    assert_eq!(texts, ["Pull request not known: no access", other]);
}

#[test]
fn given_answer_from_right_before_when_the_user_goes_and_comes_back_then_github_is_asked_again_at_once() {
    // Given
    let mut desk = desk_with(left(42), with_pull(), |request| {
        let is_about_any = matches!(request, Request::Look { look: Look::PullRequest, .. });
        is_about_any.then_some(Ok(Reply::PullRequest(PullAnswer::None)))
    });
    front(&mut desk);
    desk.pass(30_000);
    let before = desk.daemon.count(is_about_pull);

    // When
    note(&mut desk, Sign::Locked, 1);
    note(&mut desk, Sign::Unlocked, 2);
    desk.pass(10_000);

    // Then
    assert_eq!((before, desk.daemon.count(is_about_pull)), (1, 2));
}

#[test]
fn given_daemon_that_does_not_hear_of_news_when_opening_a_worktree_then_that_is_no_trouble() {
    // Given
    let mut desk = desk_with(left(42), eventful(), |request| {
        let is_seen = matches!(request, Request::SeeNews { .. });
        is_seen.then(|| Err(Failure::new(FailureKind::Unavailable, "started by another version")))
    });
    front(&mut desk);

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();

    // Then
    assert_eq!(seen(&desk), ["ws_2"]);
    assert_eq!(desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned()), None);
}

fn from_a_notification(desk: &mut Desk) {
    let shell = desk.shell();
    let window = desk.window;
    window
        .update(&mut desk.cx, |_, window, cx| shell.update(cx, |shell, cx| shell.answer_news("ag_2", window, cx)))
        .unwrap();
    desk.settle();
}

fn from_the_list(desk: &mut Desk) {
    desk.does(ShowNews);
    desk.press("enter", "enter");
    desk.settle();
}

#[rstest]
#[case::from_a_notification(from_a_notification)]
#[case::from_the_list(from_the_list)]
fn given_agent_that_works_in_another_worktree_than_its_terminal_when_going_to_it_then_only_its_own_news_is_known(
    #[case] go: fn(&mut Desk),
) {
    // Given
    let mut value = eventful();
    value["news"]["events"][0]["workspace"] = json!("ws_4");
    value["agents"][1]["workspace"] = json!("ws_4");
    let mut desk = desk(left(42), value);
    front(&mut desk);

    // When
    go(&mut desk);

    // Then
    assert_eq!(
        (desk.selected(), places(&desk)),
        ("ws_3".to_owned(), vec!["shop / fix-login".into(), "notes / main".into()])
    );
    // So that the next window does not tell it again.
    let mut seen = seen(&desk);
    seen.sort();
    assert_eq!(seen, ["Codex asks for permission", "ws_3"]);
}

#[rstest]
#[case::answered(|| Ok(Reply::PullRequest(PullAnswer::None)))]
#[case::failed(|| Err(Failure::new(FailureKind::Unavailable, "no network")))]
fn given_question_from_before_the_return_when_its_answer_comes_after_it_then_github_is_asked_once_more(
    #[case] answer: fn() -> Result<Reply, Failure>,
) {
    // Given
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let mut desk = desk_with(left(42), with_pull(), move |request| {
        let is_about_any = matches!(request, Request::Look { look: Look::PullRequest, .. });
        // Only the first one waits: after that nobody holds the other end.
        is_about_pull(request).then(|| held.lock().unwrap().recv());
        is_about_any.then(answer)
    });
    front(&mut desk);
    desk.pass(5_000);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the question", |_| daemon.count(is_about_pull) == 1);

    // When
    note(&mut desk, Sign::Locked, 1);
    note(&mut desk, Sign::Unlocked, 2);
    drop(release);
    (0..6).for_each(|_| desk.pass(5_000));

    // Then
    assert_eq!(desk.daemon.count(is_about_pull), 2);
}

#[test]
fn given_long_time_without_a_network_when_the_user_comes_back_then_github_is_asked_at_once() {
    // Given
    let mut desk = desk_with(left(42), with_pull(), |request| {
        let is_about_any = matches!(request, Request::Look { look: Look::PullRequest, .. });
        is_about_any.then_some(Err(Failure::new(FailureKind::Unavailable, "no network")))
    });
    front(&mut desk);
    (0..40).for_each(|_| desk.pass(60_000));
    let before = desk.daemon.count(is_about_pull);

    // When
    note(&mut desk, Sign::Locked, 1);
    note(&mut desk, Sign::Unlocked, 2);
    desk.pass(5_000);

    // Then
    assert!(desk.daemon.count(is_about_pull) > before);
}

#[test]
fn given_no_network_when_the_user_does_not_want_to_be_told_then_github_is_still_asked_less_and_less() {
    // Given
    let mut desk = desk_with(left(42), with_pull(), |request| {
        let is_about_any = matches!(request, Request::Look { look: Look::PullRequest, .. });
        is_about_any.then_some(Err(Failure::new(FailureKind::Unavailable, "no network")))
    });
    front(&mut desk);
    desk.pass(5_000);
    let told = words(&desk);

    // When
    desk.store.update(&mut desk.cx, Store::put_off_news);
    desk.settle();
    (0..60).for_each(|_| desk.pass(60_000));

    // Then
    assert_eq!((told.is_some(), words(&desk)), (true, None));
    let asked = desk.daemon.count(|request| matches!(request, Request::Look { look: Look::PullRequest, .. }));
    assert!(asked < 15, "{asked}");
}

#[test]
fn given_pull_request_that_is_not_known_when_its_worktree_goes_then_it_is_not_told_any_more() {
    // Given
    let mut desk = desk_with(left(42), with_pull(), refuses_checkout);
    front(&mut desk);
    desk.pass(60_000);
    let before = words(&desk);
    let mut value = with_pull();
    value["news"] = json!({"open_pulls": []});
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != "ws_3");

    // When
    desk.states.send(state(value)).unwrap();
    desk.settle();

    // Then
    assert_eq!((before.is_some(), words(&desk)), (true, None));
}

#[test]
fn given_worktree_that_was_opened_when_the_daemon_tells_only_then_what_was_before_then_it_hears_that_it_was_seen() {
    // Given
    let mut desk = desk(left(42), busy());
    front(&mut desk);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();
    let before = seen(&desk).len();

    // When
    desk.states.send(state(eventful())).unwrap();
    desk.settle();

    // Then
    assert_eq!((before, seen(&desk)), (1, vec!["ws_2".to_owned(), "The check has failed".to_owned()]));
}

#[test]
fn given_pull_request_in_a_closed_project_when_coming_back_then_github_is_asked_once_for_it() {
    // Given
    let ui = Ui { collapsed: [kw_core::id::ProjectId::new("pr_1")].into(), ..left(42) };
    let mut desk = desk_with(ui, with_pull(), |request| {
        is_about_pull(request).then_some(Ok(Reply::PullRequest(PullAnswer::None)))
    });

    // When
    front(&mut desk);
    desk.pass(600_000);

    // Then
    assert_eq!(desk.daemon.count(is_about_pull), 1);
}

#[test]
fn given_answer_from_before_the_return_that_says_closed_when_the_project_is_folded_then_github_is_asked_once_more() {
    // Given
    let ui = Ui { collapsed: [kw_core::id::ProjectId::new("pr_1")].into(), ..left(42) };
    let mut desk = desk_with(ui, with_pull(), |request| {
        is_about_pull(request).then_some(Ok(Reply::PullRequest(PullAnswer::None)))
    });
    front(&mut desk);

    // When
    let mut value = with_pull();
    value["news"] = json!({"open_pulls": []});
    desk.states.send(state(value)).unwrap();
    desk.settle();
    desk.pass(600_000);

    // Then
    assert_eq!(desk.daemon.count(is_about_pull), 1);
}

#[test]
fn given_answer_from_before_the_return_when_the_next_question_fails_then_the_line_says_that_it_is_not_known() {
    // Given
    let ui = Ui { collapsed: [kw_core::id::ProjectId::new("pr_1")].into(), ..left(42) };
    let mut desk = desk_with(ui, with_pull(), refuses_checkout);
    front(&mut desk);

    // When
    let mut value = with_pull();
    value["news"] = json!({"open_pulls": []});
    desk.states.send(state(value)).unwrap();
    desk.settle();
    desk.pass(60_000);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("Away for 42 minutes \u{b7} 1 pull request not known"));
}

#[test]
fn given_github_that_takes_no_more_questions_when_it_does_again_then_the_awaited_one_is_asked_before_all_others() {
    // Given
    let mut desk = desk_with(left(42), with_pull(), |request| {
        let is_about_any = matches!(request, Request::Look { look: Look::PullRequest, .. });
        let why = "GitHub takes no more questions for now; this is asked again in a few minutes";
        is_about_any.then_some(Err(Failure::new(FailureKind::Unavailable, why)))
    });

    let is_about_any = |request: &Request| matches!(request, Request::Look { look: Look::PullRequest, .. });
    let before = desk.daemon.count(is_about_any);

    // When
    front(&mut desk);
    (0..20).for_each(|_| desk.pass(60_000));

    // Then
    let since = desk.daemon.count(is_about_any) - before;
    assert!(since > 1);
    assert_eq!(desk.daemon.count(is_about_pull), since);
}

#[test]
fn given_worktree_without_news_so_far_when_opening_it_then_the_daemon_hears_of_it_all_the_same() {
    // Given
    let mut desk = desk(left(42), busy());
    front(&mut desk);

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_4"), cx));
    desk.settle();

    // Then
    assert_eq!(seen(&desk), ["ws_4"]);
}

#[test]
fn given_agent_that_was_done_before_a_locked_screen_when_the_daemon_tells_then_nobody_has_seen_it() {
    // Given
    let mut desk = desk(Ui { selected: Some(WorkspaceId::new("ws_4")), ..Ui::default() }, busy());
    front(&mut desk);
    let is_seen = |request: &Request| matches!(request, Request::SeeAgent { .. });
    desk.settle();
    let before = desk.daemon.count(is_seen);
    note(&mut desk, Sign::Locked, 0);

    // When
    let mut value = busy();
    value["agents"][2]["status"]["since"] = json!(now());
    desk.states.send(state(value)).unwrap();
    desk.settle();

    // Then
    assert_eq!(desk.daemon.count(is_seen), before);
}

/// Five entries, two of them in the same worktree.
fn five() -> Value {
    let mut value = busy();
    value["projects"][0]["forge"] = json!({"host": "github.com", "owner": "acme", "repo": "shop"});
    let at = now();
    let passed_at = at - 5 * MINUTE;
    value["news"] = json!({"events": [
        event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), at - 20 * MINUTE),
        event_at("ws_2", json!("check"), json!("check_failed"), at - 10 * MINUTE),
        event_at("ws_2", json!({"conflict": "ws_3"}), json!("conflict"), at - 15 * MINUTE),
        event_at("ws_2", json!("check"), json!("check_passed"), passed_at),
        event_at("ws_1", json!("check"), json!("check_passed"), at - 8 * MINUTE),
    ]});
    value["conflicts"] = json!([{
        "project": "pr_1", "base": "refs/remotes/origin/main", "looked_at": ["ws_2", "ws_3"], "blind": [],
        "clashes": [{"one": "ws_2", "other": "ws_3", "conflict": {"files": ["packages/web/login.ts"], "count": 1}, "since": 0}],
    }]);
    value["checks"] = json!([
        {
            "workspace": "ws_2", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_2", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": {"failed": 1}, "began": at - 10 * MINUTE - 1, "took": 1, "swap": null,
                "tests": [],
            },
        },
        {
            "workspace": "ws_2", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_2", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": "passed", "began": passed_at - 1, "took": 1, "swap": null, "tests": [],
            },
        },
        {
            "workspace": "ws_1", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_1", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": "passed", "began": at - 8 * MINUTE - 1, "took": 1, "swap": null,
                "tests": [],
            },
        },
    ]);
    value
}

fn stage(desk: &Desk) -> Stage {
    desk.shell().read_with(&desk.cx, |shell, cx| shell.news_stage(cx))
}

fn unlooked(desk: &Desk) -> Option<usize> {
    desk.shell().read_with(&desk.cx, |shell, cx| shell.news_left(cx))
}

fn waits(desk: &Desk) -> bool {
    desk.shell().read_with(&desk.cx, |shell, cx| shell.news_waits(cx))
}

fn badge(desk: &mut Desk) -> Option<usize> {
    let shell = desk.shell();
    let window = desk.window.into();
    desk.cx.update_window(window, |_, window, cx| shell.read(cx).news_badge(window, cx)).unwrap()
}

type Grouped = Vec<(String, Vec<(String, String, String)>)>;

fn grouped(desk: &Desk) -> Grouped {
    desk.shell().read_with(&desk.cx, |shell, cx| shell.news_grouped(cx))
}

fn next(desk: &mut Desk) {
    desk.does(NextNews);
    desk.settle();
}

#[test]
fn given_news_when_listing_then_three_groups_name_each_task_and_its_button() {
    // Given
    let mut desk = desk(left(42), eventful());

    // When
    front(&mut desk);

    // Then
    let answer = ("Port the checkout".to_owned(), "Codex asks for permission".to_owned(), "Answer".to_owned());
    let look = ("fix-login".to_owned(), "The check has failed".to_owned(), "Show output".to_owned());
    let done = ("Sort the notes".to_owned(), "Claude Code is done".to_owned(), "Review changes".to_owned());
    let expected = vec![
        ("Needs an answer".to_owned(), vec![answer]),
        ("Needs a look".to_owned(), vec![look]),
        ("Done".to_owned(), vec![done]),
    ];
    assert_eq!(grouped(&desk), expected);
    assert!(waits(&desk));
}

#[test]
fn given_card_when_typing_in_a_terminal_then_the_keys_go_there_and_the_first_one_keeps_the_card() {
    // Given
    let mut desk = desk(left(42), eventful());
    desk.opened("se_1");
    front(&mut desk);

    // When
    desk.write("ls");

    // Then
    assert_eq!((desk.daemon.typed("se_1").as_str(), stage(&desk)), ("ls", Stage::Card));
    desk.store.update(&mut desk.cx, |store, cx| store.note(Sign::Input, now() + 10_000, cx));
    desk.settle();
    desk.write("!");
    assert_eq!((desk.daemon.typed("se_1").as_str(), stage(&desk)), ("!", Stage::Line));
}

#[test]
fn given_card_when_it_comes_then_the_terminal_keeps_its_size() {
    // Given
    let mut desk = desk(selected("ws_2"), eventful());
    desk.opened("se_1");
    note(&mut desk, Sign::Input, 0);
    note(&mut desk, Sign::Locked, 1);
    desk.settle();
    let _ = desk.daemon.sizes("se_1");

    // When
    note(&mut desk, Sign::Unlocked, 2);
    desk.settle();

    // Then
    assert_eq!((stage(&desk), desk.daemon.sizes("se_1").len()), (Stage::Card, 0));
    assert!(words(&desk).is_some());
}

#[test]
fn given_split_terminals_when_the_card_comes_then_neither_changes_its_size() {
    // Given
    let mut desk = desk(selected("ws_2"), eventful());
    desk.opened("se_1");
    desk.starts("se_5");
    desk.does(SplitRight);
    desk.opened("se_5");
    desk.settle();
    note(&mut desk, Sign::Input, 0);
    note(&mut desk, Sign::Locked, 1);
    desk.settle();
    let _ = (desk.daemon.sizes("se_1"), desk.daemon.sizes("se_5"));

    // When
    note(&mut desk, Sign::Unlocked, 2);
    desk.settle();

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!((desk.daemon.sizes("se_1").len(), desk.daemon.sizes("se_5").len()), (0, 0));
}

#[test]
fn given_open_dialog_when_the_card_comes_then_the_dialog_stays_and_escape_closes_it() {
    // Given
    let mut desk = desk(selected("ws_2"), eventful());
    front(&mut desk);
    desk.does(ShowSettings);
    desk.is_asked();
    note(&mut desk, Sign::Input, 0);
    note(&mut desk, Sign::Locked, 0);

    // When
    note(&mut desk, Sign::Unlocked, 0);
    let card = words(&desk);
    let stays = desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking());
    desk.press("escape", "escape");
    desk.settle();

    // Then
    assert!(stays);
    assert_eq!(stage(&desk), Stage::Card);
    assert!(card.is_some());
    assert!(!desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
    assert_eq!(words(&desk), card);
}

#[test]
fn given_sidebar_hidden_when_news_is_put_off_then_the_count_stands_on_its_button() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.store.update(&mut desk.cx, Store::put_off_news);
    desk.settle();
    assert_eq!((unlooked(&desk), badge(&mut desk)), (Some(3), None));

    // When
    desk.does(ToggleSidebar);
    desk.settle();

    // Then
    assert_eq!((unlooked(&desk), badge(&mut desk)), (Some(3), Some(3)));
    assert_eq!((words(&desk), stage(&desk)), (None, Stage::PutOff));
}

#[test]
fn given_narrow_window_when_news_is_put_off_then_the_count_stands_on_the_sidebar_button() {
    // Given
    let mut desk = desk_of((560.0, 460.0), left(42), eventful(), |_| None);

    // When
    front(&mut desk);
    let card = words(&desk);
    desk.store.update(&mut desk.cx, Store::put_off_news);
    desk.settle();

    // Then
    assert!(card.is_some());
    assert_eq!((unlooked(&desk), badge(&mut desk)), (Some(3), Some(3)));
}

fn saver(saved: Arc<Mutex<Option<Ui>>>) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    saver_with(saved, |_| None)
}

fn saver_with(
    saved: Arc<Mutex<Option<Ui>>>,
    answer: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| {
        if let Request::SaveUi { ui } = request {
            *saved.lock().unwrap() = Some(ui.as_ref().clone());
        }
        answer(request)
    }
}

#[test]
fn given_news_put_off_when_the_window_opens_again_then_the_same_count_stays_in_the_sidebar() {
    // Given
    let value = eventful();
    let saved: Arc<Mutex<Option<Ui>>> = Arc::new(Mutex::new(None));
    let mut first = desk_with(left(42), value.clone(), saver(saved.clone()));
    front(&mut first);
    first.store.update(&mut first.cx, Store::put_off_news);
    first.settle();
    first.pass(600);
    wait_for(&mut first.cx, "the saved look", |_| saved.lock().unwrap().is_some());
    let ui = saved.lock().unwrap().clone().unwrap();

    // When
    let mut reopened = desk(ui, value);

    // Then
    assert_eq!((stage(&reopened), unlooked(&reopened)), (Stage::PutOff, Some(3)));
    assert_eq!(words(&reopened), None);
    reopened.opened("se_1");
    reopened.write("x");
    reopened.settle();
    assert_eq!((stage(&reopened), unlooked(&reopened)), (Stage::PutOff, Some(3)));
}

#[test]
fn given_put_off_news_when_the_window_closes_and_opens_in_the_same_app_then_the_count_stays() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();

    // When
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Front, 2);

    // Then
    assert_eq!((stage(&desk), unlooked(&desk), words(&desk)), (Stage::PutOff, Some(3), None));
}

#[test]
fn given_walk_in_progress_when_the_window_closes_and_opens_in_the_same_app_then_it_continues() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);
    next(&mut desk);
    next(&mut desk);

    // When
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Front, 2);

    // Then
    assert_eq!(
        (stage(&desk), words(&desk).as_deref()),
        (Stage::Line, Some("3 of 5 · New conflict with checkout · fix-login"))
    );
}

#[test]
fn given_five_entries_when_going_through_them_then_all_five_are_seen_without_the_list() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);

    // When
    next(&mut desk);
    let second = words(&desk);

    // Then
    assert_eq!(second.as_deref(), Some("2 of 5 · The check has failed · fix-login"));
    assert_eq!(desk.selected(), "ws_3");
    assert!(desk.tabs().iter().any(|tab| tab == "se_3"), "{:?}", desk.tabs());
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("3 of 5 · New conflict with checkout · fix-login"));
    assert_eq!(desk.selected(), "ws_2");
    assert!(desk.tabs().iter().any(|tab| tab == "merges"), "{:?}", desk.tabs());
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("4 of 5 · The check has passed · fix-login"));
    assert_eq!(desk.selected(), "ws_2");
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("5 of 5 · The check has passed · main"));
    assert_eq!(desk.selected(), "ws_2");
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
    assert_eq!(desk.selected(), "ws_1");
    let seen = seen(&desk);
    assert!(seen.iter().any(|one| one == "ws_3"), "{seen:?}");
    assert!(seen.iter().any(|one| one == "ws_2"), "{seen:?}");
    assert!(seen.iter().any(|one| one == "ws_1"), "{seen:?}");
    assert!(!desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_two_entries_of_one_worktree_when_going_through_them_then_the_second_is_not_skipped() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);

    // When
    next(&mut desk);
    next(&mut desk);

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert_eq!(words(&desk).as_deref(), Some("3 of 5 · New conflict with checkout · fix-login"));
}

#[test]
fn given_entry_that_is_already_over_when_opened_then_the_line_says_so_and_moves_on() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
        event("ws_2", json!("check"), json!("check_failed"), 25),
    ]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);
    value["news"] = json!({"events": []});
    desk.learns(value);

    // When
    next(&mut desk);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("2 of 2 · The check has failed · fix-login · no longer there"));
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

fn answers_digest(digest: Digest) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| match request {
        Request::Look { look: Look::Digest, workspace } if workspace.as_str() == "ws_4" => {
            Some(Ok(Reply::Digest(digest.clone())))
        }
        _ => None,
    }
}

fn has_review(desk: &Desk) -> bool {
    desk.store.read_with(&desk.cx, |store, _| {
        store.layout().is_some_and(|layout| layout.tabs().any(|tab| matches!(tab.content, Content::Review(_))))
    })
}

fn shown(desk: &Desk) -> Option<Content> {
    desk.store.read_with(&desk.cx, |store, _| {
        store.layout().and_then(|layout| layout.current().map(|tab| tab.content.clone()))
    })
}

fn shows_terminal(store: &Store, name: &str) -> bool {
    match store.layout().and_then(|layout| layout.current()) {
        Some(tab) => match &tab.content {
            Content::Terminal(session) => session.as_str() == name,
            _ => false,
        },
        None => false,
    }
}

fn refuses_digests(request: &Request) -> Option<Result<Reply, Failure>> {
    matches!(request, Request::Look { look: Look::Digest, .. })
        .then_some(Err(Failure::new(FailureKind::Unavailable, "no git here")))
}

fn answers_any_digest(digest: Digest) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| match request {
        Request::Look { look: Look::Digest, .. } => Some(Ok(Reply::Digest(digest.clone()))),
        _ => None,
    }
}

fn is_digest_for(request: &Request, workspace: &str) -> bool {
    matches!(request, Request::Look { look: Look::Digest, workspace: own } if own.as_str() == workspace)
}

fn is_pull_request(request: &Request) -> bool {
    matches!(request, Request::Look { look: Look::PullRequest, .. })
}

fn is_pull_of(request: &Request, workspace: &str) -> bool {
    matches!(request, Request::Look { look: Look::PullRequest, workspace: own } if own.as_str() == workspace)
}

fn answers_old_pull_until_released(
    fresh: kw_app::api::State,
    held: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| {
        if is_about_pull(request) {
            if let Some(held) = held.lock().unwrap().take() {
                let _ = held.recv();
            }
            Some(Ok(Reply::PullRequest(PullAnswer::None)))
        } else if matches!(request, Request::State) {
            Some(Ok(Reply::State(Box::new(fresh.clone()))))
        } else {
            None
        }
    }
}

fn holds_save(
    held: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| {
        if matches!(request, Request::SaveUi { .. })
            && let Some(held) = held.lock().unwrap().take()
        {
            let _ = held.recv();
        }
        None
    }
}

fn held_pull_then(
    answer: fn() -> Result<Reply, Failure>,
    held: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    held_pull_then_after(answer, answer, held)
}

fn held_pull_then_after(
    first: fn() -> Result<Reply, Failure>,
    later: fn() -> Result<Reply, Failure>,
    held: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| {
        if !is_about_pull(request) {
            return None;
        }
        let was_first = held.lock().unwrap().take().map(|held| {
            let _ = held.recv();
        });
        Some(match was_first {
            Some(()) => first(),
            None => later(),
        })
    }
}

fn saves_walk_with_two_steps(request: &Request) -> bool {
    matches!(request, Request::SaveUi { ui } if ui.reminder.going.as_ref().is_some_and(|going| going.entries().len() == 2))
}

fn tells_handled(request: &Request) -> bool {
    matches!(request, Request::SeeNews { seen: LookedAt::These(events) } if !events.is_empty())
}

fn tells_handled_check(request: &Request) -> bool {
    matches!(
        request,
        Request::SeeNews { seen: LookedAt::These(events) }
            if events.iter().any(|event| matches!(event.subject, kw_core::absence::Subject::Check))
    )
}

fn fails_first_handled_seen(
    failures: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| {
        if matches!(request, Request::SeeNews { seen: LookedAt::These(_) })
            && failures.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
        {
            return Some(Err(Failure::new(FailureKind::Unavailable, "the daemon is restarting")));
        }
        None
    }
}

fn fails_first_save(
    failures: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| {
        if matches!(request, Request::SaveUi { .. }) && failures.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
        {
            return Some(Err(Failure::new(FailureKind::Unavailable, "the store is busy")));
        }
        None
    }
}

fn saved_reminder(request: &Request) -> Option<(Stage, usize)> {
    match request {
        Request::SaveUi { ui } => Some((ui.reminder.stage, ui.reminder.told.len())),
        _ => None,
    }
}

fn saves_skipped_step(request: &Request) -> bool {
    matches!(request, Request::SaveUi { ui } if ui.reminder.going.as_ref().is_some_and(|going| going.skipped_count() == 1))
}

fn sees_worktree_ws2(request: &Request) -> bool {
    matches!(request, Request::SeeNews { seen: LookedAt::Worktree { workspace, .. } } if workspace.as_str() == "ws_2")
}

#[test]
fn given_finished_agent_with_changes_when_opened_then_its_changes_are_reviewed() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [
        event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10),
        event("ws_4", json!({"agent": "ag_9"}), json!({"done": "codex"}), 15),
    ]});
    let digest = Digest { uncommitted: 2, ..Digest::default() };
    let mut desk = desk_with(left(42), value, answers_digest(digest));
    front(&mut desk);

    // When
    next(&mut desk);
    wait_for(&mut desk.cx, "the review", |cx| {
        desk.store.read_with(cx, |store, _| {
            store.layout().is_some_and(|layout| layout.tabs().any(|tab| matches!(tab.content, Content::Review(_))))
        })
    });

    // Then
    assert!(has_review(&desk));
    assert_eq!(shown(&desk), Some(Content::Review(Scope::Uncommitted)));
    assert_eq!(desk.selected(), "ws_4");
    let listed = listed(&desk);
    assert!(listed.iter().any(|(what, where_)| what == "Codex is done" && where_ == "notes / main"), "{listed:?}");
}

#[test]
fn given_finished_agent_without_changes_when_opened_then_its_terminal_is_shown() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut desk = desk_with(left(42), value, answers_digest(Digest::default()));
    front(&mut desk);

    // When
    next(&mut desk);
    wait_for(&mut desk.cx, "the terminal", |cx| desk.store.read_with(cx, |store, _| shows_terminal(store, "se_4")));

    // Then
    assert!(!has_review(&desk));
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_4"))));
    assert_eq!(desk.selected(), "ws_4");
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

fn card_region(picture: &image::RgbaImage) -> image::RgbaImage {
    image::imageops::crop_imm(picture, 1600, 80, 700, 500).to_image()
}

fn title_region(picture: &image::RgbaImage) -> image::RgbaImage {
    image::imageops::crop_imm(picture, 0, 0, 400, 68).to_image()
}

#[test]
fn given_card_when_it_comes_then_it_is_drawn_over_the_upper_right_of_the_terminal() {
    // Given
    let mut desk = desk(selected("ws_2"), eventful());
    desk.opened("se_1");
    note(&mut desk, Sign::Input, 0);
    note(&mut desk, Sign::Locked, 1);
    desk.settle();
    let before = card_region(&desk.cx.capture_screenshot(desk.window.into()).unwrap());

    // When
    note(&mut desk, Sign::Unlocked, 2);
    desk.settle();

    // Then
    let after = card_region(&desk.cx.capture_screenshot(desk.window.into()).unwrap());
    assert_eq!(stage(&desk), Stage::Card);
    assert!(before != after);
    shot(&mut desk.cx, desk.window.into(), "away-card");
}

#[test]
fn given_news_put_off_when_clicking_its_row_in_the_sidebar_then_the_list_opens() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();

    // When
    desk.click(MouseButton::Left, 140.0, 48.0);

    // Then
    assert!(desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
    assert_eq!(unlooked(&desk), Some(3));
}

#[test]
fn given_sidebar_hidden_when_news_is_put_off_then_the_badge_is_drawn_on_its_button() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.does(ToggleSidebar);
    desk.settle();
    let before = title_region(&desk.cx.capture_screenshot(desk.window.into()).unwrap());

    // When
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();

    // Then
    let after = title_region(&desk.cx.capture_screenshot(desk.window.into()).unwrap());
    assert_eq!(badge(&mut desk), Some(3));
    assert!(before != after);
}

#[test]
fn given_news_put_off_with_unknown_pull_when_reopened_then_it_stays_in_the_sidebar() {
    // Given
    let value = with_pull();
    let saved: Arc<Mutex<Option<Ui>>> = Arc::new(Mutex::new(None));
    let answer = |request: &Request| {
        matches!(request, Request::Look { look: Look::PullRequest, .. })
            .then_some(Err(Failure::new(FailureKind::Unavailable, "no network")))
    };
    let mut first = desk_with(left(42), value.clone(), saver_with(saved.clone(), answer));
    front(&mut first);
    first.pass(60_000);
    let shell = first.shell();
    wait_for(&mut first.cx, "the line", |cx| shell.read_with(cx, |shell, cx| shell.news_words(cx).is_some()));

    // When
    first.shell().update(&mut first.cx, |shell, cx| shell.put_off_news(cx));
    first.settle();
    first.pass(600);
    wait_for(&mut first.cx, "the saved look", |_| saved.lock().unwrap().is_some());
    let ui = saved.lock().unwrap().clone().unwrap();
    let mut reopened = desk_with(ui, value, |_| None);
    reopened.settle();

    // Then
    assert_eq!(unlooked(&first), Some(1));
    assert_eq!(listed(&first).len(), 1);
    assert_eq!((stage(&reopened), unlooked(&reopened)), (Stage::PutOff, Some(1)));
}

#[test]
fn given_answered_permission_when_going_through_then_it_says_it_is_over() {
    // Given
    let mut value = busy();
    value["agents"][0]["status"]["activity"] = json!({"needs_you": "question"});
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
        event("ws_2", json!({"agent": "ag_1"}), json!({"question": "claude"}), 10),
    ]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);

    // When
    value["agents"][1]["status"]["activity"] = json!("working");
    value["news"] = json!({"events": []});
    desk.learns(value);
    next(&mut desk);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("2 of 2 · Codex asks for permission · checkout · no longer there"));
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_middle_entry_opened_from_the_list_when_going_through_then_earlier_ones_come_first() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);
    desk.does(ShowNews);

    // When
    desk.press("down", "down");
    desk.press("down", "down");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(words(&desk).as_deref(), Some("1 of 5 · Codex asks for permission · checkout"));
}

#[test]
fn given_walk_in_progress_when_the_window_opens_again_then_the_line_continues_where_it_was() {
    // Given
    let value = five();
    let saved: Arc<Mutex<Option<Ui>>> = Arc::new(Mutex::new(None));
    let mut first = desk_with(left(42), value.clone(), saver(saved.clone()));
    front(&mut first);
    next(&mut first);
    next(&mut first);
    let before = words(&first);
    first.settle();
    first.pass(600);
    wait_for(&mut first.cx, "the saved look", |_| saved.lock().unwrap().is_some());
    let ui = saved.lock().unwrap().clone().unwrap();

    // When
    let mut reopened = desk(ui, value);
    let reopened_words = words(&reopened);
    next(&mut reopened);

    // Then
    assert_eq!(
        (before.as_deref(), stage(&first)),
        (Some("3 of 5 · New conflict with checkout · fix-login"), Stage::Line)
    );
    assert_eq!(
        (reopened_words.as_deref(), stage(&reopened)),
        (Some("3 of 5 · New conflict with checkout · fix-login"), Stage::Line)
    );
    assert_eq!(words(&reopened).as_deref(), Some("4 of 5 · The check has passed · fix-login"));
}

fn held_digest(
    gate: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
    digest: Digest,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| match request {
        Request::Look { look: Look::Digest, workspace } if workspace.as_str() == "ws_4" => {
            if let Some(gate) = gate.lock().unwrap().take() {
                let _ = gate.recv();
            }
            Some(Ok(Reply::Digest(digest.clone())))
        }
        _ => None,
    }
}

fn is_digest_of_ws4(request: &Request) -> bool {
    matches!(request, Request::Look { look: Look::Digest, workspace } if workspace.as_str() == "ws_4")
}

#[test]
fn given_finished_agent_when_the_user_moves_on_before_git_answers_then_the_late_answer_does_not_jump_back() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(held)));
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_2"));
    let digest = Digest { uncommitted: 1, ..Digest::default() };
    let mut desk = desk_with(ui, value, held_digest(gate, digest));
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    drop(release);
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.pass(100);

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert!(!has_review(&desk));
}

#[test]
fn given_failed_check_when_a_later_check_passed_before_opening_it_then_it_is_over() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let passed_at = at - 2 * MINUTE;
    let card = |ending: Value, when: Millis| {
        json!({
            "workspace": "ws_2", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_2", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": ending, "began": when - 1, "took": 1, "swap": null, "tests": [],
            },
        })
    };
    let mut value = busy();
    value["news"] = json!({"events": [
        event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), at - 20 * MINUTE),
        event_at("ws_2", json!("check"), json!("check_failed"), failed_at),
    ]});
    value["checks"] = json!([card(json!({"failed": 1}), failed_at)]);
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);

    // When
    value["news"] = json!({"events": []});
    value["checks"] = json!([card(json!("passed"), passed_at)]);
    desk.learns(value);
    next(&mut desk);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("2 of 2 · The check has failed · fix-login · no longer there"));
}

#[test]
fn given_finished_walk_when_new_news_arrives_then_it_is_not_said_to_be_all_looked_at() {
    // Given
    let value = five();
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    (0..5).for_each(|_| next(&mut desk));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));

    // When
    let at = now();
    let mut updated = value;
    let events = updated["news"]["events"].as_array_mut().unwrap();
    events.push(event_at("ws_4", json!("check"), json!("check_failed"), at + 1_000));
    updated["checks"].as_array_mut().unwrap().push(json!({
        "workspace": "ws_4", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_4", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": at + 999, "took": 1, "swap": null, "tests": [],
        },
    }));
    desk.learns(updated);
    let after = words(&desk);
    next(&mut desk);

    // Then
    assert!(after.is_some() && after.as_deref() != Some("You have looked at everything"), "{after:?}");
    assert_eq!(desk.selected(), "ws_4");
}

#[test]
fn given_card_after_ten_seconds_when_clicking_go_through_them_then_it_starts() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);
    desk.store.update(&mut desk.cx, |store, cx| store.note_with(Sign::Input, now() + 10_000, false, cx));
    desk.settle();
    assert_eq!(stage(&desk), Stage::Card);
    shot(&mut desk.cx, desk.window.into(), "card-five");

    // When
    desk.click(MouseButton::Left, 1088.0, 310.0);
    desk.settle();

    // Then
    assert_eq!(stage(&desk), Stage::Line);
    assert_eq!(words(&desk).as_deref(), Some("2 of 5 · The check has failed · fix-login"));
}

#[test]
fn given_pending_finished_agent_when_its_destination_is_cancelled_then_the_entry_is_not_opened() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(held)));
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_2"));
    let digest = Digest { uncommitted: 1, ..Digest::default() };
    let mut desk = desk_with(ui, value, held_digest(gate, digest));
    front(&mut desk);
    next(&mut desk);
    let pending = words(&desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    drop(release);
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.pass(100);

    // Then
    assert_eq!(pending.as_deref(), Some("1 of 1 · Claude Code is done · main"));
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main"));
    assert_eq!(desk.selected(), "ws_2");
    assert!(!has_review(&desk));
}

#[test]
fn given_put_off_unknown_pull_when_typing_in_its_worktree_then_the_count_stays() {
    // Given
    let mut value = with_pull();
    value["news"] = json!({"open_pulls": ["ws_3"]});
    let mut desk = desk_with(Ui { selected: Some(WorkspaceId::new("ws_3")), ..left(42) }, value, |request| {
        matches!(request, Request::Look { look: Look::PullRequest, .. })
            .then_some(Err(Failure::new(FailureKind::Unavailable, "no network")))
    });
    desk.opened("se_3");
    front(&mut desk);
    desk.pass(60_000);
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the line", |cx| shell.read_with(cx, |shell, cx| shell.news_words(cx).is_some()));
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!(unlooked(&desk), Some(1));

    // When
    desk.write("x");
    desk.settle();

    // Then
    assert_eq!(unlooked(&desk), Some(1));
    assert_eq!(listed(&desk).len(), 1);
}

fn digest_fails(request: &Request) -> Option<Result<Reply, Failure>> {
    matches!(request, Request::Look { look: Look::Digest, workspace } if workspace.as_str() == "ws_4")
        .then_some(Err(Failure::new(FailureKind::Unavailable, "git did not answer")))
}

#[test]
fn given_finished_agent_when_the_digest_fails_then_the_entry_stays_unopened() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_2"));
    let mut desk = desk_with(ui, value, digest_fails);
    front(&mut desk);

    // When
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));
    desk.pass(100);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main"));
    assert_eq!(desk.selected(), "ws_2");
    assert!(!has_review(&desk));
}

#[test]
fn given_two_finished_agents_in_folder_projects_when_going_through_then_both_open() {
    // Given
    let mut value = busy();
    value["projects"][1]["kind"] = json!("folder");
    let mut second = value["workspaces"][3].clone();
    second["id"] = json!("ws_5");
    second["path"] = json!("/code/notes-journal");
    second["name"] = json!("journal");
    second["branch"] = json!("journal");
    value["workspaces"].as_array_mut().unwrap().push(second);
    let mut session = value["sessions"][3].clone();
    session["id"] = json!("se_5");
    session["workspace"] = json!("ws_5");
    session["start_dir"] = json!("/code/notes-journal");
    session["cwd"] = json!("/code/notes-journal");
    value["sessions"].as_array_mut().unwrap().push(session);
    let mut agent = value["agents"][2].clone();
    agent["id"] = json!("ag_5");
    agent["session"] = json!("se_5");
    agent["workspace"] = json!("ws_5");
    value["agents"].as_array_mut().unwrap().push(agent);
    value["news"] = json!({"events": [
        event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10),
        event("ws_5", json!({"agent": "ag_5"}), json!({"done": "claude"}), 15),
    ]});
    let mut desk = desk_with(left(42), value, refuses_digests);
    front(&mut desk);

    // When
    next(&mut desk);
    let first = (desk.selected(), shown(&desk), words(&desk));
    next(&mut desk);
    let second = (desk.selected(), shown(&desk), words(&desk));

    // Then
    assert_eq!(
        first,
        (
            "ws_4".to_owned(),
            Some(Content::Terminal(kw_core::id::SessionId::new("se_4"))),
            Some("2 of 2 · Claude Code is done · journal".to_owned())
        )
    );
    assert_eq!(
        second,
        (
            "ws_5".to_owned(),
            Some(Content::Terminal(kw_core::id::SessionId::new("se_5"))),
            Some("You have looked at everything".to_owned())
        )
    );
}

#[test]
fn given_finished_agent_whose_agent_is_gone_when_going_through_then_it_is_over_and_left_behind() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    value["agents"].as_array_mut().unwrap().pop();
    let mut desk = desk_with(left(42), value, answers_any_digest(Digest::default()));
    front(&mut desk);

    // When
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.settle();

    // Then
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main · no longer there"));
    assert!(!seen(&desk).iter().any(|one| one.contains("done")), "{:?}", seen(&desk));
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
    assert!(!has_review(&desk));
}

#[test]
fn given_finished_agent_whose_agent_is_gone_when_its_worktree_has_changes_then_its_changes_are_reviewed() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    value["agents"].as_array_mut().unwrap().pop();
    let mut desk = desk_with(left(42), value, answers_any_digest(Digest { uncommitted: 2, ..Digest::default() }));
    front(&mut desk);

    // When
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));
    wait_for(&mut desk.cx, "the review", |cx| {
        desk.store.read_with(cx, |store, _| {
            store.layout().is_some_and(|layout| layout.tabs().any(|tab| matches!(tab.content, Content::Review(_))))
        })
    });

    // Then
    assert_eq!(desk.selected(), "ws_4");
    assert_eq!(shown(&desk), Some(Content::Review(Scope::Uncommitted)));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_finished_agent_whose_agent_is_gone_when_opened_from_list_then_it_is_told_to_be_gone() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    value["agents"].as_array_mut().unwrap().pop();
    let mut desk = desk_with(left(42), value, answers_any_digest(Digest::default()));
    front(&mut desk);
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble, None);
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main · no longer there"));
    assert_eq!(desk.selected(), "ws_2");
    assert!(!has_review(&desk));
}

#[test]
fn given_late_news_during_a_walk_when_one_is_opened_from_list_then_the_other_stays_in_the_walk() {
    // Given
    let mut value = busy();
    let at = now();
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
        event("ws_1", json!("check"), json!("check_passed"), 8),
    ]});
    value["checks"] = json!([{
        "workspace": "ws_1", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_1", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": "passed", "began": at - 8 * MINUTE - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("2 of 2 · The check has passed · main"));

    // When
    let events = value["news"]["events"].as_array_mut().unwrap();
    events.push(event_at("ws_2", json!("check"), json!("check_failed"), at));
    events.push(event_at("ws_2", json!({"pull": 1}), json!({"pull": "opened"}), at));
    desk.learns(value);
    desk.does(ShowNews);
    desk.is_asked();
    desk.press("enter", "enter");
    desk.settle();
    next(&mut desk);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("4 of 4 · Pull request opened: #1 · fix-login"));
}

#[test]
fn given_news_put_off_when_opening_one_from_the_list_then_the_walk_line_takes_over() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(3)));
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(stage(&desk), Stage::Line);
    assert_eq!(unlooked(&desk), None);
    assert_eq!(words(&desk).as_deref(), Some("2 of 3 · The check has failed · fix-login"));
}

#[test]
fn given_news_put_off_when_the_daemon_replaces_its_event_then_it_stays_in_the_list() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!("check"), json!("check_failed"), 10)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));

    // When
    value["news"] = json!({"events": [event("ws_4", json!("check"), json!("check_passed"), 5)]});
    desk.learns(value);

    // Then
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));
    assert_eq!(listed(&desk), [("The check has failed".to_owned(), "notes / main".to_owned())]);
}

#[test]
fn given_saved_walk_with_an_unknown_pull_when_next_then_its_review_opens() {
    // Given
    let mut ui = left(42);
    ui.reminder = Reminder {
        stage: Stage::Line,
        going: Some(Going::new(vec![Entry::Unknown(WorkspaceId::new("ws_3"))])),
        ..Reminder::default()
    };
    let mut desk = desk(ui, busy());
    desk.settle();

    // When
    next(&mut desk);

    // Then
    assert_eq!(desk.selected(), "ws_3");
    assert_eq!(shown(&desk), Some(Content::Review(Scope::Since(None))));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_over_snapshot_entry_in_a_saved_walk_when_opened_from_list_then_it_is_told_to_be_gone() {
    // Given
    let at = now() - MINUTE;
    let mut ui = left(42);
    ui.reminder = Reminder {
        stage: Stage::Line,
        going: Some(Going::new(vec![Entry::Event(
            serde_json::from_value(event_at("ws_2", json!("check"), json!("check_failed"), at)).unwrap(),
        )])),
        ..Reminder::default()
    };
    let mut desk = desk(ui, busy());
    desk.settle();
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("That entry is no longer there"));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_finished_agent_in_a_folder_project_when_opened_then_its_terminal_is_shown_without_git() {
    // Given
    let mut value = busy();
    value["projects"][1]["kind"] = json!("folder");
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut desk = desk_with(left(42), value, refuses_digests);
    front(&mut desk);

    // When
    next(&mut desk);
    wait_for(&mut desk.cx, "the terminal", |cx| desk.store.read_with(cx, |store, _| shows_terminal(store, "se_4")));

    // Then
    assert_eq!(desk.selected(), "ws_4");
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_4"))));
    assert!(!has_review(&desk));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_finished_agent_when_the_screen_locks_before_git_answers_then_the_review_is_not_opened() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(held)));
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_2"));
    let digest = Digest { uncommitted: 1, ..Digest::default() };
    let mut desk = desk_with(ui, value, held_digest(gate, digest));
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));

    // When
    note(&mut desk, Sign::Locked, 1);
    drop(release);
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.pass(100);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main"));
    assert_eq!(desk.selected(), "ws_2");
    assert!(!has_review(&desk));
}

#[test]
fn given_finished_agent_whose_worktree_changes_when_git_answers_then_the_old_worktree_stays() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(held)));
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_1"));
    let digest = Digest { uncommitted: 1, ..Digest::default() };
    let mut desk = desk_with(ui, value.clone(), held_digest(gate, digest));
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));

    // When
    value["agents"][2]["workspace"] = json!("ws_1");
    desk.learns(value);
    drop(release);
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.pass(100);

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert!(!has_review(&desk));
}

#[test]
fn given_finished_agent_whose_agent_moved_worktree_when_opened_then_its_current_worktree_is_reviewed() {
    // Given
    let mut value = busy();
    value["agents"][2]["workspace"] = json!("ws_2");
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut desk = desk_with(left(42), value, answers_any_digest(Digest { uncommitted: 1, ..Digest::default() }));
    front(&mut desk);

    // When
    next(&mut desk);
    wait_for(&mut desk.cx, "the review", |cx| {
        desk.store.read_with(cx, |store, _| {
            store.layout().is_some_and(|layout| layout.tabs().any(|tab| matches!(tab.content, Content::Review(_))))
        })
    });

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert_eq!(shown(&desk), Some(Content::Review(Scope::Uncommitted)));
    assert!(desk.daemon.asked(|request| is_digest_for(request, "ws_2")));
    assert!(!desk.daemon.asked(|request| is_digest_for(request, "ws_4")));
}

#[test]
fn given_dirty_worktree_after_the_return_during_a_walk_when_input_comes_then_the_result_stays_until_next() {
    // Given
    let at = now();
    let card = |when: Millis| {
        json!({
            "workspace": "ws_2", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_2", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": {"failed": 1}, "began": when - 1, "took": 1, "swap": null, "tests": [],
            },
        })
    };
    let mut value = busy();
    let first = event_at("ws_2", json!("check"), json!("check_failed"), at - MINUTE);
    value["news"] = json!({"events": [first.clone()]});
    value["checks"] = json!([card(at - MINUTE)]);
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));

    // When
    value["news"] = json!({"events": [first, event_at("ws_2", json!("check"), json!("check_failed"), at + 30_000)]});
    value["checks"] = json!([card(at + 30_000)]);
    desk.learns(value);
    let before = words(&desk);
    desk.store.update(&mut desk.cx, |store, cx| store.note_with(Sign::Input, now() + 120_000, false, cx));
    desk.settle();
    let after = words(&desk);

    // Then
    assert_eq!(before.as_deref(), Some("2 of 2 · The check has failed · fix-login"));
    assert_eq!(after.as_deref(), Some("2 of 2 · The check has failed · fix-login"));
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
    assert!(desk.tabs().iter().any(|tab| tab == "merges"), "{:?}", desk.tabs());
}

#[test]
fn given_walk_in_progress_when_news_after_the_return_arrives_then_the_list_shows_it() {
    // Given
    let mut value = eventful();
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    let events = value["news"]["events"].as_array_mut().unwrap();
    events.push(event_at("ws_4", json!("check"), json!("check_failed"), now() + 1_000));
    desk.learns(value);

    // When
    next(&mut desk);
    let line = words(&desk);
    desk.does(ShowNews);
    let listed = listed(&desk);

    // Then
    assert_eq!(line.as_deref(), Some("2 of 4 · The check has failed · fix-login"));
    assert_eq!(listed.len(), 3, "{listed:?}");
    assert!(
        listed.iter().any(|(what, where_)| what == "The check has failed" && where_ == "notes / main"),
        "{listed:?}"
    );
}

#[test]
fn given_news_put_off_when_locking_and_unlocking_then_a_new_card_comes() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.store.update(&mut desk.cx, Store::put_off_news);
    desk.settle();
    assert_eq!(stage(&desk), Stage::PutOff);

    // When
    note(&mut desk, Sign::Locked, 1);
    note(&mut desk, Sign::Unlocked, 2);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert!(words(&desk).is_some());
    assert_eq!(unlooked(&desk), None);
}

#[test]
fn given_news_put_off_when_the_user_is_idle_for_ten_minutes_then_a_new_card_comes() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.store.update(&mut desk.cx, Store::put_off_news);
    desk.settle();
    assert_eq!(stage(&desk), Stage::PutOff);

    // When
    note(&mut desk, Sign::Input, 11);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert!(words(&desk).is_some());
}

#[test]
fn given_walk_in_progress_when_locking_and_unlocking_then_a_new_card_comes() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);
    next(&mut desk);
    assert_eq!(stage(&desk), Stage::Line);

    // When
    note(&mut desk, Sign::Locked, 1);
    note(&mut desk, Sign::Unlocked, 2);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    let line = words(&desk).unwrap_or_default();
    assert!(!line.contains(" of "), "{line}");
}

#[test]
fn given_finished_agent_when_its_workspace_is_cleared_before_git_answers_then_no_review_opens() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(held)));
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_1"));
    let digest = Digest { uncommitted: 1, ..Digest::default() };
    let mut desk = desk_with(ui, value.clone(), held_digest(gate, digest));
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));

    // When
    value["agents"][2]["workspace"] = Value::Null;
    desk.learns(value);
    drop(release);
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.pass(100);

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert!(!has_review(&desk));
    assert!(!desk.tabs().iter().any(|tab| tab == "se_4"), "{:?}", desk.tabs());
}

#[test]
fn given_walk_in_progress_when_later_is_clicked_then_outstanding_entries_stay_put_off() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);
    next(&mut desk);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("3 of 5 · New conflict with checkout · fix-login"));

    // When
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();

    // Then
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(3)));
    assert_eq!(
        listed(&desk),
        [
            ("New conflict with checkout".to_owned(), "shop / fix-login".to_owned()),
            ("The check has passed".to_owned(), "shop / fix-login".to_owned()),
            ("The check has passed".to_owned(), "shop / main".to_owned()),
        ]
    );
}

#[test]
fn given_put_off_news_when_a_worktree_is_removed_then_it_is_not_counted_or_listed() {
    // Given
    let mut value = eventful();
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!(unlooked(&desk), Some(3));

    // When
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    desk.learns(value);

    // Then
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(2)));
    assert_eq!(listed(&desk).len(), 2);
    assert!(listed(&desk).iter().all(|(_, place)| place != "notes / main"));
}

#[test]
fn given_news_put_off_when_one_is_looked_at_and_the_app_restarts_then_it_stays_gone() {
    // Given
    let value = eventful();
    let saved: Arc<Mutex<Option<Ui>>> = Arc::new(Mutex::new(None));
    let mut first = desk_with(left(42), value.clone(), saver(saved.clone()));
    front(&mut first);
    first.shell().update(&mut first.cx, |shell, cx| shell.put_off_news(cx));
    first.settle();
    first.store.update(&mut first.cx, |store, cx| store.select(&WorkspaceId::new("ws_3"), cx));
    first.settle();
    assert_eq!(unlooked(&first), Some(2));
    first.pass(600);
    wait_for(&mut first.cx, "the saved look", |_| {
        saved.lock().unwrap().as_ref().is_some_and(|ui| ui.reminder.told.len() == 2)
    });
    let ui = saved.lock().unwrap().clone().unwrap();
    let mut remaining = value;
    remaining["news"]["events"].as_array_mut().unwrap().retain(|event| event["workspace"] != json!("ws_3"));

    // When
    let mut reopened = desk(ui, remaining);
    reopened.settle();

    // Then
    assert_eq!((stage(&reopened), unlooked(&reopened)), (Stage::PutOff, Some(2)));
    assert_eq!(listed(&reopened).len(), 2);
    assert!(listed(&reopened).iter().all(|(_, place)| place != "shop / checkout"));
}

#[test]
fn given_put_off_failed_check_when_a_later_check_passed_then_opening_it_says_it_is_gone() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let passed_at = at - MINUTE;
    let card = |ending: Value, when: Millis| {
        json!({
            "workspace": "ws_1", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_1", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": ending, "began": when - 1, "took": 1, "swap": null, "tests": [],
            },
        })
    };
    let mut value = busy();
    value["news"] = json!({"events": [event_at("ws_1", json!("check"), json!("check_failed"), failed_at)]});
    value["checks"] = json!([card(json!({"failed": 1}), failed_at)]);
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    value["news"] = json!({"events": [event_at("ws_1", json!("check"), json!("check_passed"), passed_at)]});
    value["checks"] = json!([card(json!("passed"), passed_at)]);
    desk.learns(value);
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("That entry is no longer there"));
    assert_eq!(desk.selected(), "ws_2");
    assert!(!seen(&desk).iter().any(|one| one.contains("passed")), "{:?}", seen(&desk));
    assert!(!desk.tabs().iter().any(|tab| tab == "merges"), "{:?}", desk.tabs());
}

#[test]
fn given_walk_in_progress_when_marking_all_as_seen_with_late_news_then_the_list_is_empty() {
    // Given
    let mut value = eventful();
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);
    let events = value["news"]["events"].as_array_mut().unwrap();
    events.push(event_at("ws_4", json!("check"), json!("check_failed"), now() + 1_000));
    desk.learns(value);
    assert!(!listed(&desk).is_empty());

    // When
    desk.store.update(&mut desk.cx, Store::see_all_news);
    desk.settle();

    // Then
    assert!(listed(&desk).is_empty(), "{:?}", listed(&desk));
    assert_eq!(words(&desk), None);
}

#[test]
fn given_put_off_permission_when_it_was_answered_elsewhere_then_opening_it_says_it_is_gone() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    value["agents"][1]["status"]["activity"] = json!("working");
    value["news"] = json!({"events": [event("ws_3", json!({"agent": "ag_2"}), json!({"done": "codex"}), 5)]});
    desk.learns(value);
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("That entry is no longer there"));
    assert_eq!(desk.selected(), "ws_2");
    assert!(!desk.tabs().iter().any(|tab| tab == "se_3"), "{:?}", desk.tabs());
    assert!(!seen(&desk).iter().any(|one| one.contains("done")), "{:?}", seen(&desk));
}

#[test]
fn given_walk_in_progress_when_later_is_clicked_then_late_news_in_the_walk_stays_put_off() {
    // Given
    let mut value = eventful();
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);
    let events = value["news"]["events"].as_array_mut().unwrap();
    events.push(event_at("ws_4", json!("check"), json!("check_failed"), now() + 1_000));
    desk.learns(value);

    // When
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();

    // Then
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(3)));
    assert_eq!(
        listed(&desk),
        [
            ("The check has failed".to_owned(), "notes / main".to_owned()),
            ("The check has failed".to_owned(), "shop / fix-login".to_owned()),
            ("Claude Code is done".to_owned(), "notes / main".to_owned()),
        ]
    );
}

#[test]
fn given_saved_walk_with_a_failed_check_when_a_later_check_passed_then_the_list_keeps_both() {
    // Given
    let at = now();
    let old = event_at("ws_2", json!("check"), json!("check_failed"), at - 10 * MINUTE);
    let old: kw_core::absence::Event = serde_json::from_value(old).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::Line, going: Some(Going::new(vec![Entry::Event(old)])), ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": [event_at("ws_2", json!("check"), json!("check_passed"), at - MINUTE)]});
    let mut desk = desk(ui, value);
    desk.settle();

    // When
    desk.does(ShowNews);
    let rows = listed(&desk);
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].0, "The check has failed");
    assert_eq!(rows[1].0, "The check has passed");
    assert_eq!(trouble, None);
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("That entry is no longer there"));
}

#[test]
fn given_saved_put_off_with_new_news_when_the_app_starts_without_front_then_the_card_shows_both() {
    // Given
    let old: kw_core::absence::Event =
        serde_json::from_value(event("ws_2", json!("check"), json!("check_failed"), 15)).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::PutOff, told: vec![old], told_unknown: Vec::new(), going: None, over: Vec::new() };
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});

    // When
    let mut desk = desk(ui, value);
    desk.settle();

    // Then
    let rows = listed(&desk);
    assert_eq!(stage(&desk), Stage::Card);
    assert!(words(&desk).is_some());
    assert_eq!(
        rows,
        [
            ("The check has failed".to_owned(), "shop / fix-login".to_owned()),
            ("Claude Code is done".to_owned(), "notes / main".to_owned()),
        ]
    );
    front(&mut desk);
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(listed(&desk).len(), 2);
}

#[test]
fn given_saved_card_with_carried_entries_when_the_app_restarts_then_they_stay_in_the_card() {
    // Given
    let old: kw_core::absence::Event =
        serde_json::from_value(event("ws_2", json!("check"), json!("check_failed"), 15)).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::Card, told: vec![old], told_unknown: Vec::new(), going: None, over: Vec::new() };

    // When
    let mut desk = desk(ui, busy());
    desk.settle();

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(listed(&desk), [("The check has failed".to_owned(), "shop / fix-login".to_owned())]);
}

#[test]
fn given_finished_agent_when_the_user_is_idle_and_returns_before_git_answers_then_no_review_opens() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(held)));
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_1"));
    let digest = Digest { uncommitted: 1, ..Digest::default() };
    let mut desk = desk_with(ui, value, held_digest(gate, digest));
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));

    // When
    note(&mut desk, Sign::Input, 11);
    drop(release);
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.pass(100);

    // Then
    assert_eq!((stage(&desk), desk.selected()), (Stage::Card, "ws_2".to_owned()));
    assert!(!has_review(&desk));
}

#[test]
fn given_put_off_news_when_only_a_removed_worktree_waited_then_the_count_is_not_orange() {
    // Given
    let mut value = eventful();
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert!(waits(&desk));

    // When
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_3"));
    desk.learns(value);

    // Then
    assert_eq!((stage(&desk), unlooked(&desk), waits(&desk)), (Stage::PutOff, Some(2), false));
}

#[test]
fn given_card_when_clicking_later_then_the_sidebar_count_comes() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);
    assert_eq!(stage(&desk), Stage::Card);

    // When
    desk.click(MouseButton::Left, 994.0, 309.0);
    desk.settle();

    // Then
    assert_eq!((stage(&desk), unlooked(&desk), words(&desk)), (Stage::PutOff, Some(5), None));
}

#[test]
fn given_line_when_clicking_later_then_the_sidebar_count_comes() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.store.update(&mut desk.cx, |store, cx| store.note(Sign::Input, now() + 10_000, cx));
    desk.settle();
    assert_eq!(stage(&desk), Stage::Line);

    // When
    // The button stands left of a longer one, so it is further left where the letters are wider.
    desk.click(MouseButton::Left, 1000.0, 46.0);
    desk.settle();

    // Then
    assert_eq!((stage(&desk), unlooked(&desk), words(&desk)), (Stage::PutOff, Some(3), None));
}

#[test]
fn given_going_line_when_clicking_its_buttons_then_list_and_next_act() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("2 of 5 · The check has failed · fix-login"));

    // When
    desk.click(MouseButton::Left, 1081.0, 46.0);
    desk.settle();
    let is_list = desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking());
    desk.press("escape", "escape");
    desk.settle();
    desk.click(MouseButton::Left, 1133.0, 46.0);
    desk.settle();

    // Then
    assert!(is_list);
    assert_eq!(words(&desk).as_deref(), Some("3 of 5 · New conflict with checkout · fix-login"));
    assert_eq!(desk.selected(), "ws_2");
}

#[test]
fn given_going_line_when_clicking_later_then_outstanding_entries_are_put_off() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);
    next(&mut desk);

    // When
    desk.click(MouseButton::Left, 1029.0, 46.0);
    desk.settle();

    // Then
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(4)));
}

#[test]
fn given_finished_agent_clean_when_its_terminal_is_gone_before_git_answers_then_it_is_over_without_seen() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(held)));
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_1"));
    let mut desk = desk_with(ui, value.clone(), held_digest(gate, Digest::default()));
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));

    // When
    value["sessions"].as_array_mut().unwrap().retain(|session| session["id"] != json!("se_4"));
    desk.learns(value);
    drop(release);
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.pass(100);

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert!(!has_review(&desk));
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main · no longer there"));
    assert!(!seen(&desk).iter().any(|one| one.contains("done")), "{:?}", seen(&desk));

    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk), words(&desk)), (Stage::Idle, None, None));
}

#[test]
fn given_put_off_failed_check_when_a_later_run_was_interrupted_then_opening_it_says_it_is_gone() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let interrupted_at = at - MINUTE;
    let card = |ending: Value, when: Millis| {
        json!({
            "workspace": "ws_2", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_2", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": ending, "began": when - 1, "took": 1, "swap": null, "tests": [],
            },
        })
    };
    let mut value = busy();
    value["news"] = json!({"events": [event_at("ws_2", json!("check"), json!("check_failed"), failed_at)]});
    value["checks"] = json!([card(json!({"failed": 1}), failed_at)]);
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    value["checks"] = json!([card(json!("cut_off"), interrupted_at)]);
    desk.learns(value);
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("That entry is no longer there"));
    assert_eq!(desk.selected(), "ws_2");
    assert!(!desk.tabs().iter().any(|tab| tab == "merges"), "{:?}", desk.tabs());
}

#[test]
fn given_open_list_when_a_permission_agent_moves_worktree_then_enter_still_opens_it() {
    // Given
    let at = now() - 20 * MINUTE;
    let mut value = busy();
    value["news"] = json!({"events": [event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), at)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.does(ShowNews);
    desk.is_asked();

    // When
    value["agents"][1]["workspace"] = json!("ws_1");
    value["news"] = json!({"events": [event_at("ws_1", json!({"agent": "ag_2"}), json!({"permission": "codex"}), at)]});
    desk.learns(value);
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble, None);
    assert_eq!(desk.selected(), "ws_3");
}

#[test]
fn given_saved_walk_from_removed_worktree_when_completion_moved_then_its_review_opens() {
    // Given
    let at = now() - 10 * MINUTE;
    let old: kw_core::absence::Event =
        serde_json::from_value(event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::Line, going: Some(Going::new(vec![Entry::Event(old)])), ..Reminder::default() };
    let mut value = busy();
    value["agents"][2]["workspace"] = json!("ws_2");
    value["news"] = json!({"events": [event_at("ws_2", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)]});
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    let mut desk = desk_with(ui, value, answers_any_digest(Digest { uncommitted: 1, ..Digest::default() }));
    front(&mut desk);
    desk.settle();
    let line = words(&desk);

    // When
    next(&mut desk);
    wait_for(&mut desk.cx, "the review", |cx| {
        desk.store.read_with(cx, |store, _| {
            store.layout().is_some_and(|layout| layout.tabs().any(|tab| matches!(tab.content, Content::Review(_))))
        })
    });

    // Then
    assert_eq!(line.as_deref(), Some("1 of 1 · Claude Code is done · fix-login"));
    assert_eq!(desk.selected(), "ws_2");
    assert_eq!(shown(&desk), Some(Content::Review(Scope::Uncommitted)));
}

#[test]
fn given_walk_when_a_late_result_is_replaced_before_next_then_it_is_shown_as_over() {
    // Given
    let at = now();
    let first_at = at - 10 * MINUTE;
    let late_at = at + 60_000;
    let passed_at = at + 61_000;
    let card = |ending: Value, when: Millis| {
        json!({
            "workspace": "ws_1", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_1", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": ending, "began": when - 1, "took": 1, "swap": null, "tests": [],
            },
        })
    };
    let mut value = busy();
    value["news"] = json!({"events": [event_at("ws_1", json!("check"), json!("check_failed"), first_at)]});
    value["checks"] = json!([card(json!({"failed": 1}), first_at)]);
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));

    // When
    value["news"] = json!({"events": [
        event_at("ws_1", json!("check"), json!("check_failed"), first_at),
        event_at("ws_1", json!("check"), json!("check_failed"), late_at),
    ]});
    value["checks"] = json!([card(json!({"failed": 1}), late_at)]);
    desk.learns(value.clone());
    value["news"] = json!({"events": [event_at("ws_1", json!("check"), json!("check_passed"), passed_at)]});
    value["checks"] = json!([card(json!("passed"), passed_at)]);
    desk.learns(value);
    next(&mut desk);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("2 of 3 · The check has failed · main · no longer there"));
}

#[test]
fn given_over_walk_entry_after_worktree_opened_when_later_then_it_is_not_put_off() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let passed_at = at - MINUTE;
    let card = |ending: Value, when: Millis| {
        json!({
            "workspace": "ws_1", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_1", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": ending, "began": when - 1, "took": 1, "swap": null, "tests": [],
            },
        })
    };
    let mut value = busy();
    value["news"] = json!({"events": [
        event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), at - 20 * MINUTE),
        event_at("ws_1", json!("check"), json!("check_failed"), failed_at),
    ]});
    value["checks"] = json!([card(json!({"failed": 1}), failed_at)]);
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_1"), cx));
    desk.settle();

    // When
    value["news"] = json!({"events": []});
    value["checks"] = json!([card(json!("passed"), passed_at)]);
    desk.learns(value);
    next(&mut desk);
    let over = words(&desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();

    // Then
    assert_eq!(over.as_deref(), Some("2 of 2 · The check has failed · main · no longer there"));
    assert_eq!((stage(&desk), unlooked(&desk), words(&desk)), (Stage::Idle, None, None));
}

#[test]
fn given_put_off_moved_completion_when_old_worktree_is_removed_then_it_stays_in_the_list() {
    // Given
    let at = now() - 10 * MINUTE;
    let mut value = busy();
    value["news"] = json!({"events": [event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!(unlooked(&desk), Some(1));

    // When
    value["agents"][2]["workspace"] = json!("ws_2");
    value["news"] = json!({"events": [event_at("ws_2", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)]});
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    value["sessions"].as_array_mut().unwrap().retain(|session| session["id"] != json!("se_4"));
    desk.learns(value);

    // Then
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));
    assert_eq!(listed(&desk), [("Claude Code is done".to_owned(), "shop / fix-login".to_owned())]);
}

#[test]
fn given_walk_from_removed_worktree_when_destination_was_opened_before_move_then_review_opens() {
    // Given
    let at = now() - 10 * MINUTE;
    let old: kw_core::absence::Event =
        serde_json::from_value(event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::Line, going: Some(Going::new(vec![Entry::Event(old)])), ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": [event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)]});
    let mut desk = desk_with(ui, value.clone(), answers_any_digest(Digest { uncommitted: 1, ..Digest::default() }));
    front(&mut desk);
    desk.settle();
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();

    // When
    value["agents"][2]["workspace"] = json!("ws_2");
    value["news"] = json!({"events": [event_at("ws_2", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)]});
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    desk.learns(value);
    next(&mut desk);
    wait_for(&mut desk.cx, "the review", |cx| {
        desk.store.read_with(cx, |store, _| {
            store.layout().is_some_and(|layout| layout.tabs().any(|tab| matches!(tab.content, Content::Review(_))))
        })
    });

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert_eq!(shown(&desk), Some(Content::Review(Scope::Uncommitted)));
}

#[test]
fn given_put_off_decision_when_it_was_answered_elsewhere_then_opening_it_says_it_is_gone() {
    // Given
    let at = now() - 10 * MINUTE;
    let decision = json!({
        "id": "dec_1", "run": "run_1", "task": "task_1", "question": "Which database?",
        "options": ["a", "b"], "answer": null, "asked_at": at, "answered_at": null,
    });
    let mut value = busy();
    value["teams"] = json!({"runs": [], "tasks": [], "workers": [], "decisions": [decision], "unread": []});
    value["news"] = json!({"events": [event_at("ws_2", json!({"decision": "dec_1"}), json!("decision"), at)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    value["teams"] = json!({"runs": [], "tasks": [], "workers": [], "decisions": [], "unread": []});
    value["news"] = json!({"events": []});
    desk.learns(value);
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("That entry is no longer there"));
    assert!(!desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_saved_completion_from_removed_worktree_when_terminal_remains_then_it_opens() {
    // Given
    let at = now() - 120_000;
    let old: kw_core::absence::Event =
        serde_json::from_value(event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::Line, going: Some(Going::new(vec![Entry::Event(old)])), ..Reminder::default() };
    let mut value = busy();
    value["agents"][2]["workspace"] = Value::Null;
    value["agents"][2]["session"] = json!("se_3");
    value["agents"][2]["status"]["since"] = json!(at);
    value["news"] = json!({"events": []});
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    value["sessions"].as_array_mut().unwrap().retain(|session| session["id"] != json!("se_4"));
    let mut desk = desk(ui, value);
    front(&mut desk);
    desk.settle();

    // When
    let line = words(&desk);
    desk.does(ShowNews);
    let rows = listed(&desk);
    desk.press("escape", "escape");
    desk.settle();
    next(&mut desk);

    // Then
    assert_eq!(line.as_deref(), Some("1 of 1 · Claude Code is done · checkout"));
    assert_eq!(rows, [("Claude Code is done".to_owned(), "shop / checkout".to_owned())]);
    assert_eq!(desk.selected(), "ws_3");
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_3"))));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_saved_unknown_pull_when_new_news_comes_then_later_keeps_the_unknown() {
    // Given
    let mut ui = left(42);
    ui.reminder = Reminder {
        stage: Stage::PutOff,
        told: Vec::new(),
        told_unknown: vec![WorkspaceId::new("ws_3")],
        going: None,
        over: Vec::new(),
    };
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut desk = desk(ui, value);
    desk.settle();
    assert_eq!(stage(&desk), Stage::Card);
    assert!(listed(&desk).iter().any(|(what, where_)| what == "Pull request not known" && where_ == "shop / checkout"));

    // When
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();

    // Then
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(2)));
    assert_eq!(listed(&desk).len(), 2);
    assert!(listed(&desk).iter().any(|(what, _)| what == "Pull request not known"));
}

#[test]
fn given_put_off_failed_check_when_its_rerun_is_active_then_it_stays_and_says_it_is_not_finished() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let mut value = busy();
    let mut session = value["sessions"][0].clone();
    session["id"] = json!("se_5");
    session["workspace"] = json!("ws_2");
    value["sessions"].as_array_mut().unwrap().push(session);
    value["news"] = json!({"events": [event_at("ws_2", json!("check"), json!("check_failed"), failed_at)]});
    value["checks"] = json!([{
        "workspace": "ws_2", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_2", "session": "se_5", "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    value["checks"][0]["stage"] = json!("checking");
    desk.learns(value);
    desk.does(ShowNews);
    desk.is_asked();
    let before = shown(&desk);

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("The check is not finished yet"));
    assert_eq!(shown(&desk), before);
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));
}

#[test]
fn given_walk_from_removed_worktree_when_destination_opened_after_move_then_line_and_review_use_it() {
    // Given
    let mut value = busy();
    let at = value["agents"][2]["status"]["since"].as_u64().unwrap();
    let old: kw_core::absence::Event =
        serde_json::from_value(event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::Line, going: Some(Going::new(vec![Entry::Event(old)])), ..Reminder::default() };
    value["agents"][2]["workspace"] = json!("ws_2");
    value["news"] = json!({"events": [event_at("ws_2", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)]});
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    value["sessions"].as_array_mut().unwrap().retain(|session| session["id"] != json!("se_4"));
    let mut desk = desk_with(ui, value.clone(), answers_any_digest(Digest { uncommitted: 1, ..Digest::default() }));
    front(&mut desk);
    desk.settle();
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();
    value["news"] = json!({"events": []});
    desk.learns(value);

    // When
    let line = words(&desk);
    desk.does(ShowNews);
    let rows = listed(&desk);
    desk.press("escape", "escape");
    desk.settle();
    next(&mut desk);
    wait_for(&mut desk.cx, "the review", |cx| {
        desk.store.read_with(cx, |store, _| {
            store.layout().is_some_and(|layout| layout.tabs().any(|tab| matches!(tab.content, Content::Review(_))))
        })
    });

    // Then
    assert_eq!(line.as_deref(), Some("1 of 1 · Claude Code is done · fix-login"));
    assert_eq!(rows, [("Claude Code is done".to_owned(), "shop / fix-login".to_owned())]);
    assert_eq!(desk.selected(), "ws_2");
    assert_eq!(shown(&desk), Some(Content::Review(Scope::Uncommitted)));
}

#[test]
fn given_put_off_completion_when_agent_moved_and_finished_again_then_current_worktree_shows_it() {
    // Given
    let at = now() - 10 * MINUTE;
    let mut value = busy();
    value["news"] = json!({"events": [event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), at)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();

    // When
    value["agents"][2]["workspace"] = json!("ws_2");
    value["news"] =
        json!({"events": [event_at("ws_2", json!({"agent": "ag_3"}), json!({"done": "claude"}), at + MINUTE)]});
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    value["sessions"].as_array_mut().unwrap().retain(|session| session["id"] != json!("se_4"));
    desk.learns(value);

    // Then
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));
    assert_eq!(listed(&desk), [("Claude Code is done".to_owned(), "shop / fix-login".to_owned())]);
}

#[test]
fn given_put_off_conflict_when_resolved_elsewhere_then_opening_it_says_it_is_gone() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_2", json!({"conflict": "ws_3"}), json!("conflict"), 10)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    value["news"] = json!({"events": []});
    value["conflicts"] = json!([{
        "project": "pr_1", "base": "refs/remotes/origin/main", "looked_at": ["ws_2", "ws_3"], "blind": [],
        "clashes": [],
    }]);
    desk.learns(value);
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("That entry is no longer there"));
    assert!(!desk.tabs().iter().any(|tab| tab == "merges"), "{:?}", desk.tabs());
}

#[test]
fn given_put_off_conflict_when_findings_are_missing_then_opening_it_keeps_the_step() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_2", json!({"conflict": "ws_3"}), json!("conflict"), 10)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    value["news"] = json!({"events": []});
    desk.learns(value);
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble, None);
    assert!(desk.tabs().iter().any(|tab| tab == "merges"), "{:?}", desk.tabs());
}

#[test]
fn given_put_off_conflict_when_a_side_is_blind_then_opening_it_keeps_the_step() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_2", json!({"conflict": "ws_3"}), json!("conflict"), 10)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    value["news"] = json!({"events": []});
    value["conflicts"] = json!([{
        "project": "pr_1", "base": "refs/remotes/origin/main", "looked_at": ["ws_2"],
        "blind": [{"workspace": "ws_3", "why": "the folder is gone"}], "clashes": [],
    }]);
    desk.learns(value);
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble, None);
    assert!(desk.tabs().iter().any(|tab| tab == "merges"), "{:?}", desk.tabs());
}

#[test]
fn given_finished_agent_in_a_gone_worktree_without_a_terminal_when_the_folder_returns_then_it_opens() {
    // Given
    let base = busy();
    let session = base["sessions"][3].clone();
    let mut value = base;
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    value["workspaces"][3]["present"] = json!(false);
    value["sessions"].as_array_mut().unwrap().retain(|session| session["id"] != json!("se_4"));
    let mut desk = desk_with(left(42), value.clone(), answers_any_digest(Digest::default()));
    front(&mut desk);

    // When
    next(&mut desk);

    // Then
    assert_eq!(desk.daemon.count(|request| is_digest_for(request, "ws_4")), 0);
    assert_eq!(words(&desk).as_deref(), Some("1 step left to look at again"));
    assert!(!seen(&desk).iter().any(|one| one.contains("done")), "{:?}", seen(&desk));

    // The folder returns, and the next walk offers it again.
    value["workspaces"][3]["present"] = json!(true);
    value["sessions"].as_array_mut().unwrap().push(session);
    desk.learns(value);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));
    next(&mut desk);
    wait_for(&mut desk.cx, "the terminal", |cx| desk.store.read_with(cx, |store, _| shows_terminal(store, "se_4")));

    assert_eq!(desk.selected(), "ws_4");
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_4"))));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_finished_agent_in_a_gone_worktree_when_its_terminal_remains_then_it_opens_without_git() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    value["workspaces"][3]["present"] = json!(false);
    let mut desk = desk(left(42), value);
    front(&mut desk);

    // When
    next(&mut desk);
    wait_for(&mut desk.cx, "the terminal", |cx| desk.store.read_with(cx, |store, _| shows_terminal(store, "se_4")));

    // Then
    assert_eq!(desk.daemon.count(|request| is_digest_for(request, "ws_4")), 0);
    assert_eq!(desk.selected(), "ws_4");
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_4"))));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
    assert!(seen(&desk).iter().any(|one| one.contains("done")), "{:?}", seen(&desk));
}

#[test]
fn given_put_off_with_every_entry_looked_at_when_new_news_comes_then_it_is_listed_and_visited_again() {
    // Given
    let mut value = eventful();
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_3"), cx));
    desk.settle();
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_4"), cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk), listed(&desk)), (Stage::Idle, None, Vec::new()));

    // When
    let at = now() - 5 * MINUTE;
    value["news"] = json!({"events": [event_at("ws_1", json!("check"), json!("check_failed"), at)]});
    value["checks"] = json!([{
        "workspace": "ws_1", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_1", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": at - 1, "took": 1, "swap": null, "tests": [],
        },
    }]);
    desk.learns(value);

    // Then
    assert_eq!((stage(&desk), words(&desk)), (Stage::Idle, None));
    assert_eq!(listed(&desk), [("The check has failed".to_owned(), "shop / main".to_owned())]);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_put_off_reopened_when_a_pull_request_answer_brings_news_then_the_card_returns_with_both() {
    // Given
    let old_at = now() - 50 * MINUTE;
    let old_json = event_at("ws_1", json!("check"), json!("check_failed"), old_at);
    let old: kw_core::absence::Event = serde_json::from_value(old_json.clone()).unwrap();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told: vec![old], ..Reminder::default() };
    let mut value = with_pull();
    value["news"] = json!({"events": [old_json.clone()], "open_pulls": ["ws_3"]});
    let mut desk = desk_with(ui, value.clone(), |request| {
        is_about_pull(request).then_some(Ok(Reply::PullRequest(PullAnswer::None)))
    });
    desk.settle();
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the pull request question", |_| daemon.asked(is_about_pull));
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));

    // When
    let merged = event_at("ws_3", json!({"pull": 1}), json!({"pull": "merged"}), now() - 10 * MINUTE);
    value["news"] = json!({"events": [old_json, merged], "open_pulls": []});
    desk.learns(value);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(unlooked(&desk), None);
    let rows = listed(&desk);
    assert!(
        rows.iter().any(|(what, place)| what.starts_with("Pull request merged") && place == "shop / checkout"),
        "{rows:?}"
    );
    assert!(rows.iter().any(|(what, place)| what == "The check has failed" && place == "shop / main"), "{rows:?}");
    let line = words(&desk).unwrap();
    assert!(line.contains("1 pull request changed") && line.contains("1 check failed"), "{line}");
}

/// Git cannot answer for the notes worktree, and answers clean for the others.
fn digest_fails_ws4_only(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Digest, workspace } if workspace.as_str() == "ws_4" => {
            Some(Err(Failure::new(FailureKind::Unavailable, "git did not answer")))
        }
        Request::Look { look: Look::Digest, .. } => Some(Ok(Reply::Digest(Digest::default()))),
        _ => None,
    }
}

#[test]
fn given_finished_agent_when_the_digest_keeps_failing_then_the_next_step_leaves_it_behind() {
    // Given
    let failing_at = now() - 10 * MINUTE;
    let older_at = now() - 15 * MINUTE;
    let mut value = busy();
    let mut session = value["sessions"][0].clone();
    session["id"] = json!("se_5");
    value["sessions"].as_array_mut().unwrap().push(session);
    let mut agent = value["agents"][0].clone();
    agent["id"] = json!("ag_5");
    agent["kind"] = json!("codex");
    agent["session"] = json!("se_5");
    agent["status"]["activity"] = json!({"done": "completed"});
    agent["status"]["since"] = json!(older_at);
    value["agents"].as_array_mut().unwrap().push(agent);
    value["news"] = json!({"events": [
        event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), failing_at),
        event_at("ws_2", json!({"agent": "ag_5"}), json!({"done": "codex"}), older_at),
    ]});
    let mut desk = desk_with(left(42), value, digest_fails_ws4_only);
    front(&mut desk);

    // When
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the failed digest", |_| daemon.asked(is_digest_of_ws4));
    desk.pass(100);
    assert_eq!(words(&desk).as_deref(), Some("1 of 2 · Claude Code is done · main"));
    next(&mut desk);
    wait_for(&mut desk.cx, "the second terminal", |cx| {
        desk.store.read_with(cx, |store, _| shows_terminal(store, "se_5"))
    });

    // Then
    assert_eq!(daemon.count(is_digest_of_ws4), 1);
    assert_eq!(desk.selected(), "ws_2");
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_5"))));
    assert_eq!(words(&desk).as_deref(), Some("1 step left to look at again"));
    assert!(seen(&desk).iter().any(|one| one.contains("Codex is done")), "{:?}", seen(&desk));
    assert!(!seen(&desk).iter().any(|one| one.contains("Claude Code is done")), "{:?}", seen(&desk));
}

#[test]
fn given_put_off_failed_check_when_only_its_terminal_was_restarted_then_it_opens() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let mut value = busy();
    let mut session = value["sessions"][0].clone();
    session["id"] = json!("se_5");
    session["workspace"] = json!("ws_2");
    value["sessions"].as_array_mut().unwrap().push(session);
    value["news"] = json!({"events": [event_at("ws_2", json!("check"), json!("check_failed"), failed_at)]});
    value["checks"] = json!([{
        "workspace": "ws_2", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_2", "session": "se_5", "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let mut desk = desk(left(42), value);
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    desk.does(ShowNews);
    desk.is_asked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned()), None);
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_5"))));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_failed_check_when_its_rerun_is_active_then_next_leaves_it_behind_on_the_next_press() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let passed_at = at - 9 * MINUTE;
    let mut value = busy();
    let mut session = value["sessions"][0].clone();
    session["id"] = json!("se_5");
    session["workspace"] = json!("ws_2");
    value["sessions"].as_array_mut().unwrap().push(session);
    value["news"] = json!({"events": [
        event_at("ws_2", json!("check"), json!("check_failed"), failed_at),
        event_at("ws_1", json!("check"), json!("check_passed"), passed_at),
    ]});
    value["checks"] = json!([
        {
            "workspace": "ws_2", "standing": "fresh", "stage": "checking",
            "evidence": {
                "workspace": "ws_2", "session": "se_5", "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
                "tests": [],
            },
        },
        {
            "workspace": "ws_1", "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": "ws_1", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": "passed", "began": passed_at - 1, "took": 1, "swap": null,
                "tests": [],
            },
        },
    ]);
    let mut desk = desk(left(42), value);
    front(&mut desk);

    // When
    next(&mut desk);
    let first = (desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned()), words(&desk));
    next(&mut desk);

    // Then
    assert_eq!(first.0.as_deref(), Some("The check is not finished yet"));
    assert_eq!(first.1.as_deref(), Some("1 of 2 · The check has failed · fix-login"));
    assert_eq!(words(&desk).as_deref(), Some("1 step left to look at again"));
}

#[test]
fn given_finished_agent_when_the_digest_fails_then_later_and_a_new_walk_ask_again() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut desk = desk_with(left(42), value, digest_fails);
    front(&mut desk);

    // When
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the failed digest", |_| daemon.asked(is_digest_of_ws4));
    desk.pass(100);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    let put_off = (stage(&desk), unlooked(&desk));
    desk.answers(answers_any_digest(Digest::default()));
    next(&mut desk);
    wait_for(&mut desk.cx, "the terminal", |cx| desk.store.read_with(cx, |store, _| shows_terminal(store, "se_4")));

    // Then
    assert_eq!(put_off, (Stage::PutOff, Some(1)));
    assert_eq!(daemon.count(is_digest_of_ws4), 2);
    assert_eq!(desk.selected(), "ws_4");
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_4"))));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_put_off_when_its_worktree_is_removed_then_later_news_is_listed_again() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!("check"), json!("check_failed"), 10)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));

    // When
    let at = now() - 5 * MINUTE;
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    value["news"] = json!({"events": [event_at("ws_1", json!("check"), json!("check_failed"), at)]});
    value["checks"] = json!([{
        "workspace": "ws_1", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_1", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": at - 1, "took": 1, "swap": null, "tests": [],
        },
    }]);
    desk.learns(value);

    // Then
    assert_eq!((stage(&desk), unlooked(&desk), words(&desk)), (Stage::Idle, None, None));
    assert_eq!(listed(&desk), [("The check has failed".to_owned(), "shop / main".to_owned())]);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_reopened_put_off_when_its_worktree_is_opened_then_later_news_has_no_old_away_line() {
    // Given
    let old_at = now() - 50 * MINUTE;
    let old_json = event_at("ws_1", json!("check"), json!("check_failed"), old_at);
    let old: kw_core::absence::Event = serde_json::from_value(old_json.clone()).unwrap();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told: vec![old], ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": [old_json]});
    let mut desk = desk(ui, value.clone());
    desk.settle();
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_1"), cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::Idle, None));

    // When
    value["news"] = json!({"events": [event("ws_2", json!("check"), json!("check_failed"), 5)]});
    desk.learns(value);

    // Then
    assert_eq!((stage(&desk), words(&desk)), (Stage::Idle, None));
    assert_eq!(listed(&desk), [("The check has failed".to_owned(), "shop / fix-login".to_owned())]);
}

/// Git cannot count commits because there is no base it can compare with.
fn unknown_base_digest(request: &Request) -> Option<Result<Reply, Failure>> {
    matches!(request, Request::Look { look: Look::Digest, .. })
        .then(|| Ok(Reply::Digest(Digest { base: BaseState::Unknown, ..Digest::default() })))
}

/// Looking up the base failed, while the rest of the digest is there.
fn failed_base_digest(request: &Request) -> Option<Result<Reply, Failure>> {
    matches!(request, Request::Look { look: Look::Digest, .. })
        .then(|| Ok(Reply::Digest(Digest { base: BaseState::Failed, ..Digest::default() })))
}

/// A repository that has no commits yet.
fn no_commits_digest(request: &Request) -> Option<Result<Reply, Failure>> {
    matches!(request, Request::Look { look: Look::Digest, .. }).then(|| {
        Ok(Reply::Digest(Digest { branch: Some("main".into()), base: BaseState::NoCommits, ..Digest::default() }))
    })
}

#[test]
fn given_finished_agent_when_a_failed_step_is_left_behind_then_a_later_walk_asks_again() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut desk = desk_with(left(42), value, digest_fails);
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the failed digest", |_| daemon.asked(is_digest_of_ws4));
    desk.pass(100);

    // When
    next(&mut desk);
    let after_skip = (words(&desk), listed(&desk));

    // Then
    assert_eq!(
        after_skip,
        (
            Some("1 step left to look at again".to_owned()),
            vec![("Claude Code is done".to_owned(), "notes / main".to_owned())]
        )
    );
    assert_eq!(daemon.count(is_digest_of_ws4), 1);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));
    desk.answers(answers_any_digest(Digest::default()));
    next(&mut desk);
    wait_for(&mut desk.cx, "the terminal", |cx| desk.store.read_with(cx, |store, _| shows_terminal(store, "se_4")));
    assert_eq!(daemon.count(is_digest_of_ws4), 2);
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_4"))));
}

#[test]
fn given_walk_with_an_agent_question_when_going_to_the_agent_then_its_step_is_done() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let permission_at = at - 20 * MINUTE;
    let check_json = event_at("ws_2", json!("check"), json!("check_failed"), failed_at);
    let permission_json = event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), permission_at);
    let check_event: kw_core::absence::Event = serde_json::from_value(check_json.clone()).unwrap();
    let permission_event: kw_core::absence::Event = serde_json::from_value(permission_json.clone()).unwrap();
    let mut value = busy();
    value["news"] = json!({"events": [permission_json, check_json]});
    value["checks"] = json!([{
        "workspace": "ws_2", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_2", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let mut ui = left(42);
    ui.reminder = Reminder {
        stage: Stage::Line,
        going: Some(Going::new(vec![Entry::Event(check_event), Entry::Event(permission_event)])),
        ..Reminder::default()
    };
    let mut desk = desk(ui, value);
    desk.settle();
    assert_eq!(words(&desk).as_deref(), Some("1 of 2 · The check has failed · fix-login"));

    // When
    desk.does(kw_gui::shell::NextWaiting);
    desk.settle();

    // Then
    assert_eq!(desk.selected(), "ws_3");
    assert_eq!(words(&desk).as_deref(), Some("1 of 2 · The check has failed · fix-login"));
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_finished_agent_whose_base_is_unknown_when_opened_without_terminal_then_it_is_not_over() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    value["sessions"].as_array_mut().unwrap().retain(|session| session["id"] != json!("se_4"));
    let mut desk = desk_with(left(42), value, unknown_base_digest);
    front(&mut desk);

    // When
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));
    desk.pass(100);

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("Its branch has no base to compare its commits with"));
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main"));
    assert!(!seen(&desk).iter().any(|one| one.contains("done")), "{:?}", seen(&desk));
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));
}

#[test]
fn given_finished_agent_when_base_lookup_failed_then_entry_stays_unopened_and_says_so() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut desk = desk_with(left(42), value, failed_base_digest);
    front(&mut desk);

    // When
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));
    desk.pass(100);

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble.as_deref(), Some("Its branch could not be compared with its base"));
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main"));
    assert!(!seen(&desk).iter().any(|one| one.contains("done")), "{:?}", seen(&desk));
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));
}

#[test]
fn given_saved_put_off_opened_without_front_when_news_comes_before_front_then_front_shows_the_card() {
    // Given
    let old_json = event("ws_2", json!("check"), json!("check_failed"), 15);
    let old: kw_core::absence::Event = serde_json::from_value(old_json.clone()).unwrap();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told: vec![old], ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": [old_json.clone()]});
    let mut desk = desk(ui, value.clone());
    desk.settle();
    assert_eq!(stage(&desk), Stage::PutOff);

    // When
    let new_at = now() + MINUTE;
    value["news"] = json!({"events": [
        old_json,
        event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), new_at),
    ]});
    desk.learns(value);
    let before_front = stage(&desk);
    desk.store.update(&mut desk.cx, |store, cx| store.note(Sign::Front, new_at, cx));
    desk.settle();

    // Then
    assert_eq!(before_front, Stage::PutOff);
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(listed(&desk).len(), 2);
}

#[test]
fn given_put_off_completion_in_a_session_worktree_when_that_worktree_is_opened_then_count_drops() {
    // Given
    let old: kw_core::absence::Event =
        serde_json::from_value(event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)).unwrap();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told: vec![old], ..Reminder::default() };
    let mut value = busy();
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    value["agents"][2]["workspace"] = Value::Null;
    value["agents"][2]["session"] = json!("se_1");
    value["news"] = json!({"events": []});
    let mut desk = desk(ui, value);
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();

    // Then
    assert_eq!((stage(&desk), unlooked(&desk), listed(&desk)), (Stage::Idle, None, Vec::new()));
}

#[test]
fn given_put_off_entry_removed_while_closed_when_window_returns_then_it_is_dropped_and_later_news_shows() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!("check"), json!("check_failed"), 10)]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(1)));
    note(&mut desk, Sign::Closed, 1);
    value["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != json!("ws_4"));
    value["news"] = json!({"events": []});
    desk.learns(value.clone());

    // When
    note(&mut desk, Sign::Front, 2);

    // Then
    assert_eq!((stage(&desk), unlooked(&desk), listed(&desk)), (Stage::Idle, None, Vec::new()));
    value["news"] = json!({"events": [event("ws_1", json!("check"), json!("check_failed"), 1)]});
    desk.learns(value);
    assert_eq!(listed(&desk), [("The check has failed".to_owned(), "shop / main".to_owned())]);
}

#[test]
fn given_finished_agent_in_an_unborn_repository_when_opened_without_terminal_then_it_is_over() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    value["sessions"].as_array_mut().unwrap().retain(|session| session["id"] != json!("se_4"));
    let mut desk = desk_with(left(42), value, no_commits_digest);
    front(&mut desk);

    // When
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));
    desk.pass(100);

    // Then
    assert_eq!(desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned()), None);
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main · no longer there"));
    assert!(!seen(&desk).iter().any(|one| one.contains("done")), "{:?}", seen(&desk));
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_put_off_when_user_returns_from_another_app_after_ten_minutes_then_a_card_comes() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.store.update(&mut desk.cx, Store::put_off_news);
    desk.settle();
    assert_eq!(stage(&desk), Stage::PutOff);

    // When
    note(&mut desk, Sign::Back, 1);
    note(&mut desk, Sign::Front, 12);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert!(words(&desk).is_some());
    assert_eq!(unlooked(&desk), None);
}

#[test]
fn given_walk_in_progress_when_user_returns_from_another_app_after_ten_minutes_then_a_card_comes() {
    // Given
    let mut desk = desk(left(42), five());
    front(&mut desk);
    next(&mut desk);
    assert_eq!(stage(&desk), Stage::Line);

    // When
    note(&mut desk, Sign::Back, 1);
    note(&mut desk, Sign::Front, 12);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    let line = words(&desk).unwrap_or_default();
    assert!(!line.contains(" of "), "{line}");
}

#[test]
fn given_finished_walk_on_screen_when_the_agent_keeps_asking_then_typing_does_not_grow_the_walk() {
    // Given
    let first_at = now() - 20 * MINUTE;
    let mut value = busy();
    value["news"] = json!({"events": [
        event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), first_at),
    ]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));

    // When
    let later_at = now() + 5_000;
    value["news"] = json!({"events": [
        event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), first_at),
        event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), later_at),
    ]});
    desk.learns(value);
    let before = words(&desk);
    desk.store.update(&mut desk.cx, |store, cx| store.note_with(Sign::Input, now() + 10_000, true, cx));
    desk.settle();

    // Then
    assert_eq!(before.as_deref(), Some("2 of 2 · Codex asks for permission · checkout"));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
    desk.store.update(&mut desk.cx, Store::put_off_news);
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::Idle, None));
}

#[test]
fn given_over_permission_when_a_newer_permission_comes_then_next_opens_it_instead_of_skipping() {
    // Given
    let mut value = busy();
    value["agents"][0]["status"]["activity"] = json!({"needs_you": "question"});
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
        event("ws_2", json!({"agent": "ag_1"}), json!({"question": "claude"}), 10),
    ]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    next(&mut desk);
    value["agents"][1]["status"]["activity"] = json!("working");
    value["news"] = json!({"events": []});
    desk.learns(value.clone());
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("2 of 2 · Codex asks for permission · checkout · no longer there"));

    // When
    value["agents"][1]["status"]["activity"] = json!({"needs_you": "permission"});
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 10),
    ]});
    desk.learns(value);
    let replaced = words(&desk);
    next(&mut desk);

    // Then
    assert_eq!(replaced.as_deref(), Some("2 of 2 · Codex asks for permission · checkout"));
    assert_eq!(desk.selected(), "ws_3");
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
    assert!(seen(&desk).iter().any(|one| one == "ws_3"), "{:?}", seen(&desk));
}

#[test]
fn given_finished_agent_when_the_user_types_before_git_answers_then_the_late_answer_is_ignored() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(held)));
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_2"));
    let digest = Digest { uncommitted: 1, ..Digest::default() };
    let mut desk = desk_with(ui, value, held_digest(gate, digest));
    desk.opened("se_1");
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));

    // When
    desk.write("x");
    drop(release);
    wait_for(&mut desk.cx, "the answer", |_| daemon.open_requests.load(std::sync::atomic::Ordering::SeqCst) == 0);
    desk.pass(100);

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert!(!has_review(&desk));
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Claude Code is done · main"));
}

#[test]
fn given_failed_walk_step_left_behind_when_window_reopens_then_it_is_still_told() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let saved: Arc<Mutex<Option<Ui>>> = Arc::new(Mutex::new(None));
    let mut first = desk_with(left(42), value.clone(), saver_with(saved.clone(), digest_fails));
    front(&mut first);
    next(&mut first);
    let daemon = first.daemon.clone();
    wait_for(&mut first.cx, "the failed digest", |_| daemon.asked(is_digest_of_ws4));
    first.pass(100);
    next(&mut first);
    assert_eq!(words(&first).as_deref(), Some("1 step left to look at again"));
    first.pass(600);
    wait_for(&mut first.cx, "the saved walk", |_| {
        saved.lock().unwrap().as_ref().is_some_and(|ui| ui.reminder.going.as_ref().is_some_and(Going::is_finished))
    });
    let ui = saved.lock().unwrap().clone().unwrap();

    // When
    note(&mut first, Sign::Closed, 1);
    note(&mut first, Sign::Front, 2);
    let mut reopened = desk(ui, value);
    reopened.settle();
    let still_told =
        |desk: &Desk| listed(desk).iter().any(|(what, place)| what == "Claude Code is done" && place == "notes / main");
    let before_front =
        (stage(&reopened), still_told(&reopened), words(&reopened).is_some_and(|line| line.contains("1 done")));
    front(&mut reopened);

    // Then
    assert_eq!(stage(&first), Stage::Card);
    assert!(still_told(&first), "{:?}", listed(&first));
    assert_eq!(before_front, (Stage::Card, true, true));
    assert_eq!(stage(&reopened), Stage::Card);
    assert!(still_told(&reopened), "{:?}", listed(&reopened));
}

#[test]
fn given_refused_check_walk_step_left_behind_when_window_reopens_then_it_is_still_told() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let mut value = busy();
    let mut session = value["sessions"][0].clone();
    session["id"] = json!("se_5");
    session["workspace"] = json!("ws_2");
    value["sessions"].as_array_mut().unwrap().push(session);
    value["news"] = json!({"events": [event_at("ws_2", json!("check"), json!("check_failed"), failed_at)]});
    value["checks"] = json!([{
        "workspace": "ws_2", "standing": "fresh", "stage": "checking",
        "evidence": {
            "workspace": "ws_2", "session": "se_5", "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let mut desk = desk(left(42), value);
    front(&mut desk);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · The check has failed · fix-login"));
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("1 step left to look at again"));

    // When
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Front, 2);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(listed(&desk), [("The check has failed".to_owned(), "shop / fix-login".to_owned())]);
}

#[test]
fn given_two_entries_in_one_worktree_when_the_daemon_drops_them_after_opening_then_a_skipped_step_returns() {
    // Given
    let at = now();
    let failed_at = at - 10 * MINUTE;
    let done_at = at - 5 * MINUTE;
    let mut value = busy();
    value["agents"][2]["status"]["since"] = json!(done_at);
    value["news"] = json!({"events": [
        event_at("ws_4", json!("check"), json!("check_failed"), failed_at),
        event_at("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), done_at),
    ]});
    value["checks"] = json!([{
        "workspace": "ws_4", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_4", "session": null, "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let mut desk = desk_with(left(42), value.clone(), digest_fails);
    front(&mut desk);
    next(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the failed digest", |_| daemon.asked(is_digest_of_ws4));
    desk.pass(100);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("1 step left to look at again"));

    // When the daemon has dropped both events because the worktree was seen:
    value["news"] = json!({"events": []});
    value["checks"] = json!([{
        "workspace": "ws_4", "standing": "fresh", "stage": null, "evidence": null,
    }]);
    desk.learns(value);
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Front, 2);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(listed(&desk), [("Claude Code is done".to_owned(), "notes / main".to_owned())]);
}

#[test]
fn given_finished_walk_with_a_skipped_step_when_next_is_pressed_then_it_retries_and_opens() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut desk = desk_with(left(42), value, digest_fails);
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the failed digest", |_| daemon.asked(is_digest_of_ws4));
    desk.pass(100);
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("1 step left to look at again"));
    assert_eq!(listed(&desk), [("Claude Code is done".to_owned(), "notes / main".to_owned())]);

    // When
    desk.answers(answers_any_digest(Digest::default()));
    next(&mut desk);
    wait_for(&mut desk.cx, "the terminal", |cx| desk.store.read_with(cx, |store, _| shows_terminal(store, "se_4")));

    // Then
    assert_eq!(daemon.count(is_digest_of_ws4), 2);
    assert_eq!(desk.selected(), "ws_4");
    assert_eq!(shown(&desk), Some(Content::Terminal(kw_core::id::SessionId::new("se_4"))));
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_put_off_unknown_pull_when_reply_precedes_state_then_a_stale_state_keeps_it_until_the_new_state() {
    // Given
    let pull = WorkspaceId::new("ws_3");
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told_unknown: vec![pull], ..Reminder::default() };
    let mut value = with_pull();
    value["revision"] = json!(1);
    value["news"] = json!({"events": [], "open_pulls": ["ws_3"]});
    let answer = |request: &Request| {
        is_about_pull(request).then_some(Ok(Reply::PullRequestAt { answer: PullAnswer::None, revision: 5 }))
    };
    let mut desk = desk_with(ui, value.clone(), answer);
    front(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the pull request question", |_| daemon.asked(is_about_pull));
    desk.pass(100);
    assert_eq!(unlooked(&desk), Some(1));

    // When a state older than the reply arrives:
    let mut stale = value.clone();
    stale["revision"] = json!(4);
    desk.learns(stale);
    let while_stale = (stage(&desk), unlooked(&desk), listed(&desk));

    // Then it waits, and the newer state replaces the unknown with the merge news.
    assert_eq!(
        while_stale,
        (Stage::PutOff, Some(1), vec![("Pull request not known".to_owned(), "shop / checkout".to_owned())])
    );
    let merged = event("ws_3", json!({"pull": 1}), json!({"pull": "merged"}), 1);
    value["revision"] = json!(5);
    value["news"] = json!({"events": [merged], "open_pulls": []});
    desk.learns(value);
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the merged news", |cx| {
        shell.read_with(cx, |shell, cx| {
            let rows = shell.news_listed(cx);
            rows.iter().any(|(what, place)| what.starts_with("Pull request merged") && place == "shop / checkout")
                && !rows.iter().any(|(what, _)| what.starts_with("Pull request not known"))
        })
    });
    assert_eq!(stage(&desk), Stage::Card);
}

#[test]
fn given_permission_from_a_gone_agent_when_going_through_then_it_is_over() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 10),
    ]});
    value["agents"].as_array_mut().unwrap().remove(1);
    let mut desk = desk(left(42), value);
    front(&mut desk);

    // When
    next(&mut desk);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Codex asks for permission · checkout · no longer there"));
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
    assert_eq!(desk.selected(), "ws_2");
}

#[test]
fn given_saved_put_off_with_a_stale_question_when_the_app_starts_in_front_then_the_new_card_drops_it() {
    // Given
    let stale: kw_core::absence::Event =
        serde_json::from_value(event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20)).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::PutOff, told: vec![stale], told_unknown: Vec::new(), going: None, over: Vec::new() };
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let mut desk = desk(ui, value);

    // When
    desk.settle();
    front(&mut desk);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(listed(&desk), [("Claude Code is done".to_owned(), "notes / main".to_owned())]);
}

#[test]
fn given_saved_put_off_with_a_stale_question_when_new_news_promotes_it_then_the_card_drops_it() {
    // Given
    let stale: kw_core::absence::Event =
        serde_json::from_value(event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 30)).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::PutOff, told: vec![stale], told_unknown: Vec::new(), going: None, over: Vec::new() };
    let mut value = busy();
    value["news"] = json!({"events": []});
    let mut desk = desk(ui, value.clone());
    desk.settle();
    front(&mut desk);
    let before = (stage(&desk), listed(&desk));

    // When
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    desk.learns(value);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(before.0, Stage::PutOff);
    assert_eq!(listed(&desk), [("Claude Code is done".to_owned(), "notes / main".to_owned())]);
}

#[test]
fn given_put_off_unknown_pull_when_an_old_reply_has_no_revision_then_a_fresh_state_settles_it() {
    // Given
    let pull = WorkspaceId::new("ws_3");
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told_unknown: vec![pull], ..Reminder::default() };
    let mut value = with_pull();
    value["revision"] = json!(1);
    value["news"] = json!({"events": [], "open_pulls": ["ws_3"]});
    let merged = event("ws_3", json!({"pull": 1}), json!({"pull": "merged"}), 1);
    let mut fresh = with_pull();
    fresh["revision"] = json!(5);
    fresh["news"] = json!({"events": [merged], "open_pulls": []});
    let fresh = state(fresh);
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(Some(held));
    let mut desk = desk_with(ui, value, answers_old_pull_until_released(fresh, held));
    desk.pass(100);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the pull request question", |_| daemon.asked(is_about_pull));
    drop(release);

    // When the old reply asks for a state built after its answer:
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the merged news", |cx| {
        shell.read_with(cx, |shell, cx| {
            shell
                .news_listed(cx)
                .iter()
                .any(|(what, place)| what.starts_with("Pull request merged") && place == "shop / checkout")
        })
    });

    // Then
    assert_eq!(stage(&desk), Stage::Card);
}

#[test]
fn given_finished_agent_step_after_its_worktree_was_opened_when_next_then_git_is_asked_for_review() {
    // Given
    let at = now();
    let failed_at = at - 25 * MINUTE;
    let mut value = busy();
    value["agents"][0]["status"] = json!({
        "activity": "working", "source": "hook", "since": at - 5 * MINUTE, "seen": false, "updated": at,
    });
    value["news"] = json!({"events": [
        event_at("ws_2", json!("check"), json!("check_failed"), failed_at),
        event_at("ws_2", json!({"agent": "ag_1"}), json!({"done": "claude"}), at - 20 * MINUTE),
    ]});
    value["checks"] = json!([{
        "workspace": "ws_2", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_2", "session": "se_2", "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let mut desk =
        desk_with(left(42), value.clone(), answers_any_digest(Digest { uncommitted: 2, ..Digest::default() }));
    front(&mut desk);

    // When the first step opens the shared worktree and the daemon drops its news, then Next opens the done step:
    next(&mut desk);
    value["news"] = json!({"events": []});
    desk.learns(value);
    next(&mut desk);
    wait_for(&mut desk.cx, "the review", |cx| {
        desk.store.read_with(cx, |store, _| {
            store.layout().is_some_and(|layout| layout.tabs().any(|tab| matches!(tab.content, Content::Review(_))))
        })
    });

    // Then
    assert_eq!(desk.selected(), "ws_2");
    assert_eq!(shown(&desk), Some(Content::Review(Scope::Uncommitted)));
}

#[test]
fn given_folded_project_with_a_put_off_unknown_pull_when_network_returns_then_github_is_asked_again() {
    // Given
    let ui = Ui { collapsed: [kw_core::id::ProjectId::new("pr_1")].into(), ..left(42) };
    let mut desk = desk_with(ui, with_pull(), |request| {
        let is_about_any = matches!(request, Request::Look { look: Look::PullRequest, .. });
        is_about_any.then_some(Err(Failure::new(FailureKind::Unavailable, "no network")))
    });
    front(&mut desk);
    desk.pass(70_000);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    let before = desk.daemon.count(is_about_pull);

    // When the network works again and time passes:
    desk.answers(|request| {
        is_about_pull(request).then_some(Ok(Reply::PullRequestAt { answer: PullAnswer::None, revision: 5 }))
    });
    desk.pass(600_000);

    // Then
    assert!(desk.daemon.count(is_about_pull) > before);
}

#[test]
fn given_two_steps_in_one_worktree_when_next_opens_it_then_the_walk_is_saved_before_the_daemon_hears_it() {
    // Given
    let failed_at = now() - 25 * MINUTE;
    let mut value = busy();
    value["news"] = json!({"events": [
        event_at("ws_2", json!("check"), json!("check_failed"), failed_at),
        event("ws_2", json!({"agent": "ag_1"}), json!({"done": "claude"}), 20),
    ]});
    value["checks"] = json!([{
        "workspace": "ws_2", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_2", "session": "se_2", "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let mut desk = desk(left(42), value);
    front(&mut desk);

    // When
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the worktree seen", |_| daemon.asked(sees_worktree_ws2));

    // Then
    let requests = desk.daemon.requests.lock().unwrap();
    let saved = requests.iter().rposition(saves_walk_with_two_steps);
    let seen = requests.iter().position(sees_worktree_ws2);
    assert!(saved.is_some() && seen.is_some() && saved < seen, "{requests:?}");
}

#[test]
fn given_missing_folder_with_a_put_off_unknown_pull_when_network_returns_then_it_is_not_asked() {
    // Given
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::PutOff, told_unknown: vec![WorkspaceId::new("ws_3")], ..Reminder::default() };
    let mut value = with_pull();
    value["revision"] = json!(1);
    value["news"] = json!({"events": [], "open_pulls": ["ws_1", "ws_3"]});
    value["workspaces"][2]["present"] = json!(false);
    let mut desk = desk_with(ui, value, |request| {
        is_pull_request(request).then_some(Ok(Reply::PullRequestAt { answer: PullAnswer::None, revision: 1 }))
    });

    // When
    front(&mut desk);
    desk.pass(600_000);

    // Then
    assert!(desk.daemon.asked(|request| is_pull_of(request, "ws_1")));
    assert!(!desk.daemon.asked(|request| is_pull_of(request, "ws_3")));
}

#[test]
fn given_pull_question_in_flight_when_daemon_is_lost_then_a_stale_answer_does_not_stop_the_new_question() {
    // Given
    let pull = WorkspaceId::new("ws_3");
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told_unknown: vec![pull], ..Reminder::default() };
    let mut value = with_pull();
    value["revision"] = json!(1);
    value["news"] = json!({"events": [], "open_pulls": ["ws_3"]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(Some(held));
    let answer = || Ok(Reply::PullRequestAt { answer: PullAnswer::None, revision: 5 });
    let mut desk = desk_with(ui, value.clone(), held_pull_then(answer, held));
    desk.pass(100);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the pull request question", |_| daemon.asked(is_about_pull));

    // When the daemon goes, a new one connects, and only then the old answer arrives:
    daemon.end_follow.store(true, std::sync::atomic::Ordering::SeqCst);
    desk.states.send(state(value.clone())).unwrap();
    wait_for(&mut desk.cx, "the lost connection", |cx| {
        desk.store.read_with(cx, |store, _| matches!(store.connection, Connection::Lost(_)))
    });
    desk.states.send(state(value)).unwrap();
    wait_for(&mut desk.cx, "the new connection", |cx| {
        desk.store.read_with(cx, |store, _| store.connection == Connection::Live)
    });
    let before = daemon.count(is_about_pull);
    drop(release);
    wait_for(&mut desk.cx, "the next question", |_| daemon.count(is_about_pull) > before);

    // Then
    assert_eq!(before, 1);
    assert_eq!(daemon.count(is_about_pull), 2);
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble, None);
}

#[test]
fn given_pull_question_in_flight_when_daemon_is_lost_then_a_stale_failure_is_ignored() {
    // Given
    let pull = WorkspaceId::new("ws_3");
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told_unknown: vec![pull], ..Reminder::default() };
    let mut value = with_pull();
    value["revision"] = json!(1);
    value["news"] = json!({"events": [], "open_pulls": ["ws_3"]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(Some(held));
    let stale = || Err(Failure::new(FailureKind::Unavailable, "the old daemon failed"));
    let fresh = || Ok(Reply::PullRequestAt { answer: PullAnswer::None, revision: 5 });
    let mut desk = desk_with(ui, value.clone(), held_pull_then_after(stale, fresh, held));
    desk.pass(100);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the pull request question", |_| daemon.asked(is_about_pull));

    // When
    daemon.end_follow.store(true, std::sync::atomic::Ordering::SeqCst);
    desk.states.send(state(value.clone())).unwrap();
    wait_for(&mut desk.cx, "the lost connection", |cx| {
        desk.store.read_with(cx, |store, _| matches!(store.connection, Connection::Lost(_)))
    });
    desk.states.send(state(value)).unwrap();
    wait_for(&mut desk.cx, "the new connection", |cx| {
        desk.store.read_with(cx, |store, _| store.connection == Connection::Live)
    });
    drop(release);
    wait_for(&mut desk.cx, "the next question", |_| daemon.count(is_about_pull) >= 2);

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().cloned());
    assert_eq!(trouble, None);
}

#[test]
fn given_permission_from_an_ended_agent_in_a_saved_walk_when_next_then_it_is_over() {
    // Given
    let at = now() - 2 * MINUTE;
    let permission =
        serde_json::from_value(event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), at)).unwrap();
    let mut ui = left(42);
    ui.reminder =
        Reminder { stage: Stage::Line, going: Some(Going::new(vec![Entry::Event(permission)])), ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": []});
    value["agents"][1]["status"]["since"] = json!(at);
    value["agents"][1]["ended_at"] = json!(now());
    let mut desk = desk(ui, value);
    desk.settle();

    // When
    next(&mut desk);

    // Then
    assert_eq!(words(&desk).as_deref(), Some("1 of 1 · Codex asks for permission · checkout · no longer there"));
    next(&mut desk);
    assert_eq!(words(&desk).as_deref(), Some("You have looked at everything"));
}

#[test]
fn given_walk_waiting_for_its_save_when_a_state_arrives_then_late_news_is_not_sent_before_the_seen_worktree() {
    // Given
    let failed_at = now() - 25 * MINUTE;
    let mut value = busy();
    value["news"] = json!({"events": [
        event_at("ws_2", json!("check"), json!("check_failed"), failed_at),
        event("ws_2", json!({"agent": "ag_1"}), json!({"done": "claude"}), 20),
    ]});
    value["checks"] = json!([{
        "workspace": "ws_2", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_2", "session": "se_2", "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(Some(held));
    let mut desk = desk_with(left(42), value.clone(), holds_save(held));
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();

    // When the save is still held and a new state brings an event of that worktree:
    let events = value["news"]["events"].as_array_mut().unwrap();
    events.push(event_at("ws_2", json!({"pull": 9}), json!({"pull": "opened"}), failed_at + 5 * MINUTE));
    desk.learns(value);

    // Then nothing is told to the daemon about the worktree before the saved look is there.
    assert_eq!(daemon.count(|request| matches!(request, Request::SeeNews { .. })), 0);
    drop(release);
    wait_for(&mut desk.cx, "the worktree seen", |_| daemon.asked(sees_worktree_ws2));
}

#[test]
fn given_only_a_skipped_step_in_a_worktree_when_opening_it_then_its_walk_is_saved_before_seen() {
    // Given
    let at = now() - 10 * MINUTE;
    let old = serde_json::from_value(event_at("ws_2", json!("check"), json!("check_failed"), at)).unwrap();
    let other = serde_json::from_value(event_at("ws_1", json!("check"), json!("check_passed"), at)).unwrap();
    let mut going = Going::new(vec![Entry::Event(old), Entry::Event(other)]);
    going.skip();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
    let mut desk = desk(ui, busy());
    desk.settle();

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the worktree seen", |_| daemon.asked(sees_worktree_ws2));

    // Then
    let requests = desk.daemon.requests.lock().unwrap();
    let saved = requests.iter().rposition(saves_skipped_step);
    let seen = requests.iter().position(sees_worktree_ws2);
    assert!(saved.is_some() && seen.is_some() && saved < seen, "{requests:?}");
}

#[test]
fn given_saved_walk_with_a_handled_step_when_loading_again_then_the_daemon_is_told_it_was_opened() {
    // Given
    let at = now() - 10 * MINUTE;
    let old_json = event_at("ws_2", json!("check"), json!("check_failed"), at);
    let old = serde_json::from_value(old_json.clone()).unwrap();
    let other = serde_json::from_value(event_at("ws_1", json!("check"), json!("check_failed"), at)).unwrap();
    let mut going = Going::new(vec![Entry::Event(old), Entry::Event(other)]);
    going.advance();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": [old_json]});
    let mut desk = desk(ui, value);
    let daemon = desk.daemon.clone();

    // When
    desk.settle();

    // Then
    wait_for(&mut desk.cx, "the handled check told again", |_| daemon.asked(tells_handled_check));
}

#[test]
fn given_walk_waiting_for_its_save_when_the_first_save_fails_then_it_is_retried_before_seen() {
    // Given
    let failed_at = now() - 25 * MINUTE;
    let mut value = busy();
    value["news"] = json!({"events": [
        event_at("ws_2", json!("check"), json!("check_failed"), failed_at),
        event("ws_2", json!({"agent": "ag_1"}), json!({"done": "claude"}), 20),
    ]});
    value["checks"] = json!([{
        "workspace": "ws_2", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_2", "session": "se_2", "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut desk = desk_with(left(42), value, fails_first_save(failures.clone()));
    front(&mut desk);

    // When
    next(&mut desk);
    (0..6).for_each(|_| desk.pass(1_000));
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the worktree seen", |_| daemon.asked(sees_worktree_ws2));

    // Then
    assert!(failures.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    let requests = desk.daemon.requests.lock().unwrap();
    let saved = requests.iter().rposition(saves_walk_with_two_steps);
    let seen = requests.iter().position(sees_worktree_ws2);
    assert!(saved.is_some() && seen.is_some() && saved < seen, "{requests:?}");
}

#[test]
fn given_moved_walk_step_in_the_opened_worktree_when_selecting_it_then_the_walk_is_saved_before_seen() {
    // Given
    let at = now() - 10 * MINUTE;
    let moved =
        serde_json::from_value(event_at("ws_4", json!({"agent": "ag_1"}), json!({"done": "claude"}), at)).unwrap();
    let other = serde_json::from_value(event_at("ws_1", json!("check"), json!("check_failed"), at)).unwrap();
    let mut ui = left(42);
    ui.reminder = Reminder {
        stage: Stage::Line,
        going: Some(Going::new(vec![Entry::Event(moved), Entry::Event(other)])),
        ..Reminder::default()
    };
    let mut desk = desk(ui, busy());
    desk.settle();

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the worktree seen", |_| daemon.asked(sees_worktree_ws2));

    // Then
    let requests = desk.daemon.requests.lock().unwrap();
    let saved = requests.iter().rposition(saves_walk_with_two_steps);
    let seen = requests.iter().position(sees_worktree_ws2);
    assert!(saved.is_some() && seen.is_some() && saved < seen, "{requests:?}");
}

#[test]
fn given_put_off_question_missing_from_seen_events_when_card_returns_then_a_still_asking_agent_keeps_it() {
    // Given
    let at = now() - 2 * MINUTE;
    let asked =
        serde_json::from_value(event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), at)).unwrap();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told: vec![asked], ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": []});
    value["agents"][1]["status"]["since"] = json!(at);
    let mut desk = desk(ui, value);
    desk.settle();
    front(&mut desk);

    // When
    note(&mut desk, Sign::Locked, 1);
    note(&mut desk, Sign::Unlocked, 2);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(listed(&desk), [("Codex asks for permission".to_owned(), "shop / checkout".to_owned())]);
}

#[test]
fn given_closed_window_with_a_handled_walk_step_when_reopened_then_the_daemon_is_told_it_was_opened() {
    // Given
    let at = now() - 10 * MINUTE;
    let old_json = event_at("ws_2", json!("check"), json!("check_failed"), at);
    let old = serde_json::from_value(old_json.clone()).unwrap();
    let other = serde_json::from_value(event_at("ws_1", json!("check"), json!("check_failed"), at)).unwrap();
    let mut going = Going::new(vec![Entry::Event(old), Entry::Event(other)]);
    going.advance();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": []});
    let mut desk = desk(ui, value.clone());
    desk.settle();

    // When
    note(&mut desk, Sign::Closed, 1);
    value["news"] = json!({"events": [old_json]});
    desk.learns(value);
    note(&mut desk, Sign::Front, 2);
    let daemon = desk.daemon.clone();

    // Then
    wait_for(&mut desk.cx, "the handled check told again", |_| daemon.asked(tells_handled_check));
}

#[test]
fn given_first_save_fails_and_another_save_succeeds_when_retry_checks_then_seen_is_told() {
    // Given
    let failed_at = now() - 25 * MINUTE;
    let mut value = busy();
    value["news"] = json!({"events": [
        event_at("ws_2", json!("check"), json!("check_failed"), failed_at),
        event("ws_2", json!({"agent": "ag_1"}), json!({"done": "claude"}), 20),
    ]});
    value["checks"] = json!([{
        "workspace": "ws_2", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_2", "session": "se_2", "command": "npm test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": {"failed": 1}, "began": failed_at - 1, "took": 1, "swap": null,
            "tests": [],
        },
    }]);
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut desk = desk_with(left(42), value, fails_first_save(failures.clone()));
    front(&mut desk);
    next(&mut desk);

    // When a later save stores the look before the retry timer runs:
    desk.store.update(&mut desk.cx, |store, _| store.save_now());
    desk.pass(1_000);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the worktree seen", |_| daemon.asked(sees_worktree_ws2));

    // Then
    assert!(failures.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    let requests = desk.daemon.requests.lock().unwrap();
    assert!(requests.iter().any(saves_walk_with_two_steps), "{requests:?}");
}

#[test]
fn given_only_a_handled_step_in_a_worktree_when_selecting_it_then_the_walk_is_saved_before_seen() {
    // Given
    let at = now() - 10 * MINUTE;
    let handled = serde_json::from_value(event_at("ws_2", json!("check"), json!("check_failed"), at)).unwrap();
    let other = serde_json::from_value(event_at("ws_1", json!("check"), json!("check_failed"), at)).unwrap();
    let mut going = Going::new(vec![Entry::Event(handled), Entry::Event(other)]);
    going.advance();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
    let mut desk = desk(ui, busy());
    desk.settle();

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the worktree seen", |_| daemon.asked(sees_worktree_ws2));

    // Then
    let requests = desk.daemon.requests.lock().unwrap();
    let saved = requests.iter().rposition(saves_walk_with_two_steps);
    let seen = requests.iter().position(sees_worktree_ws2);
    assert!(saved.is_some() && seen.is_some() && saved < seen, "{requests:?}");
}

#[test]
fn given_lost_connection_when_opening_a_walk_worktree_then_seen_waits_for_reconnect_and_saved_look() {
    // Given
    let at = now() - 10 * MINUTE;
    let first = serde_json::from_value(event_at("ws_2", json!("check"), json!("check_failed"), at)).unwrap();
    let other = serde_json::from_value(event_at("ws_1", json!("check"), json!("check_failed"), at)).unwrap();
    let mut going = Going::new(vec![Entry::Event(first), Entry::Event(other)]);
    going.skip();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
    let value = busy();
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut desk = desk_with(ui, value.clone(), fails_first_save(failures.clone()));
    desk.settle();
    let daemon = desk.daemon.clone();
    daemon.end_follow.store(true, std::sync::atomic::Ordering::SeqCst);
    desk.states.send(state(value.clone())).unwrap();
    wait_for(&mut desk.cx, "the lost connection", |cx| {
        desk.store.read_with(cx, |store, _| matches!(store.connection, Connection::Lost(_)))
    });

    // When the first save fails while the connection is lost:
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    wait_for(&mut desk.cx, "the save on its way", |_| daemon.asked(saves_skipped_step));
    desk.pass(100);
    let before = daemon.count(sees_worktree_ws2);
    desk.states.send(state(value)).unwrap();
    wait_for(&mut desk.cx, "the new connection", |cx| {
        desk.store.read_with(cx, |store, _| store.connection == Connection::Live)
    });
    (0..3).for_each(|_| desk.pass(1_000));
    wait_for(&mut desk.cx, "the worktree seen", |_| daemon.count(sees_worktree_ws2) > before);

    // Then
    assert_eq!(before, 0);
    assert!(failures.load(std::sync::atomic::Ordering::SeqCst) >= 1);
    assert!(daemon.asked(saves_skipped_step));
}

#[test]
fn given_restored_finished_walk_when_seen_fails_and_daemon_reconnects_then_handled_step_is_told_again() {
    // Given
    let at = now() - 10 * MINUTE;
    let old_json = event_at("ws_2", json!("check"), json!("check_failed"), at);
    let old = serde_json::from_value(old_json.clone()).unwrap();
    let mut going = Going::new(vec![Entry::Event(old)]);
    going.advance();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": [old_json]});
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut desk = desk_with(ui, value.clone(), fails_first_handled_seen(failures.clone()));
    desk.settle();
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the failed seen", |_| daemon.count(tells_handled_check) >= 1);
    assert_eq!(failures.load(std::sync::atomic::Ordering::SeqCst), 1);

    // When
    daemon.end_follow.store(true, std::sync::atomic::Ordering::SeqCst);
    desk.states.send(state(value.clone())).unwrap();
    wait_for(&mut desk.cx, "the lost connection", |cx| {
        desk.store.read_with(cx, |store, _| matches!(store.connection, Connection::Lost(_)))
    });
    desk.states.send(state(value)).unwrap();
    wait_for(&mut desk.cx, "the new connection", |cx| {
        desk.store.read_with(cx, |store, _| store.connection == Connection::Live)
    });
    (0..3).for_each(|_| desk.pass(1_000));
    wait_for(&mut desk.cx, "the seen told again", |_| daemon.count(tells_handled_check) >= 2);

    // Then
    assert_eq!(daemon.count(tells_handled_check), 2);
}

#[test]
fn given_restored_finished_walk_when_seen_fails_while_live_then_it_retries_until_told() {
    // Given
    let at = now() - 10 * MINUTE;
    let old_json = event_at("ws_2", json!("check"), json!("check_failed"), at);
    let old = serde_json::from_value(old_json.clone()).unwrap();
    let mut going = Going::new(vec![Entry::Event(old)]);
    going.advance();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": [old_json]});
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut desk = desk_with(ui, value, fails_first_handled_seen(failures));
    desk.settle();
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the failed seen", |_| daemon.count(tells_handled_check) >= 1);

    // When the connection stays live and time passes:
    (0..3).for_each(|_| desk.pass(1_000));
    wait_for(&mut desk.cx, "the seen told again", |_| daemon.count(tells_handled_check) >= 2);

    // Then
    assert_eq!(daemon.count(tells_handled_check), 2);
}

#[test]
fn given_carried_put_off_question_when_answered_while_the_card_is_shown_then_it_is_dropped() {
    // Given
    let at = now() - 2 * MINUTE;
    let asked =
        serde_json::from_value(event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), at)).unwrap();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told: vec![asked], ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": []});
    value["agents"][1]["status"]["since"] = json!(at);
    let mut desk = desk(ui, value.clone());
    desk.settle();
    front(&mut desk);
    note(&mut desk, Sign::Locked, 1);
    note(&mut desk, Sign::Unlocked, 2);
    assert_eq!(stage(&desk), Stage::Card);

    // When
    value["agents"][1]["status"]["activity"] = json!("working");
    desk.learns(value);

    // Then
    assert_eq!(listed(&desk), Vec::new());
}

#[test]
fn given_carried_put_off_question_when_answered_while_the_line_is_shown_then_it_is_dropped() {
    // Given
    let at = now() - 2 * MINUTE;
    let asked =
        serde_json::from_value(event_at("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), at)).unwrap();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told: vec![asked], ..Reminder::default() };
    let mut value = busy();
    value["news"] = json!({"events": []});
    value["agents"][1]["status"]["since"] = json!(at);
    let mut desk = desk(ui, value.clone());
    desk.settle();
    front(&mut desk);
    note(&mut desk, Sign::Locked, 1);
    note(&mut desk, Sign::Unlocked, 2);
    note(&mut desk, Sign::Input, 10);
    assert_eq!(stage(&desk), Stage::Line);

    // When
    value["agents"][1]["status"]["activity"] = json!("working");
    desk.learns(value);

    // Then
    assert_eq!(listed(&desk), Vec::new());
}

#[test]
fn given_put_off_agent_entry_with_no_live_event_when_going_to_it_then_the_saved_reminder_drops_it() {
    // Given
    let old = serde_json::from_value(event("ws_1", json!({"agent": "ag_1"}), json!({"done": "claude"}), 10)).unwrap();
    let mut ui = left(42);
    ui.reminder = Reminder { stage: Stage::PutOff, told: vec![old], ..Reminder::default() };
    let mut desk = desk(ui, busy());
    desk.settle();

    // When
    desk.store.update(&mut desk.cx, |store, cx| {
        store.look_at_news(&kw_core::absence::Subject::Agent(kw_core::id::AgentId::new("ag_1")), cx);
    });
    desk.pass(1_000);

    // Then
    assert_eq!(stage(&desk), Stage::Idle);
    let requests = desk.daemon.requests.lock().unwrap();
    let saved = requests.iter().rev().find_map(saved_reminder);
    assert_eq!(saved, Some((Stage::Idle, 0)));
}

#[test]
fn given_finished_agent_when_double_clicked_before_git_answers_then_the_answer_still_opens_it() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 10)]});
    let (release, held) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(Some(held)));
    let mut ui = left(42);
    ui.collapsed.insert(kw_core::id::ProjectId::new("pr_2"));
    let digest = Digest { uncommitted: 1, ..Digest::default() };
    let mut desk = desk_with(ui, value, held_digest(gate, digest));
    front(&mut desk);
    next(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the digest question", |_| daemon.asked(is_digest_of_ws4));

    // When the second click of a double click arrives before git answers:
    desk.clicks(MouseButton::Left, 500.0, 500.0, 2);
    drop(release);
    wait_for(&mut desk.cx, "the review", |cx| {
        desk.store.read_with(cx, |store, _| {
            store.layout().is_some_and(|layout| layout.tabs().any(|tab| matches!(tab.content, Content::Review(_))))
        })
    });

    // Then
    assert_eq!(desk.selected(), "ws_4");
    assert_eq!(shown(&desk), Some(Content::Review(Scope::Uncommitted)));
}

#[test]
fn given_closed_window_with_put_off_news_when_answering_from_notification_before_front_then_count_stays_lower() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(3)));
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Back, 2);

    // When the user answers from a notification while the window is not in front yet:
    from_a_notification(&mut desk);
    note(&mut desk, Sign::Front, 3);

    // Then
    assert_eq!((stage(&desk), unlooked(&desk)), (Stage::PutOff, Some(2)));
}

#[test]
fn given_closed_window_whose_put_off_entries_were_all_answered_when_front_comes_then_idle_stays() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
    ]});
    let mut desk = desk(left(42), value);
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Back, 2);
    from_a_notification(&mut desk);
    assert_eq!(stage(&desk), Stage::Idle);

    // When
    note(&mut desk, Sign::Front, 3);

    // Then
    assert_eq!((stage(&desk), words(&desk)), (Stage::Idle, None));
}

#[test]
fn given_opened_entry_when_its_first_seen_request_fails_while_live_then_it_is_retried() {
    // Given
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut desk = desk_with(left(42), eventful(), fails_first_handled_seen(failures));
    front(&mut desk);
    let daemon = desk.daemon.clone();

    // When
    desk.store.update(&mut desk.cx, |store, cx| {
        store.look_at_news(&kw_core::absence::Subject::Agent(kw_core::id::AgentId::new("ag_2")), cx);
    });
    wait_for(&mut desk.cx, "the failed seen", |_| daemon.count(tells_handled) >= 1);
    (0..3).for_each(|_| desk.pass(1_000));
    wait_for(&mut desk.cx, "the retried seen", |_| daemon.count(tells_handled) >= 2);

    // Then
    assert_eq!(daemon.count(tells_handled), 2);
}

#[test]
fn given_late_news_when_its_first_seen_request_fails_while_live_then_it_is_retried() {
    // Given
    let value = busy();
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut desk = desk_with(left(42), value.clone(), fails_first_handled_seen(failures));
    front(&mut desk);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.settle();
    let daemon = desk.daemon.clone();
    let mut late = value;
    late["news"] = json!({"events": [
        event_at("ws_2", json!("check"), json!("check_failed"), now() - MINUTE),
    ]});

    // When
    desk.learns(late);
    wait_for(&mut desk.cx, "the failed late seen", |_| daemon.count(tells_handled_check) >= 1);
    (0..3).for_each(|_| desk.pass(1_000));
    wait_for(&mut desk.cx, "the retried late seen", |_| daemon.count(tells_handled_check) >= 2);

    // Then
    assert_eq!(daemon.count(tells_handled_check), 2);
}

#[test]
fn given_closed_window_whose_entries_were_answered_when_new_news_comes_while_closed_then_card_returns() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
    ]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Back, 2);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_3"), cx));
    desk.settle();
    assert_eq!(stage(&desk), Stage::Idle);

    // When another worktree's result comes while the window is still closed:
    value["news"] = json!({"events": [
        event("ws_2", json!("check"), json!("check_failed"), 5),
    ]});
    desk.learns(value);
    note(&mut desk, Sign::Front, 3);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(listed(&desk), [("The check has failed".to_owned(), "shop / fix-login".to_owned())]);
}

#[test]
fn given_closed_window_drained_idle_when_news_arrives_after_front_then_the_card_still_comes() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
    ]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Back, 2);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_3"), cx));
    desk.settle();
    note(&mut desk, Sign::Front, 3);
    assert_eq!(stage(&desk), Stage::Idle);

    // When the news state arrives after the front sign:
    value["news"] = json!({"events": [
        event("ws_2", json!("check"), json!("check_failed"), 5),
    ]});
    desk.learns(value);

    // Then
    assert_eq!(stage(&desk), Stage::Card);
    assert_eq!(listed(&desk), [("The check has failed".to_owned(), "shop / fix-login".to_owned())]);
}

#[test]
fn given_closed_window_drained_idle_when_an_open_pull_is_unheard_then_the_card_stays() {
    // Given
    let mut value = busy();
    value["projects"][0]["forge"] = json!({"host": "github.com", "owner": "acme", "repo": "shop"});
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
    ], "open_pulls": ["ws_3"]});
    let mut desk = desk_with(left(42), value.clone(), |_| None);
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Back, 2);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_3"), cx));
    desk.settle();
    assert_eq!(stage(&desk), Stage::Idle);

    // When
    note(&mut desk, Sign::Front, 3);

    // Then it waits idle until the pull answer brings news, which shows the card:
    assert_eq!(stage(&desk), Stage::Idle);
    value["news"] = json!({"events": [
        event("ws_3", json!({"pull": 7}), json!({"pull": "merged"}), 0),
    ], "open_pulls": []});
    desk.learns(value);
    assert_eq!(stage(&desk), Stage::Card);
    assert!(
        listed(&desk).iter().any(|(what, place)| what.starts_with("Pull request merged") && place == "shop / checkout")
    );
}

#[test]
fn given_closed_idle_pending_when_a_later_return_is_put_off_then_new_state_keeps_it_put_off() {
    // Given
    let mut value = busy();
    value["news"] = json!({"events": [
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 20),
    ]});
    let mut desk = desk(left(42), value.clone());
    front(&mut desk);
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    note(&mut desk, Sign::Closed, 1);
    note(&mut desk, Sign::Back, 2);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_3"), cx));
    desk.settle();
    note(&mut desk, Sign::Front, 3);
    assert_eq!(stage(&desk), Stage::Idle);

    // When a later absence shows news, the user puts it off, and another state arrives:
    note(&mut desk, Sign::Locked, 4);
    note(&mut desk, Sign::Unlocked, 5);
    value["news"] = json!({"events": [event("ws_2", json!("check"), json!("check_failed"), 3)]});
    desk.learns(value.clone());
    desk.shell().update(&mut desk.cx, |shell, cx| shell.put_off_news(cx));
    desk.settle();
    assert_eq!(stage(&desk), Stage::PutOff);
    let mut more = value;
    more["news"] = json!({"events": [
        event("ws_2", json!("check"), json!("check_failed"), 3),
        event("ws_1", json!("check"), json!("check_failed"), 2),
    ]});
    desk.learns(more);

    // Then
    assert_eq!(stage(&desk), Stage::PutOff);
}
