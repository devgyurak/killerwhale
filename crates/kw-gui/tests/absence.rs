//! What the window tells after the user was away.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::MouseButton;
use kw_app::api::{Failure, FailureKind, Look, Reply, Request};
use kw_core::absence::{LookedAt, Sign};
use kw_core::id::WorkspaceId;
use kw_core::project::Millis;
use kw_core::pull_request::PullAnswer;
use kw_core::ui::Ui;
use kw_gui::shell::ShowNews;
use kw_gui::store::now;
use rstest::rstest;
use serde_json::{Value, json};

use support::desk::{Desk, busy, desk, desk_with, selected, state};
use support::{shot, wait_for};

const MINUTE: Millis = 60_000;

fn event(workspace: &str, subject: Value, what: Value, minutes_ago: Millis) -> Value {
    json!({"workspace": workspace, "subject": subject, "what": what, "at": now() - minutes_ago * MINUTE})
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
fn given_line_when_clicking_on_it_and_on_what_waits_then_that_agent_is_shown_and_the_rest_stays() {
    // Given
    let mut desk = desk(left(42), eventful());
    front(&mut desk);
    let typed = desk.daemon.typed("se_1");

    // When
    desk.click(MouseButton::Left, 300.0, 50.0);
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
    desk.click(MouseButton::Left, 1127.0, 52.0);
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
    assert_eq!((before, seen(&desk)), (1, vec!["ws_2".to_owned(); 2]));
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
