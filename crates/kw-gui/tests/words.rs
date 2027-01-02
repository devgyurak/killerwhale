//! The window in other languages, and with texts that are longer than the English ones.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::{Action, App, MouseButton};
use image::{Rgba, RgbaImage};
use kw_app::api::{Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::backup::BackupView;
use kw_core::words::Language;
use kw_gui::shell::{
    HandOver, NewWorktree, RemoveWorktree, SetCheck, ShowBackups, ShowHooks, ShowKeys, ShowPermissions, ShowSettings,
    ShowTurns, StartAgent,
};
use kw_gui::store::now;
use kw_gui::words::of_system;
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk, desk_of, desk_with_globals, facts, selected};
use support::{lengthen, shot};

fn picture(desk: &mut Desk, name: &str) -> RgbaImage {
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), name)
}

/// Agents that have been at it for so long that nothing about the time changes between two pictures.
fn long_busy() -> Value {
    let mut busy = busy();
    let agents = busy["agents"].as_array_mut().unwrap();
    agents.iter_mut().for_each(|agent| agent["status"]["since"] = json!(now() - 50 * 3_600_000));
    busy
}

#[rstest]
#[case::with_a_field("field", &StartAgent)]
#[case::with_choices("choices", &ShowSettings)]
fn given_open_dialog_when_choosing_another_language_then_it_looks_as_if_it_had_begun_with_it(
    #[case] name: &str,
    #[case] action: &dyn Action,
) {
    // Given
    let mut korean =
        desk_with_globals(selected("ws_2"), long_busy(), |cx: &mut App| of_system(&["ko-KR".to_owned()], cx));
    korean.chooses(|settings| settings.language = Some(Language::Korean));
    korean.does_one(action);
    let wanted = picture(&mut korean, &format!("korean-{name}"));
    let mut desk =
        desk_with_globals(selected("ws_2"), long_busy(), |cx: &mut App| of_system(&["ko-KR".to_owned()], cx));
    desk.chooses(|settings| settings.language = Some(Language::English));
    desk.does_one(action);
    let english = picture(&mut desk, &format!("english-{name}"));

    // When
    desk.chooses(|settings| settings.language = Some(Language::Korean));
    let changed = picture(&mut desk, &format!("changed-{name}"));

    // Then
    assert!(english != wanted, "the languages look the same");
    assert!(changed == wanted, "something is still in English");
}

/// Two pixels of the picture are one point.
const POINT: u32 = 2;

/// What a dialog leaves free at its sides, without the round corners and the light around a field.
fn free() -> impl Iterator<Item = u32> {
    10 * POINT..13 * POINT
}

/// Points above the title of every dialog, in the middle of the window.
const IN_DIALOGS: (u32, u32) = (590, 102);

/// Is there only ground at the sides of the dialog, from its top to its bottom, and is all of it in the window?
fn holds_its_content(picture: &RgbaImage, inside: (u32, u32)) -> bool {
    let at = |x: u32, y: u32| *picture.get_pixel(x, y);
    let (x, y) = (inside.0 * POINT, inside.1 * POINT);
    let ground: Rgba<u8> = at(x, y);
    let left = (0..x).rev().find(|x| at(*x, y) != ground).unwrap();
    let right = (x..picture.width()).find(|x| at(*x, y) != ground).unwrap();
    let ends = |x: u32| (y..picture.height()).find(|y| at(x, *y) != ground);
    let sides: Vec<_> = free().flat_map(|step| [ends(left + step), ends(right - step)]).collect();
    // Below its end nothing of it may come again.
    let is_over = |end: u32| free().all(|step| at(left + step, end + 4 * POINT) != ground);
    sides[0].is_some_and(|end| end - y > 60 * POINT && is_over(end)) && sides.iter().all(|end| *end == sides[0])
}

fn with_long_texts(action: &dyn Action) -> Desk {
    lengthen();
    let mut desk = desk(selected("ws_2"), busy());
    desk.opened("se_1");
    desk.answers(|request| match request {
        Request::InstalledAgents | Request::InstalledAgentsIn { .. } => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude, AgentKind::Codex])))
        }
        Request::PlanRemoval { .. } => Some(Ok(Reply::Plan { facts: Box::new(facts()), blockers: Vec::new() })),
        _ => None,
    });
    desk.does_one(action);
    desk
}

#[rstest]
#[case::settings("settings", &ShowSettings)]
#[case::new_worktree("new-worktree", &NewWorktree)]
#[case::agent("agent", &StartAgent)]
#[case::removal("removal", &RemoveWorktree)]
#[case::command_for_tests("tests", &SetCheck)]
#[case::another_agent("another-agent", &HandOver)]
#[case::hooks("hooks", &ShowHooks)]
#[case::permissions("permissions", &ShowPermissions)]
#[case::backups("backups", &ShowBackups)]
#[case::earlier_files("turns", &ShowTurns)]
fn given_texts_that_are_much_longer_when_opening_a_dialog_then_nothing_leaves_it(
    #[case] name: &str,
    #[case] action: &dyn Action,
) {
    // Given
    let mut desk = with_long_texts(action);

    // When
    let picture = picture(&mut desk, &format!("long-{name}"));

    // Then
    assert!(holds_its_content(&picture, IN_DIALOGS));
}

/// "Restart it…" in the line about an older daemon, with long texts.
const RESTART: (f32, f32) = (1080.0, 52.0);

#[test]
fn given_texts_that_are_much_longer_when_asking_whether_to_restart_the_daemon_then_nothing_leaves_the_dialog() {
    // Given
    lengthen();
    let mut desk = desk(selected("ws_2"), busy());
    *desk.daemon.version.lock().unwrap() = Some("0.0.9".to_owned());
    desk.store.update(&mut desk.cx, |_, cx| cx.notify());
    picture(&mut desk, "long-older-daemon");

    // When
    desk.click(MouseButton::Left, RESTART.0, RESTART.1);
    let picture = picture(&mut desk, "long-restart");

    // Then
    assert!(holds_its_content(&picture, IN_DIALOGS));
}

#[test]
fn given_texts_that_are_much_longer_when_a_restoring_can_be_undone_then_nothing_leaves_the_dialog() {
    // Given
    lengthen();
    let mut value = busy();
    let repository = Some("git@github.com:me/settings.git".to_owned());
    value["backup"] = json!(BackupView { repository, last: Some(1), can_undo: true, ..BackupView::default() });
    let mut desk = desk(selected("ws_2"), value);

    // When
    desk.does_one(&ShowBackups);
    let picture = picture(&mut desk, "long-restored");

    // Then
    assert!(holds_its_content(&picture, IN_DIALOGS));
}

/// The last sign in the bar on top, which shows the panel on the right.
fn last_sign(size: (f32, f32), name: &str) -> RgbaImage {
    let mut desk = desk_of(size, selected("ws_2"), busy(), |_| None);
    let picture = picture(&mut desk, name);
    image::imageops::crop_imm(&picture, picture.width() - 40 * POINT, 0, 40 * POINT, 28 * POINT).to_image()
}

#[rstest]
#[case::names_that_have_no_room((1180.0, 720.0))]
#[case::names_that_have_room((1900.0, 720.0))]
fn given_views_with_much_longer_names_when_drawing_the_title_bar_then_they_do_not_cover_what_is_beside_them(
    #[case] size: (f32, f32),
) {
    // Given
    let usual = last_sign(size, &format!("bar-{}", size.0));
    lengthen();

    // When
    let beside_long_names = last_sign(size, &format!("long-bar-{}", size.0));

    // Then
    assert!(beside_long_names == usual);
}

/// The begin of the name of the only command that the settings have found.
fn name_of_command(desk: &mut Desk, name: &str) -> RgbaImage {
    let picture = picture(desk, name);
    image::imageops::crop_imm(&picture, 391 * POINT, 252 * POINT, 100 * POINT, 24 * POINT).to_image()
}

#[test]
fn given_texts_that_are_much_longer_when_a_command_waits_for_keys_then_its_name_can_still_be_read() {
    // Given
    lengthen();
    let mut desk = desk(selected("ws_2"), busy());
    desk.does(ShowKeys);
    desk.write("side_panel");
    let before = name_of_command(&mut desk, "long-keys");

    // When
    desk.press("enter", "enter");
    let waiting = name_of_command(&mut desk, "long-keys-listening");

    // Then
    assert!(waiting == before);
}
