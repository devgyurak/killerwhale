//! What the checks of the daemon have shown, and the dialog to set them.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::MouseButton;
use kw_app::api::{Failure, FailureKind, Reply, Request};
use kw_core::evidence::CheckPlan;
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::project::Project;
use kw_core::ui::{TestsQuestion, Ui};
use kw_gui::checks::{in_words, part};
use kw_gui::shell::{CheckWorktree, SetCheck};
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk_with, selected, state};
use support::shot;

fn card(workspace: &str, ending: &Value, standing: &str, swap: &Value, stage: &Value) -> Value {
    let evidence = json!({
        "workspace": workspace, "session": "se_1", "command": "make test", "mark": {"head": "h", "tree": "t"},
        "was_disturbed": false, "ending": ending, "began": 0, "took": 4000, "swap": swap,
    });
    json!({"workspace": workspace, "evidence": evidence, "standing": standing, "stage": stage})
}

fn planned() -> Value {
    let mut value = busy();
    let (setup, project) = (Value::Null, "pr_1");
    value["plans"] = json!([{
        "project": project, "command": "make test", "setup": setup, "is_automatic": true, "swaps": false, "minutes": 5,
    }]);
    value["checks"] = json!([
        card("ws_2", &json!({"failed": 1}), "fresh", &Value::Null, &Value::Null),
        card("ws_3", &json!("passed"), "stale", &json!("proven"), &Value::Null),
    ]);
    value
}

fn order(request: &Request) -> Option<Result<Reply, Failure>> {
    let step = |workspace: &str, missing: Value| json!({"workspace": workspace, "missing": missing, "files": 2, "conflict": null, "with": []});
    let order = json!({"base": "refs/heads/main", "blind": [], "steps": [
        step("ws_2", json!(["check"])), step("ws_3", json!(["check"])), step("ws_1", json!([])),
    ]});
    matches!(request, Request::OrderMerges { .. })
        .then(|| Ok(Reply::MergeOrder(serde_json::from_value(order.clone()).unwrap())))
}

fn plan(command: &str) -> CheckPlan {
    let project = ProjectId::new("pr_1");
    CheckPlan { project, command: command.into(), setup: None, is_automatic: false, swaps: false, minutes: 30 }
}

#[test]
fn given_project_without_a_check_when_checking_a_worktree_then_the_user_says_how_first() {
    // Given
    let mut desk = desk_with(selected("ws_2"), busy(), |_| None);

    // When
    desk.does(CheckWorktree);
    let asked_at_once = desk.daemon.count(|request| matches!(request, Request::RunCheck { .. }));
    desk.write("make test");
    shot(&mut desk.cx, desk.window.into(), "check-dialog");
    desk.press("enter", "enter");

    // Then
    desk.asked("the plan is set", |request| *request == Request::SetCheck(plan("make test")));
    let run = Request::RunCheck { workspace: WorkspaceId::new("ws_2"), swaps: None };
    desk.asked("the worktree is checked", move |request| *request == run);
    assert_eq!(asked_at_once, 0);
}

/// Somebody who has added the project here and was not asked about its tests yet.
fn asks_about_tests() -> Desk {
    let ui = Ui { tests_questions: [(ProjectId::new("pr_1"), TestsQuestion::Open)].into(), ..selected("ws_2") };
    let suggests = |request: &Request| {
        let suggestion = || Ok(Reply::Suggestion(Some("cargo test".to_owned())));
        matches!(request, Request::SuggestCheck { .. }).then(suggestion)
    };
    let mut desk = desk_with(ui, busy(), suggests);
    desk.opened("se_1");
    shot(&mut desk.cx, desk.window.into(), "tests-question");
    desk
}

fn question(desk: &Desk) -> Option<TestsQuestion> {
    desk.store.read_with(&desk.cx, |store, _| store.ui.tests_questions.get(&ProjectId::new("pr_1")).copied())
}

#[test]
fn given_project_that_was_added_later_when_the_user_wants_its_tests_to_run_then_they_only_have_to_agree() {
    // Given
    let mut desk = asks_about_tests();

    // When
    desk.click(MouseButton::Left, YES.0, YES.1);
    desk.asked("a command", |request| matches!(request, Request::SuggestCheck { .. }));
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "tests-command");
    desk.press("enter", "enter");

    // Then
    let plan = CheckPlan { is_automatic: true, ..plan("cargo test") };
    desk.asked("the plan is set", move |request| *request == Request::SetCheck(plan.clone()));
    desk.settle();
    assert_eq!(question(&desk), Some(TestsQuestion::Answered));
}

#[test]
fn given_project_that_was_added_later_when_the_user_does_not_want_its_tests_to_run_then_the_question_is_gone() {
    // Given
    let mut desk = asks_about_tests();

    // When
    desk.click(MouseButton::Left, NO.0, NO.1);

    // Then
    assert_eq!(question(&desk), Some(TestsQuestion::Answered));
    assert!(!desk.daemon.asked(|request| matches!(request, Request::SetCheck(_) | Request::SuggestCheck { .. })));
}

/// One that the daemon has just told about in its answer, and not yet to everybody.
fn new_project(id: &str) -> Project {
    let project = json!({"id": id, "name": id, "root": "/code/new", "kind": "git", "start_dir": null, "added_at": 0});
    serde_json::from_value(project).unwrap()
}

#[test]
fn given_two_projects_that_were_added_at_once_when_the_answers_come_first_then_each_is_asked_about() {
    // Given
    let mut desk = desk_with(selected("ws_2"), busy(), |_| None);
    desk.opened("se_1");

    // When
    desk.store.update(&mut desk.cx, |store, cx| {
        store.added(&new_project("pr_8"), None, cx);
        store.added(&new_project("pr_9"), None, cx);
    });

    // Then
    let asked = desk.store.read_with(&desk.cx, |store, _| store.ui.tests_questions.clone());
    let open = |id| (ProjectId::new(id), TestsQuestion::Open);
    assert_eq!(asked, [open("pr_8"), open("pr_9")].into());
}

const NO: (f32, f32) = (956.0, 51.0);
const YES: (f32, f32) = (1080.0, 51.0);

#[test]
fn given_command_the_user_types_when_a_suggestion_comes_later_then_theirs_stays() {
    // Given
    let mut desk = desk_with(selected("ws_2"), busy(), |_| None);
    desk.does(SetCheck);
    desk.write("make");
    let asked = desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking());

    // When
    desk.answers(|request| {
        matches!(request, Request::SuggestCheck { .. }).then(|| Ok(Reply::Suggestion(Some("npm test".into()))))
    });
    desk.does(SetCheck);
    desk.settle();
    desk.press("enter", "enter");

    // Then
    assert!(asked);
    desk.asked("the plan is set", |request| *request == Request::SetCheck(plan("make")));
}

#[test]
fn given_project_with_a_check_when_its_command_is_emptied_then_it_is_forgotten() {
    // Given
    let mut desk = desk_with(selected("ws_2"), planned(), |_| None);
    desk.does(SetCheck);

    // When
    desk.press("cmd-a", "ctrl-a");
    desk.press("backspace", "backspace");
    desk.press("enter", "enter");

    // Then
    desk.asked("the plan is gone", |request| *request == Request::UnsetCheck { project: ProjectId::new("pr_1") });
    assert_eq!(desk.daemon.count(|request| matches!(request, Request::RunCheck { .. })), 0);
}

#[test]
fn given_plan_the_daemon_refuses_when_saving_then_the_dialog_stays_and_nothing_is_run() {
    // Given
    let refuse = |request: &Request| {
        matches!(request, Request::SetCheck(_)).then(|| Err(Failure::new(FailureKind::Invalid, "no")))
    };
    let mut desk = desk_with(selected("ws_2"), busy(), refuse);
    desk.does(CheckWorktree);
    desk.write("make");

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    let shell = desk.shell();
    assert!(shell.read_with(&desk.cx, |shell, _| shell.is_asking()));
    assert_eq!(desk.daemon.count(|request| matches!(request, Request::RunCheck { .. })), 0);
}

#[test]
fn given_tab_with_the_order_when_a_check_has_ended_then_the_order_is_asked_for_again() {
    // Given
    let mut desk = desk_with(selected("ws_2"), planned(), order);
    let asked = |request: &Request| matches!(request, Request::OrderMerges { .. });
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "checks");
    let before = desk.daemon.count(asked);

    // When
    let mut ended = planned();
    ended["checks"][0] = card("ws_2", &json!("passed"), "fresh", &Value::Null, &Value::Null);
    desk.learns(ended);
    desk.settle();

    // Then
    assert_eq!((before, desk.daemon.count(asked)), (1, 2));
}

#[rstest]
#[case::passed(json!("passed"), "fresh", json!(null), json!(null), Some("checked"))]
#[case::old(json!("passed"), "stale", json!(null), json!(null), Some("check out of date"))]
#[case::nobody_knows(json!("passed"), "unknown", json!(null), json!(null), Some("check may be out of date"))]
#[case::failed(json!({"failed": 2}), "fresh", json!(null), json!(null), Some("check failed"))]
#[case::proves_nothing(json!("passed"), "fresh", json!("unproven"), json!(null), Some("tests prove nothing"))]
#[case::runs_again(json!({"failed": 2}), "fresh", json!(null), json!("checking"), Some("checking\u{2026}"))]
#[case::was_stopped(json!("cut_off"), "fresh", json!(null), json!(null), None)]
fn given_card_of_a_worktree_when_describing_it_in_the_sidebar_then_only_fresh_results_count(
    #[case] ending: Value,
    #[case] standing: &str,
    #[case] swap: Value,
    #[case] stage: Value,
    #[case] expected: Option<&str>,
) {
    // Given
    let mut value = busy();
    value["checks"] = json!([card("ws_2", &ending, standing, &swap, &stage)]);
    let state = state(value);

    // When
    let part = part(&state.checks[0]);

    // Then
    assert_eq!(part.map(|(text, _)| text), expected);
    assert!(in_words(&state.checks[0])[0].starts_with("make test: "));
}
