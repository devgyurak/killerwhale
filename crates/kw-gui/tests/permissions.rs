//! The dialog about what the user has allowed agents to do with other applications.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Reply, Request};
use kw_core::computer::{Answer, Ask, Grant, Permissions};
use kw_gui::shell::ShowPermissions;
use rstest::rstest;
use support::desk::{Desk, busy, desk, selected};
use support::shot;

/// The desk of somebody whose system gives this answer.
fn opened(accessibility: Grant, screenshots: Grant) -> Desk {
    let mut desk = desk(selected("ws_2"), busy());
    desk.answers(move |request| {
        let program = Some("/Applications/killerwhale/kw-computer".into());
        let known = Permissions { accessibility, screenshots, program };
        matches!(request, Request::Computer { .. }).then(|| Ok(Reply::Computer(Ok(Answer::Permissions(known)))))
    });
    desk.does(ShowPermissions);
    desk.asked("the permissions", |request| asks(request, false));
    desk.is_asked();
    desk
}

fn asks(request: &Request, of_the_user: bool) -> bool {
    matches!(request, Request::Computer { ask: Ask::Permissions { request, only: None }, .. } if *request == of_the_user)
}

#[rstest]
#[case::nothing_allowed(Grant::NotGranted, Grant::NotGranted)]
#[case::only_reading_allowed(Grant::Granted, Grant::NotGranted)]
fn given_missing_permission_when_the_user_presses_enter_then_the_system_asks_and_not_before(
    #[case] accessibility: Grant,
    #[case] screenshots: Grant,
) {
    // Given
    let mut desk = opened(accessibility, screenshots);
    let too_early = desk.daemon.asked(|request| asks(request, true));
    shot(&mut desk.cx, desk.window.into(), "permissions");

    // When
    desk.press("enter", "enter");

    // Then
    desk.asked("the question of the system", |request| asks(request, true));
    assert!(!too_early);
}

#[rstest]
#[case::allowed(Grant::Granted)]
#[case::not_needed(Grant::NotNeeded)]
fn given_nothing_missing_when_the_user_presses_enter_then_the_system_does_not_ask(#[case] grant: Grant) {
    // Given
    let mut desk = opened(grant, grant);

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert!(!desk.daemon.asked(|request| asks(request, true)));
}
