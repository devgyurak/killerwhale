//! The dialog that backs the settings up and restores them.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Failure, FailureKind, Reply, Request};
use kw_app::backup::BackUp;
use kw_core::backup::{BackupView, Kept, Origin, Readers, Secret, Shelf};
use kw_core::settings::{Difference, Settings};
use kw_gui::shell::{ShowBackups, ShowSettings};
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, chosen, desk, selected};
use support::shot;

const PRIVATE: &str = "git@github.com:me/settings.git";
const PASSWORD: &str = "blue otter plays chess";

fn kept(id: &str, computer: &str, changes: &[(&str, &str)]) -> Kept {
    let change = |(name, to): &(&str, &str)| Difference { name: (*name).into(), from: None, to: Some((*to).into()) };
    Kept {
        id: id.into(),
        made_at: 1_798_761_599_999,
        computer: computer.into(),
        system: std::env::consts::OS.into(),
        changes: changes.iter().map(change).collect(),
        differs_elsewhere: false,
        is_readable: true,
    }
}

fn shelf() -> Shelf {
    let kept = vec![
        kept("a1", "studio", &[]),
        kept("b2", "laptop", &[("text_size", "115"), ("editor.wrap", "true")]),
        Kept { is_readable: false, ..kept("c3", "laptop", &[]) },
    ];
    Shelf { kept, closed: 2 }
}

fn view() -> BackupView {
    BackupView { repository: Some(PRIVATE.into()), last: Some(1), ..BackupView::default() }
}

/// A daemon whose repository has these backups, or none yet.
fn answers(desk: &Desk, shelf: Option<Shelf>) {
    desk.answers(move |request| match request {
        Request::ListOrigins => {
            let origin = |project: &str, address: &str| Origin { project: project.into(), address: address.into() };
            let shop = origin("shop", "https://github.com/acme/shop.git");
            Some(Ok(Reply::Origins(vec![shop, origin("notes", PRIVATE)])))
        }
        Request::AskReaders { repository } => {
            Some(Ok(Reply::Readers(if repository == PRIVATE { Readers::Invited } else { Readers::Everybody })))
        }
        Request::ListBackups { password, .. } if password.expose() != PASSWORD => {
            Some(Err(Failure::new(FailureKind::Conflict, "the password does not open the backups there")))
        }
        Request::ListBackups { .. } => {
            let none = || Failure::new(FailureKind::NotFound, "this repository has no backups of killerwhale");
            Some(shelf.clone().map(|shelf| Reply::Shelf(Box::new(shelf))).ok_or_else(none))
        }
        Request::BackUpSettings(ask) => {
            Some(Ok(Reply::Backup(Box::new(BackupView { is_automatic: ask.is_automatic == Some(true), ..view() }))))
        }
        Request::StopBackups { .. } => Some(Ok(Reply::Backup(Box::new(view())))),
        Request::RestoreSettings { .. } => Some(Ok(Reply::Backup(Box::new(BackupView { can_undo: true, ..view() })))),
        _ => None,
    });
}

fn with_view(view: &BackupView) -> Value {
    let mut value = chosen(Settings::default(), busy());
    value["backup"] = json!(view);
    value
}

fn with_dialog(view: &BackupView, shelf: Option<Shelf>) -> Desk {
    let mut desk = desk(selected("ws_2"), with_view(view));
    desk.opened("se_1");
    answers(&desk, shelf);
    desk.does(ShowBackups);
    desk.settle();
    desk
}

/// What was asked that changes something.
fn changes(desk: &Desk) -> Vec<Request> {
    let is_change = |request: &&Request| {
        matches!(
            request,
            Request::BackUpSettings(_)
                | Request::RestoreSettings { .. }
                | Request::StopBackups { .. }
                | Request::UndoRestore
        )
    };
    desk.daemon.requests.lock().unwrap().iter().filter(is_change).cloned().collect()
}

fn press(desk: &mut Desk, keys: &[&'static str]) {
    for key in keys {
        desk.press(key, key);
    }
    desk.settle();
}

fn backed_up(is_automatic: bool, replaces_password: bool) -> Request {
    Request::BackUpSettings(BackUp {
        repository: Some(PRIVATE.into()),
        password: Some(Secret::new(PASSWORD.into())),
        is_automatic: Some(is_automatic),
        replaces_password,
    })
}

#[test]
fn given_repository_without_backups_when_typing_a_password_then_it_is_asked_for_once_more_before_anything_is_pushed() {
    // Given
    let mut desk = with_dialog(&BackupView::default(), None);
    desk.write(PRIVATE);
    press(&mut desk, &["tab"]);
    desk.write(PASSWORD);

    // When
    press(&mut desk, &["enter"]);
    let before = changes(&desk);
    shot(&mut desk.cx, desk.window.into(), "backups-first");
    desk.write("blue otter plays chests");
    press(&mut desk, &["enter"]);
    let with_a_slip = changes(&desk);
    press(&mut desk, &["backspace", "backspace", "backspace"]);
    desk.write("ss");
    press(&mut desk, &["enter"]);

    // Then
    assert_eq!((before, with_a_slip), (vec![], vec![]));
    assert_eq!(changes(&desk), [backed_up(false, false)]);
    shot(&mut desk.cx, desk.window.into(), "backups-made");
}

#[test]
fn given_wrong_password_when_backing_up_then_nothing_is_pushed() {
    // Given
    let mut desk = with_dialog(&view(), Some(shelf()));
    desk.write("wrong");

    // When
    press(&mut desk, &["enter"]);

    // Then
    assert_eq!(changes(&desk), []);
    shot(&mut desk.cx, desk.window.into(), "backups-wrong");
}

#[test]
fn given_automatic_backups_when_pressing_enter_without_a_password_then_the_key_of_the_keychain_is_used() {
    // Given
    let mut desk = with_dialog(&BackupView { is_automatic: true, ..view() }, Some(shelf()));

    // When
    press(&mut desk, &["enter"]);

    // Then
    let expected = BackUp { repository: Some(PRIVATE.into()), is_automatic: Some(true), ..BackUp::default() };
    assert_eq!(changes(&desk), [Request::BackUpSettings(expected)]);
}

#[test]
fn given_backups_when_choosing_one_with_the_arrows_then_what_would_change_is_shown_and_enter_restores_it() {
    // Given
    let mut desk = with_dialog(&view(), Some(shelf()));
    desk.write(PASSWORD);
    press(&mut desk, &["up", "enter"]);

    // When
    press(&mut desk, &["enter"]);
    let same = changes(&desk);
    press(&mut desk, &["down"]);
    shot(&mut desk.cx, desk.window.into(), "backups-list");
    press(&mut desk, &["enter"]);

    // Then
    let expected = Request::RestoreSettings {
        repository: Some(PRIVATE.into()),
        password: Secret::new(PASSWORD.into()),
        backup: "b2".into(),
    };
    assert_eq!(same, [], "it is as now already");
    assert_eq!(changes(&desk), [expected]);
    shot(&mut desk.cx, desk.window.into(), "backups-restored");
}

#[test]
fn given_automatic_backups_when_turning_them_off_with_the_keyboard_then_it_counts_at_once() {
    // Given
    let mut desk = with_dialog(&BackupView { is_automatic: true, ..view() }, Some(shelf()));

    // When
    press(&mut desk, &["up", "up", "enter"]);

    // Then
    assert_eq!(changes(&desk), [Request::StopBackups { forgets: false }]);
}

#[test]
fn given_backups_when_choosing_another_password_then_it_is_typed_twice_and_replaces_the_old_one() {
    // Given
    let mut desk = with_dialog(&view(), Some(shelf()));

    // When
    press(&mut desk, &["up", "up", "up", "enter"]);
    desk.write(PASSWORD);
    press(&mut desk, &["enter", "enter"]);
    let once = changes(&desk);
    desk.write(PASSWORD);
    press(&mut desk, &["enter"]);

    // Then
    assert_eq!(once, []);
    assert_eq!(changes(&desk), [backed_up(false, true)]);
}

#[test]
fn given_list_of_backups_when_pressing_escape_then_the_fields_are_back_and_then_the_dialog_closes() {
    // Given
    let mut desk = with_dialog(&view(), Some(shelf()));
    desk.write(PASSWORD);
    press(&mut desk, &["up", "enter", "escape"]);
    let is_open = |desk: &Desk| desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking());

    // When
    let after_one = is_open(&desk);
    press(&mut desk, &["escape"]);

    // Then
    assert_eq!((after_one, is_open(&desk)), (true, false));
}

#[test]
fn given_settings_when_searching_for_the_backup_then_enter_opens_it() {
    // Given
    let trouble = Some("git may not do that in this repository: no".to_owned());
    let state = BackupView { is_automatic: true, is_behind: true, needs_user: true, trouble, ..view() };
    let mut desk = desk(selected("ws_2"), with_view(&state));
    desk.opened("se_1");
    answers(&desk, None);
    desk.does(ShowSettings);
    desk.settle();
    desk.write("encrypted");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "settings-backup");

    // When
    press(&mut desk, &["enter"]);

    // Then
    let asks = |request: &Request| *request == Request::AskReaders { repository: PRIVATE.into() };
    desk.asked("who can read it", asks);
    shot(&mut desk.cx, desk.window.into(), "backups-trouble");
}

#[rstest]
#[case::lasting(true, Some("The settings are not backed up any more: git may not do that in this repository"))]
#[case::no_network(false, None)]
fn given_backup_that_fails_by_itself_when_it_needs_the_user_then_the_window_says_so(
    #[case] needs_user: bool,
    #[case] expected: Option<&str>,
) {
    // Given
    let mut desk = desk(selected("ws_2"), with_view(&BackupView { is_automatic: true, ..view() }));
    let trouble = Some("git may not do that in this repository".to_owned());

    // When
    desk.learns(with_view(&BackupView { is_automatic: true, needs_user, trouble, ..view() }));

    // Then
    let told = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string));
    assert_eq!(told.as_deref(), expected);
}
