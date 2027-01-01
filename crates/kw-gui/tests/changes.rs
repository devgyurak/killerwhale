//! The panel with the changes and the view that compares files, in a window with a daemon that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px};
use kw_app::api::{Edit, Failure, FailureKind, FileName, Look, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::git::ChangeKind;
use kw_core::id::WorkspaceId;
use kw_core::notes::Note;
use kw_core::session::Session;
use kw_core::source_control::{Area, ChangedFile, Content, Discard, LineCount, Versions, WorkingTree};
use kw_core::ui::{Side, Ui};
use kw_gui::shell::ReviewChanges;
use kw_gui::store::Connection;
use rstest::rstest;
use support::desk::{Desk, busy, desk_with, selected, session};
use support::{shot, wait_for};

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
        on_disk: 7,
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
        Some("csv") => Versions { before: text("a, b\n"), after: text(&"0123456789, ".repeat(30)) },
        _ => Versions { before: Content::Missing, after: text("# Sign in\n\nOnly paths of this site.\n") },
    }
}

type Edits = Arc<Mutex<Result<(), Failure>>>;

/// A window beside whose terminals the changes are listed. Edits end as the second value says.
fn changed(ui: Ui, files: Vec<ChangedFile>) -> (Desk, Edits) {
    let (result, tree): (Edits, _) = (Arc::new(Mutex::new(Ok(()))), tree(files));
    let edits = result.clone();
    let mut desk = desk_with(Ui { side: Some(Side::Changes), ..ui }, busy(), move |request| match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(tree.clone())))),
        Request::Look { look: Look::Versions { path, .. }, .. } => Some(Ok(Reply::Versions(Box::new(versions(path))))),
        Request::Edit { .. } => Some(edits.lock().unwrap().clone().map(|()| Reply::Done)),
        _ => None,
    });
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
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
    // On a busy computer the changes are looked at again in the meantime.
    paths.dedup();
    paths
}

fn review(desk: &mut Desk) {
    let window = desk.window.into();
    desk.cx.update_window(window, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the files", |cx| {
        let review = shell.update(cx, |shell, cx| shell.review_shown(cx));
        review.is_some_and(|review| !review.read_with(cx, |review, _| review.is_loading()))
    });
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
fn given_classes_first_when_clicking_a_file_in_the_changes_panel_then_its_lines_are_shown_and_the_setting_stays() {
    // Given
    let (mut desk, _) = changed(selected("ws_2"), several());
    review(&mut desk);
    desk.chooses(|settings| settings.review.shows_classes = true);

    // When
    click(&mut desk, 150.0, 100.0);
    desk.settle();
    desk.does(kw_gui::review::ToggleWrap);
    desk.settle();

    // Then
    let settings = desk.store.read_with(&desk.cx, |store, _| store.settings.review);
    assert!(settings.shows_classes);
    assert!(settings.wraps);
    assert!(!desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
}

#[test]
fn given_choice_to_see_both_sides_when_reviewing_then_they_are_next_to_each_other() {
    // Given
    let (mut desk, _) = changed(selected("ws_2"), several());
    desk.chooses(|settings| settings.review.is_split = true);

    // When
    review(&mut desk);
    shot(&mut desk.cx, desk.window.into(), "review-split");

    // Then
    assert_eq!(desk.tabs().iter().filter(|tab| *tab == "review").count(), 1);
}

/// Whether two pictures of the lines are the same, without the bar below them.
fn same_lines(one: &image::RgbaImage, other: &image::RgbaImage) -> bool {
    let lines = |picture: &image::RgbaImage| image::imageops::crop_imm(picture, 562, 190, 1100, 1100).to_image();
    lines(one) == lines(other)
}

/// The bar below the lines, and a place on them.
const BAR: (f32, f32) = (330.0, 690.0);
const ON_LINES: (f32, f32) = (500.0, 300.0);

#[rstest]
#[case::in_one_column(false)]
#[case::side_by_side(true)]
fn given_line_that_is_too_long_when_scrolling_sideways_then_it_moves_and_the_bar_brings_it_back(
    #[case] is_split: bool,
) {
    // Given
    let long = vec![file("numbers.csv", Area::Changes, ChangeKind::Modified, 1, 1)];
    let (mut desk, _) = changed(selected("ws_2"), long);
    desk.chooses(|settings| settings.review.is_split = is_split);
    review(&mut desk);
    let before = shot(&mut desk.cx, desk.window.into(), "review-long");

    // When
    desk.scroll_by(ON_LINES.0, ON_LINES.1, (-120.0, 0.0));
    let moved = shot(&mut desk.cx, desk.window.into(), "review-long-moved");
    desk.drag(BAR, (BAR.0 - 300.0, BAR.1), "review-long-held");
    let back = shot(&mut desk.cx, desk.window.into(), "review-long-back");

    // Then
    assert_eq!((same_lines(&before, &moved), same_lines(&before, &back)), (false, true));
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
    desk.pass(500);
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.asked("the discard", |request| matches!(request, Request::Edit { .. }));

    // Then
    let discard = |path: &str, kind| Discard { path: path.into(), kind, on_disk: 7 };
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

fn notes(desk: &Desk) -> Vec<Note> {
    desk.store.read_with(&desk.cx, |store, _| store.notes(&WorkspaceId::new("ws_2")).to_vec())
}

fn note(first: u32, last: u32, text: &str) -> Note {
    Note { path: "crates/web/src/login.rs".into(), first, last, text: text.into(), unverified: false }
}

/// Moves the mouse from one place to another with its button down.
fn drag(desk: &mut Desk, from: (f32, f32), to: (f32, f32)) {
    let window = desk.window.into();
    let place = |(x, y): (f32, f32)| point(px(x), px(y));
    let (button, modifiers) = (MouseButton::Left, Modifiers::default());
    let down = MouseDownEvent { button, position: place(from), modifiers, click_count: 1, first_mouse: false };
    let over = MouseMoveEvent { position: place(to), pressed_button: Some(button), modifiers };
    let up = MouseUpEvent { button, position: place(to), modifiers, click_count: 1 };
    let events = [PlatformInput::MouseDown(down), PlatformInput::MouseMove(over), PlatformInput::MouseUp(up)];
    for event in events {
        desk.cx.update_window(window, |_, window, cx| window.dispatch_event(event, cx)).unwrap();
        desk.cx.run_until_parked();
    }
}

/// Chooses "Collect" in the open card with the keyboard.
fn collect(desk: &mut Desk) {
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("enter", "enter");
}

/// The changes, with a note about the first changed line.
fn noted(text: &str) -> Desk {
    let (mut desk, _) = changed(selected("ws_2"), several());
    review(&mut desk);
    desk.press("f7", "f7");
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write(text);
    shot(&mut desk.cx, desk.window.into(), "note-draft");
    collect(&mut desk);
    desk.settle();
    desk
}

/// Numbers of the lines 5 and 6 of the new version.
const LINE_5: (f32, f32) = (300.0, 266.0);
const LINE_6: (f32, f32) = (300.0, 285.0);
/// From the right and from the top.
const SEND: (f32, f32) = (700.0, 112.0);
const START: (f32, f32) = (602.0, 112.0);

#[test]
fn given_line_of_a_change_when_writing_a_note_then_it_belongs_to_that_line() {
    // Given
    let text = "Say why";

    // When
    let mut desk = noted(text);
    shot(&mut desk.cx, desk.window.into(), "note");

    // Then
    assert_eq!(notes(&desk), [note(3, 3, "Say why")]);
}

#[test]
fn given_text_in_the_field_when_dragging_over_other_lines_then_it_is_kept_and_the_next_note_is_about_those() {
    // Given
    let (mut desk, _) = changed(selected("ws_2"), several());
    review(&mut desk);
    drag(&mut desk, LINE_6, LINE_6);
    desk.write("First");

    // When
    drag(&mut desk, LINE_6, LINE_5);
    shot(&mut desk.cx, desk.window.into(), "note-range");
    desk.write("Second");
    collect(&mut desk);

    // Then
    assert_eq!(notes(&desk), [note(6, 6, "First"), note(5, 6, "Second")]);
}

#[test]
fn given_note_that_is_being_written_when_its_view_is_closed_then_it_is_kept() {
    // Given
    let (mut desk, _) = changed(selected("ws_2"), several());
    review(&mut desk);
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Half a");

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(1, 1, "Half a")]);
}

#[test]
fn given_note_that_is_being_written_when_the_application_quits_then_the_daemon_has_it() {
    // Given
    let (mut desk, _) = changed(selected("ws_2"), several());
    review(&mut desk);
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Half a");

    // When
    desk.cx.update(|cx| cx.shutdown());

    // Then
    assert!(desk.daemon.asked(|request| stores(request, &note(1, 1, "Half a"))));
}

#[test]
fn given_note_being_written_when_quitting_without_a_daemon_then_it_asks_and_keeps_the_note() {
    // Given
    let (mut desk, _) = changed(selected("ws_2"), several());
    review(&mut desk);
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Half a");
    desk.store.update(&mut desk.cx, |store, _| store.connection = Connection::Lost("gone".into()));

    // When
    let shell = desk.shell();
    let asked = desk
        .cx
        .update_window(desk.window.into(), |_, window, cx| {
            shell.update(cx, |shell, cx| (shell.may_leave(window, cx), shell.is_asking()))
        })
        .unwrap();

    // Then
    assert_eq!(asked, (false, true));
    assert_eq!(notes(&desk), [note(1, 1, "Half a")]);
}

fn sends_note(request: &Request) -> bool {
    matches!(request, Request::PromptAgent { .. } | Request::ReviewAgent { .. })
}

fn stores(request: &Request, note: &Note) -> bool {
    matches!(request, Request::SaveUi { ui } if ui.notes.values().any(|notes| notes.contains(note)))
}

#[rstest]
#[case::it_has_them("note-sent", Ok(()), 0)]
#[case::it_asks_something("note-refused", Err("the agent waits for an answer"), 1)]
fn given_note_when_sending_it_then_it_stays_until_the_agent_has_it(
    #[case] picture: &str,
    #[case] result: Result<(), &'static str>,
    #[case] left: usize,
) {
    // Given
    let mut desk = noted("Say why");
    desk.answers(move |request| {
        let is_prompt = sends_note(request);
        is_prompt.then(|| result.map(|()| Reply::Done).map_err(|why| Failure::new(FailureKind::Conflict, why)))
    });

    // When
    click(&mut desk, SEND.0, SEND.1);
    desk.asked("the prompt", |request| {
        says(request, "File: crates/web/src/login.rs\nLine: 3\nUser comment: \"Say why\"")
    });
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), picture);

    // Then
    assert_eq!(notes(&desk).len(), left);
}

#[test]
fn given_note_when_starting_an_agent_for_it_then_it_is_told_and_the_note_is_gone() {
    // Given
    let mut desk = noted("Say why");
    let new: Session = serde_json::from_value(session("se_9", "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    desk.answers(move |request| starting(request, &new));

    // When
    click(&mut desk, START.0, START.1);
    desk.settle();
    desk.write("Look at this");
    shot(&mut desk.cx, desk.window.into(), "note-start");
    desk.press("enter", "enter");
    desk.asked("the agent", |request| {
        starts(request, "Look at this\n\nFile: crates/web/src/login.rs\nLine: 3\nUser comment: \"Say why\"")
    });
    desk.settle();

    // Then
    assert_eq!(notes(&desk), []);
}

fn starting(request: &Request, new: &Session) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgents => Some(Ok(Reply::Installed(vec![AgentKind::Claude]))),
        Request::StartAgent(_) | Request::StartAgentWithNotes(_) | Request::StartAgentForNotes(_) => {
            Some(Ok(Reply::Session(new.clone())))
        }
        Request::DeliverStartNotes { .. } => Some(Ok(Reply::Done)),
        _ => None,
    }
}

fn starts(request: &Request, wanted: &str) -> bool {
    matches!(request, Request::StartAgentWithNotes(new) | Request::StartAgentForNotes(new) if new.prompt.as_deref() == Some(wanted))
}

fn says(request: &Request, wanted: &str) -> bool {
    matches!(request, Request::ReviewAgent { agent, text, unsure: false, workspace: Some(workspace), .. } if agent.as_str() == "ag_1" && workspace.as_str() == "ws_2" && text == wanted)
}
