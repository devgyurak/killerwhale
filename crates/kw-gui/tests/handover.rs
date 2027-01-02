//! The dialog that lets another agent go on.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Accepted, Failure, FailureKind, Reply, Request, Successor};
use kw_core::agent::AgentKind;
use kw_core::id::AgentId;
use kw_gui::shell::HandOver;
use support::desk::{Desk, busy, desk_with, selected};
use support::shot;

fn known(request: &Request) -> Option<Result<Reply, Failure>> {
    let kinds = [AgentKind::Claude, AgentKind::Codex, AgentKind::Grok];
    matches!(request, Request::InstalledAgents | Request::InstalledAgentsIn { .. })
        .then(|| Ok(Reply::Installed(kinds.to_vec())))
}

const CUT_OFF: &str = "Claude Code works, and its turn would be cut off";

fn at_work(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::HandOver { accepted: Accepted::Nothing, .. } => Some(Err(Failure::new(FailureKind::Blocked, CUT_OFF))),
        _ => known(request),
    }
}

fn open(answer: fn(&Request) -> Option<Result<Reply, Failure>>) -> Desk {
    let mut desk = desk_with(selected("ws_2"), busy(), answer);
    desk.settle();
    desk.does(HandOver);
    desk.settle();
    desk
}

fn over(kind: AgentKind, more: Option<&str>, accepted: Accepted) -> Request {
    let to = Successor { kind, model: None, more: more.map(str::to_owned) };
    Request::HandOver { agent: AgentId::new("ag_1"), to, accepted }
}

#[test]
fn given_agent_in_the_shown_terminal_when_choosing_with_the_arrows_then_that_one_goes_on_with_the_request() {
    // Given
    let mut desk = open(known);
    shot(&mut desk.cx, desk.window.into(), "handover");

    // When
    desk.press("down", "down");
    desk.write("use the new router");
    desk.press("enter", "enter");

    // Then
    desk.asked("the next one", |request| {
        *request == over(AgentKind::Grok, Some("use the new router"), Accepted::Nothing)
    });
}

#[test]
fn given_agent_that_works_when_accepting_again_after_the_warning_then_it_is_ended() {
    // Given
    let mut desk = open(at_work);

    // When
    desk.press("enter", "enter");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "handover-at-work");
    desk.press("enter", "enter");

    // Then
    desk.asked("it is ended", |request| *request == over(AgentKind::Codex, None, Accepted::To(vec![CUT_OFF.into()])));
}
