//! Agents that only report with hooks in their settings: when the window offers them, and what it asks for.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::sync::{Arc, Mutex};

use gpui::MouseButton;
use kw_app::api::{Reply, Request};
use kw_core::agent::{AgentHooks, AgentKind, HookState};
use kw_core::settings::{AgentCare, Settings};
use kw_core::ui::{StartsWith, Ui};
use kw_gui::shell::{ShowHooks, StartAgent};
use rstest::rstest;
use serde_json::json;
use support::desk::{Desk, busy, chosen, desk_with, selected};
use support::shot;

fn hooks(kind: AgentKind, state: Result<HookState, String>) -> AgentHooks {
    AgentHooks { kind, file: format!("/home/.{}/hooks.json", kind.program()), state }
}

/// Claude Code has them, the others do not. What is installed stays, unless it cannot be.
fn desk_of(ui: Ui, value: serde_json::Value, refusal: Option<&'static str>) -> Desk {
    let known = Arc::new(Mutex::new(vec![
        hooks(AgentKind::Codex, Ok(HookState::Missing)),
        hooks(AgentKind::Claude, Ok(HookState::Installed)),
        hooks(AgentKind::Gemini, Ok(HookState::Outdated)),
    ]));
    desk_with(ui, value, move |request| match request {
        Request::InstalledAgents => {
            Some(Ok(Reply::Installed(vec![AgentKind::Codex, AgentKind::Gemini, AgentKind::Cursor, AgentKind::Pi])))
        }
        Request::Hooks => Some(Ok(Reply::Hooks(known.lock().unwrap().clone()))),
        Request::SetHooks { kind, installed } => {
            let state = if *installed { HookState::Installed } else { HookState::Missing };
            let new = hooks(*kind, refusal.map_or(Ok(state), |why| Err(why.to_owned())));
            let mut known = known.lock().unwrap();
            *known.iter_mut().find(|known| known.kind == *kind).unwrap() = new.clone();
            Some(Ok(Reply::Hooks(vec![new])))
        }
        _ => None,
    })
}

/// Somebody new who is asked for their agent and would answer with this one. Nothing is added by itself.
fn newcomer(kind: AgentKind, refusal: Option<&'static str>) -> Desk {
    newcomer_with(kind, refusal, false)
}

fn newcomer_with(kind: AgentKind, refusal: Option<&'static str>, adds_hooks: bool) -> Desk {
    let agents = AgentCare { adds_hooks, ..AgentCare::default() };
    let settings = Settings { starts_with: Some(StartsWith::Agent(kind)), agents, ..Settings::default() };
    let nothing = json!({"projects": [], "workspaces": [], "archives": [], "sessions": [], "agents": []});
    let mut desk = desk_of(Ui::default(), chosen(settings, nothing), refusal);
    desk.is_asked();
    // From the welcome to the first question.
    desk.press("enter", "enter");
    desk.asked("the hooks", |request| matches!(request, Request::Hooks));
    desk.settle();
    desk
}

fn sets(request: &Request, wanted: AgentKind, wanted_state: bool) -> bool {
    matches!(request, Request::SetHooks { kind, installed } if (*kind, *installed) == (wanted, wanted_state))
}

/// Agents whose hooks were asked for.
fn installs(desk: &Desk) -> Vec<AgentKind> {
    let requests = desk.daemon.requests.lock().unwrap();
    let kind = |request: &Request| match request {
        Request::SetHooks { kind, installed: true } => Some(*kind),
        _ => None,
    };
    requests.iter().filter_map(kind).collect()
}

fn starts_codex(request: &Request) -> bool {
    matches!(request, Request::StartAgent(new) if new.kind == AgentKind::Codex)
}

fn turns_off(request: &Request) -> bool {
    matches!(request, Request::ChangeSettings { to, .. } if !to.agents.adds_hooks)
}

fn any_set(request: &Request) -> bool {
    matches!(request, Request::SetHooks { .. })
}

/// Questions of the first setup that are answered.
fn done(desk: &Desk) -> usize {
    desk.store.read_with(&desk.cx, |store, _| store.ui.first_steps.done)
}

#[test]
fn given_agent_that_needs_hooks_when_choosing_it_first_then_they_are_offered_and_installed_after_another_enter() {
    // Given
    let mut desk = newcomer(AgentKind::Codex, None);

    // When
    desk.press("enter", "enter");
    desk.press("enter", "enter");
    desk.pass(600);
    shot(&mut desk.cx, desk.window.into(), "hooks-offer");
    let before = (desk.daemon.asked(any_set), done(&desk));
    desk.press("enter", "enter");
    desk.asked("the hooks", |request| sets(request, AgentKind::Codex, true));
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "hooks-offer-installed");
    let installed = done(&desk);
    desk.press("enter", "enter");

    // Then
    // Codex wants something of the user afterwards, which is read before the next question.
    assert_eq!((before, installed, done(&desk)), ((false, 0), 0, 1));
}

#[rstest]
#[case::reports_when_started_here(AgentKind::Claude)]
#[case::reports_through_an_extension(AgentKind::Pi)]
#[case::cannot_have_any(AgentKind::Cursor)]
fn given_agent_without_a_need_for_hooks_when_choosing_it_first_then_the_next_question_comes(#[case] kind: AgentKind) {
    // Given
    let mut desk = newcomer(kind, None);

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!((done(&desk), desk.daemon.asked(any_set)), (1, false));
}

#[rstest]
#[case::installed(None, 1)]
#[case::not_possible(Some("the file is no JSON"), 0)]
fn given_offered_hooks_when_accepting_them_then_the_next_question_comes_only_when_they_are_there(
    #[case] refusal: Option<&'static str>,
    #[case] expected: usize,
) {
    // Given
    let mut desk = newcomer(AgentKind::Gemini, refusal);
    desk.press("enter", "enter");
    desk.pass(600);

    // When
    desk.press("enter", "enter");
    desk.asked("the hooks", |request| sets(request, AgentKind::Gemini, true));
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), &format!("hooks-offer-after-{expected}"));

    // Then
    assert_eq!(done(&desk), expected);
}

#[rstest]
#[case::went_to_none(0, None)]
#[case::has_none(1, Some(AgentKind::Codex))]
#[case::has_them(2, None)]
#[case::has_old_ones(3, Some(AgentKind::Gemini))]
fn given_list_of_hooks_when_pressing_enter_then_only_missing_ones_the_user_went_to_are_installed(
    #[case] down: usize,
    #[case] expected: Option<AgentKind>,
) {
    // Given
    let mut desk = desk_of(selected("ws_2"), busy(), None);
    desk.does(ShowHooks);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "hooks-list");

    // When
    (0..down).for_each(|_| desk.press("down", "down"));
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(installs(&desk), expected.into_iter().collect::<Vec<_>>());
    assert!(!desk.daemon.asked(|request| matches!(request, Request::SetHooks { installed: false, .. })));
}

#[test]
fn given_agent_without_hooks_when_about_to_start_it_then_enter_starts_it_and_leaves_its_settings_alone() {
    // Given
    let mut desk = desk_of(selected("ws_2"), busy(), None);
    desk.does(StartAgent);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "hooks-start");

    // When
    desk.press("enter", "enter");

    // Then
    desk.asked("the agent", starts_codex);
    assert!(!desk.daemon.asked(any_set));
}

#[test]
fn given_hooks_that_are_added_by_themselves_when_choosing_an_agent_that_needs_them_then_nothing_is_offered() {
    // Given
    let mut desk = newcomer_with(AgentKind::Codex, None, true);
    shot(&mut desk.cx, desk.window.into(), "hooks-automatic-welcome");

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!((done(&desk), desk.daemon.asked(any_set)), (1, false));
}

#[test]
fn given_list_of_hooks_when_turning_the_automatic_ones_off_then_that_is_a_setting_and_no_agent_loses_any() {
    // Given
    let mut desk = desk_of(selected("ws_2"), busy(), None);
    desk.does(ShowHooks);
    desk.settle();

    // When
    desk.click(MouseButton::Left, 785.0, 391.0);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "hooks-automatic-off");

    // Then
    desk.asked("the setting", turns_off);
    assert!(!desk.daemon.asked(any_set));
}
