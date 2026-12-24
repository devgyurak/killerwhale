//! The panel with the changes and the view that compares files, in a window with a daemon that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point, px};
use kw_app::api::{Edit, Failure, FailureKind, FileName, Look, Reply, Request};
use kw_core::git::ChangeKind;
use kw_core::source_control::{Area, ChangedFile, Content, Discard, LineCount, Versions, WorkingTree};
use kw_core::ui::{ReviewStyle, Ui};
use kw_gui::shell::ReviewChanges;
use rstest::rstest;
use support::desk::{Desk, busy, desk_with, selected};
use support::shot;

const BEFORE: &str = "use crate::session::Session;\n\n/// Where to go after signing in.\npub fn redirect(session: &Session, wanted: Option<&str>) -> String {\n    match wanted {\n        Some(url) => url.to_owned(),\n        None => \"/\".to_owned(),\n    }\n}\n\npub fn sign_out(session: Session) {\n    drop(session);\n}\n";
const AFTER: &str = "use crate::session::Session;\n\n/// Where to go after signing in. Never to another site.\npub fn redirect(session: &Session, wanted: Option<&str>) -> String {\n    match wanted.filter(|url| url.starts_with('/')) {\n        Some(path) => path.to_owned(),\n        None => \"/\".to_owned(),\n    }\n}\n\npub fn sign_out(session: Session) {\n    drop(session);\n}\n";

fn file(path: &str, area: Area, kind: ChangeKind, added: u32, removed: u32) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        original: None,
        area,
        kind,
        conflict: None,
        submodule: None,
        lines: Some(LineCount { added, removed }),
        stamp: 1,
    }
}

fn tree(files: Vec<ChangedFile>) -> WorkingTree {
    let (branch, upstream) = (Some("fix-login".to_owned()), Some("origin/fix-login".to_owned()));
    WorkingTree { head: Some("a".repeat(40)), branch, upstream, ahead: 2, files, ..WorkingTree::default() }
}

fn versions(path: &Path) -> Versions {
    let text = |text: &str| Content::Text(text.to_owned());
    match path.extension().and_then(|end| end.to_str()) {
        Some("rs") => Versions { before: text(BEFORE), after: text(AFTER) },
        Some("png") => Versions { before: Content::Missing, after: Content::Binary },
        _ => Versions { before: Content::Missing, after: text("# Sign in\n\nOnly paths of this site.\n") },
    }
}

type Edits = Arc<Mutex<Result<(), Failure>>>;

/// A window beside whose terminals the changes are listed. Edits end as the second value says.
fn changed(ui: Ui, files: Vec<ChangedFile>) -> (Desk, Edits) {
    let (result, tree): (Edits, _) = (Arc::new(Mutex::new(Ok(()))), tree(files));
    let edits = result.clone();
    let mut desk = desk_with(Ui { has_changes_panel: true, ..ui }, busy(), move |request| match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(tree.clone())))),
        Request::Look { look: Look::Versions { path, .. }, .. } => Some(Ok(Reply::Versions(Box::new(versions(path))))),
        Request::Edit { .. } => Some(edits.lock().unwrap().clone().map(|()| Reply::Done)),
        _ => None,
    });
    desk.opened("se_1");
    desk.asked("the changes", |request| matches!(request, Request::Look { look: Look::Changes, .. }));
    desk.settle();
    (desk, result)
}

fn several() -> Vec<ChangedFile> {
    vec![
        file("crates/web/src/login.rs", Area::Changes, ChangeKind::Modified, 3, 3),
        file("docs/login.md", Area::Changes, ChangeKind::Untracked, 3, 0),
        file("docs/logo.png", Area::Staged, ChangeKind::Added, 0, 0),
    ]
}

fn click(desk: &mut Desk, from_right: f32, y: f32) {
    let window = desk.window.into();
    desk.cx
        .update_window(window, |_, window, cx| {
            let position = point(window.viewport_size().width - px(from_right), px(y));
            let (button, modifiers) = (MouseButton::Left, Modifiers::default());
            let down = MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
            let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        })
        .unwrap();
    desk.cx.run_until_parked();
}

fn edits(desk: &Desk) -> Vec<Edit> {
    let requests = desk.daemon.requests.lock().unwrap();
    let edits = requests.iter().filter_map(|request| match request {
        Request::Edit { edit, .. } => Some(edit.clone()),
        _ => None,
    });
    edits.collect()
}

/// Files whose versions were asked for.
fn compared(desk: &Desk) -> Vec<String> {
    let requests = desk.daemon.requests.lock().unwrap();
    let paths = requests.iter().filter_map(|request| match request {
        Request::Look { look: Look::Versions { path, .. }, .. } => Some(path.display().to_string()),
        _ => None,
    });
    let mut paths: Vec<_> = paths.collect();
    paths.sort();
    paths
}

fn review(desk: &mut Desk) {
    let window = desk.window.into();
    desk.cx.update_window(window, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while compared(desk).len() < several().len() && std::time::Instant::now() < until {
        desk.settle();
    }
    desk.settle();
}

#[test]
fn given_changes_when_reviewing_them_then_the_files_in_view_are_compared() {
    // Given
    let (mut desk, _) = changed(selected("ws_2"), several());

    // When
    review(&mut desk);
    shot(&mut desk.cx, desk.window.into(), "review");

    // Then
    assert_eq!(compared(&desk), ["crates/web/src/login.rs", "docs/login.md", "docs/logo.png"]);
}

#[test]
fn given_choice_to_see_both_sides_when_reviewing_then_they_are_next_to_each_other() {
    // Given
    let review_style = ReviewStyle { is_split: true, ..ReviewStyle::default() };
    let (mut desk, _) = changed(Ui { review: review_style, ..selected("ws_2") }, several());

    // When
    review(&mut desk);
    shot(&mut desk.cx, desk.window.into(), "review-split");

    // Then
    assert_eq!(desk.tabs().iter().filter(|tab| *tab == "review").count(), 1);
}

/// Where the message is typed, from the right and from the top.
const MESSAGE: (f32, f32) = (150.0, 620.0);
const DISCARD_ALL: (f32, f32) = (48.0, 76.0);
const STAGE_ALL: (f32, f32) = (22.0, 76.0);

fn draft(desk: &Desk) -> Option<String> {
    desk.store.read_with(&desk.cx, |store, _| store.ui.messages.values().next().cloned())
}

#[rstest]
#[case::it_works(Ok(()), None)]
#[case::a_hook_refuses(Err("no tests"), Some("Fix it"))]
fn given_message_when_committing_then_it_stays_until_there_is_a_commit(
    #[case] result: Result<(), &'static str>,
    #[case] left: Option<&str>,
) {
    // Given
    let staged = vec![file("a.rs", Area::Staged, ChangeKind::Modified, 1, 1)];
    let (mut desk, edits_end) = changed(selected("ws_2"), staged);
    *edits_end.lock().unwrap() = result.map_err(|why| Failure::new(FailureKind::Conflict, why));
    click(&mut desk, MESSAGE.0, MESSAGE.1);
    desk.write("Fix it");

    // When
    desk.press("cmd-enter", "ctrl-enter");
    desk.asked("a commit", |request| matches!(request, Request::Edit { .. }));
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "commit");

    // Then
    assert_eq!(edits(&desk), [Edit::Commit { message: "Fix it".to_owned() }]);
    assert_eq!(draft(&desk).as_deref(), left);
}

#[test]
fn given_changes_when_throwing_them_away_then_nothing_happens_before_the_user_confirms() {
    // Given
    let (mut desk, _) = changed(selected("ws_2"), several());

    // When
    click(&mut desk, DISCARD_ALL.0, DISCARD_ALL.1);
    let before = edits(&desk);
    shot(&mut desk.cx, desk.window.into(), "discard");
    desk.press("enter", "enter");
    desk.asked("the discard", |request| matches!(request, Request::Edit { .. }));

    // Then
    let discard = |path: &str, kind| Discard { path: path.into(), kind };
    let files =
        vec![discard("crates/web/src/login.rs", ChangeKind::Modified), discard("docs/login.md", ChangeKind::Untracked)];
    assert_eq!((before, edits(&desk)), (vec![], vec![Edit::Discard { files }]));
}

#[test]
fn given_changes_when_staging_all_then_only_those_that_are_not_staged_are_sent() {
    // Given
    let (mut desk, _) = changed(selected("ws_2"), several());

    // When
    click(&mut desk, STAGE_ALL.0, STAGE_ALL.1);
    desk.asked("staging", |request| matches!(request, Request::Edit { .. }));

    // Then
    let files = ["crates/web/src/login.rs", "docs/login.md"].map(|path| FileName(path.into())).to_vec();
    assert_eq!(edits(&desk), [Edit::Stage { files }]);
}
