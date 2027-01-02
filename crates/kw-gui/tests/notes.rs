//! Choosing lines, writing notes, and sending them to agents.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    Entity, EntityInputHandler, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
    point, px,
};
use kw_app::api::{Failure, FailureKind, Look, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::git::ChangeKind;
use kw_core::id::{AgentId, SessionId, WorkspaceId};
use kw_core::notes::Note;
use kw_core::session::Session;
use kw_core::source_control::{Area, ChangedFile, Comparison, Content, LineCount, Versions, WorkingTree};
use kw_core::ui::{Side, Ui};
use kw_gui::review::Review;
use kw_gui::shell::{RemoveProject, RemoveWorktree, ReviewChanges, StartWithNotes};
use kw_gui::store::Connection;
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk_with, selected, session};
use support::{shot, wait_for};

const PATH: &str = "crates/web/src/login.rs";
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
        Some("md") => Versions { before: Content::Missing, after: text("# Sign in\n\nOnly paths of this site.\n") },
        _ => Versions { before: Content::Missing, after: Content::Binary },
    }
}

type Extra = Arc<dyn Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync>;

/// A window beside whose terminals the changes are listed, with the given files, versions and extra answers.
fn changed_with(
    ui: Ui,
    files: Vec<ChangedFile>,
    versions: impl Fn(&Path) -> Versions + Send + Sync + 'static,
    extra: Extra,
) -> Desk {
    let tree = tree(files);
    let versions = Arc::new(versions);
    let ui = Ui { side: Some(Side::Changes), ..ui };
    let mut desk = desk_with(ui, busy(), move |request| match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(tree.clone())))),
        Request::Look { look: Look::Versions { path, .. }, .. } => Some(Ok(Reply::Versions(Box::new(versions(path))))),
        Request::Edit { .. } => Some(Ok(Reply::Done)),
        other => extra(other),
    });
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    desk.settle();
    desk
}

fn standard_answers(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(tree(vec![
            file(PATH, Area::Changes, ChangeKind::Modified, 3, 3),
            file("docs/login.md", Area::Changes, ChangeKind::Untracked, 3, 0),
            file("docs/logo.png", Area::Staged, ChangeKind::Added, 0, 0),
        ]))))),
        Request::Look { look: Look::Versions { path, .. }, .. } => Some(Ok(Reply::Versions(Box::new(versions(path))))),
        _ => None,
    }
}

fn with_value(value: Value) -> Desk {
    let mut desk = desk_with(Ui { side: Some(Side::Changes), ..selected("ws_2") }, value, standard_answers);
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    desk.settle();
    desk
}

fn held_prompt_answer(
    request: &Request,
    blocked: &Mutex<std::sync::mpsc::Receiver<()>>,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::PromptAgent { .. } | Request::ReviewAgent { .. } => {
            blocked.lock().unwrap().recv().unwrap();
            Some(Ok(Reply::Done))
        }
        _ => None,
    }
}

fn saves_text(ui: &kw_core::ui::Ui, text: &str) -> bool {
    ui.notes.values().any(|notes| notes.iter().any(|note| note.text == text))
}

fn saves_note(request: &Request, text: &str) -> bool {
    matches!(request, Request::SaveUi { ui } if saves_text(ui, text))
}

fn launches_note(request: &Request, wanted: &str) -> bool {
    matches!(request, Request::StartAgentForNotes(new) if new.prompt.as_deref() == Some(wanted))
}

fn starts_agent(request: &Request) -> bool {
    matches!(request, Request::StartAgentForNotes(_))
}

fn asks_installed_in(request: &Request) -> bool {
    matches!(request, Request::InstalledAgentsIn { workspace } if *workspace == WorkspaceId::new("ws_2"))
}

fn starts_agent_without_notes(request: &Request) -> bool {
    matches!(request, Request::StartAgent(_))
}

fn starts_codex(request: &Request) -> bool {
    matches!(request, Request::StartAgent(new) if new.kind == AgentKind::Codex)
}

fn sends_note(request: &Request) -> bool {
    matches!(request, Request::PromptAgent { .. } | Request::ReviewAgent { .. })
}

fn first_launch_prompt(requests: &[Request]) -> Option<String> {
    requests.iter().find_map(|request| match request {
        Request::StartAgent(new) | Request::StartAgentForNotes(new) => new.prompt.clone(),
        _ => None,
    })
}

fn agent_start_answers(
    request: &Request,
    gate: &Mutex<std::sync::mpsc::Receiver<()>>,
    new: &Session,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgents => Some(Ok(Reply::Installed(vec![AgentKind::Claude]))),
        Request::StartAgent(_) | Request::StartAgentForNotes(_) => {
            gate.lock().unwrap().recv().unwrap();
            Some(Ok(Reply::Session(new.clone())))
        }
        Request::DeliverStartNotes { .. } => Some(Ok(Reply::Done)),
        _ => None,
    }
}

fn sending_and_starting_answers(
    request: &Request,
    gate: &Mutex<std::sync::mpsc::Receiver<()>>,
    new: &Session,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::PromptAgent { .. } | Request::ReviewAgent { .. } => held_prompt_answer(request, gate),
        Request::InstalledAgents => Some(Ok(Reply::Installed(vec![AgentKind::Claude]))),
        Request::StartAgent(_) | Request::StartAgentForNotes(_) => Some(Ok(Reply::Session(new.clone()))),
        Request::DeliverStartNotes { .. } => Some(Ok(Reply::Done)),
        _ => None,
    }
}

fn holds_saving_note(
    request: &Request,
    text: &str,
    gate: &Mutex<Option<std::sync::mpsc::Receiver<()>>>,
) -> Option<Result<Reply, Failure>> {
    if saves_note(request, text)
        && let Some(gate) = gate.lock().unwrap().take()
    {
        gate.recv().unwrap();
    }
    None
}

fn refuses_saving_note(request: &Request, text: &str) -> Option<Result<Reply, Failure>> {
    saves_note(request, text).then(|| Err(Failure::new(FailureKind::Unavailable, "the note was not stored")))
}

fn starting_answers(request: &Request, new: &Session) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgents => Some(Ok(Reply::Installed(vec![AgentKind::Claude]))),
        Request::StartAgent(_) | Request::StartAgentForNotes(_) => Some(Ok(Reply::Session(new.clone()))),
        Request::DeliverStartNotes { .. } => Some(Ok(Reply::Done)),
        other => standard_answers(other),
    }
}

fn asked_versions_of(request: &Request, path: &str) -> bool {
    matches!(request, Request::Look { look: Look::Versions { path: own, .. }, .. } if own == Path::new(path))
}

fn extend_down(desk: &mut Desk, times: usize) {
    for _ in 0..times {
        desk.press("shift-down", "shift-down");
    }
}

fn wait_for_versions(desk: &mut Desk, checking: Entity<Review>, path: &'static str, before: usize) {
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the refreshed comparison", |cx| {
        daemon.count(|request| asked_versions_of(request, path)) > before
            && !checking.read_with(cx, |review, _| review.is_loading())
    });
}

const CAPPED: &str = "z.rs";

fn capped_versions(path: &Path) -> Versions {
    if path == Path::new(CAPPED) {
        Versions {
            before: Content::Text("old\none\ntwo\n".to_owned()),
            after: Content::Text("one\ntwo\nthree\n".to_owned()),
        }
    } else {
        versions(path)
    }
}

fn capped_staged(hidden: bool) -> Desk {
    let staged = file(CAPPED, Area::Staged, ChangeKind::Modified, 1, 0);
    let listed = WorkingTree {
        head: Some("a".repeat(40)),
        branch: Some("fix-login".to_owned()),
        files: vec![staged.clone()],
        left_out: 5,
        ..WorkingTree::default()
    };
    let mut files = vec![staged];
    if hidden {
        files.push(file(CAPPED, Area::Changes, ChangeKind::Modified, 1, 0));
    }
    let exact = WorkingTree { files, ..WorkingTree::default() };
    let mut desk =
        desk_with(Ui { side: Some(Side::Changes), ..selected("ws_2") }, busy(), move |request| match request {
            Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(listed.clone())))),
            Request::Look { look: Look::Versions { path, .. }, .. } => {
                Some(Ok(Reply::Versions(Box::new(capped_versions(path)))))
            }
            Request::Look { look: Look::ChangesAtMany { .. }, .. } => {
                Some(Ok(Reply::WorkingTree(Box::new(exact.clone()))))
            }
            _ => None,
        });
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    desk.settle();
    desk
}

fn capped_staged_with(hidden: Arc<AtomicBool>, fail_once: Arc<AtomicBool>) -> Desk {
    let staged = file(CAPPED, Area::Staged, ChangeKind::Modified, 1, 0);
    let listed = WorkingTree {
        head: Some("a".repeat(40)),
        branch: Some("fix-login".to_owned()),
        files: vec![staged.clone()],
        left_out: 5,
        ..WorkingTree::default()
    };
    let exact_staged = staged.clone();
    let mut desk =
        desk_with(Ui { side: Some(Side::Changes), ..selected("ws_2") }, busy(), move |request| match request {
            Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(listed.clone())))),
            Request::Look { look: Look::Versions { path, .. }, .. } => {
                Some(Ok(Reply::Versions(Box::new(capped_versions(path)))))
            }
            Request::Look { look: Look::ChangesAtMany { .. }, .. } => {
                if fail_once.swap(false, Ordering::SeqCst) {
                    return Some(Err(Failure::new(FailureKind::Unavailable, "the exact entries are not there")));
                }
                let mut files = vec![exact_staged.clone()];
                if hidden.load(Ordering::SeqCst) {
                    files.push(file(CAPPED, Area::Changes, ChangeKind::Modified, 1, 0));
                }
                Some(Ok(Reply::WorkingTree(Box::new(WorkingTree { files, ..WorkingTree::default() }))))
            }
            _ => None,
        });
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    desk.settle();
    desk
}

fn place_staged_when_ready(desk: &mut Desk, path: &str, line: u32) -> (f32, f32) {
    let view = shown(desk);
    let mut found = None;
    wait_for(&mut desk.cx, "the staged line", |cx| {
        found = view.read_with(cx, |review, _| review.line_place_in(Path::new(path), line, Some(Area::Staged)));
        found.is_some()
    });
    found.unwrap()
}

fn staged_then_unstaged_answers(
    changed: Arc<AtomicBool>,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    let staged = file(CAPPED, Area::Staged, ChangeKind::Modified, 0, 0);
    let listed = WorkingTree {
        head: Some("a".repeat(40)),
        branch: Some("fix-login".to_owned()),
        files: vec![staged],
        ..WorkingTree::default()
    };
    move |request| match request {
        Request::Look { look: Look::Versions { path, comparison, .. }, .. } => {
            if path != Path::new(CAPPED) {
                return Some(Ok(Reply::Versions(Box::new(versions(path)))));
            }
            let lines: String = (1..=10).map(|line| format!("line {line}\n")).collect();
            let after = if *comparison == Comparison::Unstaged && changed.load(Ordering::SeqCst) {
                format!("inserted one\ninserted two\n{lines}")
            } else {
                lines
            };
            Some(Ok(Reply::Versions(Box::new(Versions {
                before: Content::Text("old\n".to_owned()),
                after: Content::Text(after),
            }))))
        }
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(listed.clone())))),
        _ => None,
    }
}

fn wait_for_exact_entries(desk: &mut Desk) {
    desk.asked("the exact entries", |request| {
        matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })
    });
    desk.settle();
    desk.cx.run_until_parked();
}

const COLLAPSE: &str = "docs/collapse.txt";

fn collapse_versions(path: &Path) -> Versions {
    if path == Path::new(COLLAPSE) {
        Versions {
            before: Content::Text("a\nb\nc\nd\nfive old\nsix old\nseven\neight\n".to_owned()),
            after: Content::Text("a\nb\nc\nd\nfive new\nseven\neight\n".to_owned()),
        }
    } else {
        versions(path)
    }
}

const GAP_REFRESH: &str = "docs/gap-refresh.txt";

fn gap_refresh_versions_fn(flag: Arc<AtomicBool>) -> impl Fn(&Path) -> Versions + Send + Sync + 'static {
    move |path: &Path| {
        if path == Path::new(GAP_REFRESH) {
            let lines: Vec<String> = (1..=10).map(|line| format!("line {line}\n")).collect();
            let after = lines.concat();
            let before = if flag.load(Ordering::SeqCst) {
                let mut before_lines = lines.clone();
                before_lines.insert(5, "gone\n".to_owned());
                before_lines.concat()
            } else {
                "old\n".to_owned()
            };
            Versions { before: Content::Text(before), after: Content::Text(after) }
        } else {
            versions(path)
        }
    }
}

const EMPTYING: &str = "docs/emptying.txt";

fn emptying_versions_fn(flag: Arc<AtomicBool>) -> impl Fn(&Path) -> Versions + Send + Sync + 'static {
    move |path: &Path| {
        if path == Path::new(EMPTYING) {
            let initial = ("old\n".to_owned(), "one\ntwo\nthree\n".to_owned());
            let emptied = ("old\ntwo\n".to_owned(), String::new());
            let (before, after) = if flag.load(Ordering::SeqCst) { emptied } else { initial };
            Versions { before: Content::Text(before), after: Content::Text(after) }
        } else {
            versions(path)
        }
    }
}

fn starts_in_workspace_with(request: &Request, workspace: &WorkspaceId, prompt: &str) -> bool {
    matches!(request, Request::StartAgentForNotes(new) if new.workspace.as_ref() == Some(workspace) && new.prompt.as_deref() == Some(prompt))
}

const GAP: &str = "docs/gap.md";

fn gap_versions(path: &Path) -> Versions {
    if path == Path::new(GAP) {
        let before: String = (1..=12).map(|line| format!("line {line}\n")).collect();
        let after: String = (1..=10).chain(12..=12).map(|line| format!("line {line}\n")).collect();
        Versions { before: Content::Text(before), after: Content::Text(after) }
    } else {
        versions(path)
    }
}

const REMAP: &str = "docs/remap.txt";

fn remap_versions_fn(shifted: Arc<AtomicBool>) -> impl Fn(&Path) -> Versions + Send + Sync + 'static {
    move |path: &Path| {
        if path == Path::new(REMAP) {
            let before = "old\n".to_owned();
            let after = if shifted.load(Ordering::SeqCst) {
                "new one\nnew two\none\ntwo\nthree\nfour\nfive\n".to_owned()
            } else {
                "one\ntwo\nthree\nfour\nfive\n".to_owned()
            };
            Versions { before: Content::Text(before), after: Content::Text(after) }
        } else {
            versions(path)
        }
    }
}

fn short_versions(path: &Path) -> Versions {
    if path == Path::new("docs/short.md") {
        Versions {
            before: Content::Text("one\ntwo\nthree\n".to_owned()),
            after: Content::Text("one\nthree\n".to_owned()),
        }
    } else {
        versions(path)
    }
}

fn apply_shape(desk: &mut Desk, is_split: bool, wraps: bool) {
    if is_split {
        desk.chooses(|settings| settings.review.is_split = true);
    }
    desk.chooses(|settings| settings.review.wraps = wraps);
}

fn several() -> Vec<ChangedFile> {
    vec![
        file(PATH, Area::Changes, ChangeKind::Modified, 3, 3),
        file("docs/login.md", Area::Changes, ChangeKind::Untracked, 3, 0),
        file("docs/logo.png", Area::Staged, ChangeKind::Added, 0, 0),
    ]
}

fn changed(ui: Ui, files: Vec<ChangedFile>) -> Desk {
    changed_with(ui, files, versions, Arc::new(|_| None))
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

fn shown(desk: &mut Desk) -> Entity<Review> {
    let shell = desk.shell();
    shell.update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap()
}

fn notes(desk: &Desk) -> Vec<Note> {
    desk.store.read_with(&desk.cx, |store, _| store.notes(&WorkspaceId::new("ws_2")).to_vec())
}

fn note(first: u32, last: u32, text: &str) -> Note {
    Note { path: PATH.into(), first, last, text: text.into(), unverified: false }
}

/// Where a line of the new version stands inside its number.
fn place_when_ready(desk: &mut Desk, path: &str, line: u32) -> (f32, f32) {
    let view = shown(desk);
    let mut found = None;
    wait_for(&mut desk.cx, "the line", |cx| {
        found = view.read_with(cx, |review, _| review.line_place(Path::new(path), line));
        found.is_some()
    });
    found.unwrap()
}

/// A click on a line number, optionally with Shift held.
fn click_at(desk: &mut Desk, place: (f32, f32), shift: bool) {
    let window = desk.window.into();
    let modifiers = Modifiers { shift, ..Modifiers::default() };
    let position = point(px(place.0), px(place.1));
    let down = MouseDownEvent { button: MouseButton::Left, position, modifiers, click_count: 1, first_mouse: false };
    let up = MouseUpEvent { button: MouseButton::Left, position, modifiers, click_count: 1 };
    let over = MouseMoveEvent { position, pressed_button: None, modifiers };
    desk.cx
        .update_window(window, |_, window, cx| {
            window.dispatch_event(PlatformInput::MouseMove(over), cx);
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
        })
        .unwrap();
    desk.cx.run_until_parked();
    desk.cx.update_window(window, |_, window, cx| window.dispatch_event(PlatformInput::MouseUp(up), cx)).unwrap();
    desk.cx.run_until_parked();
}

/// Moves with the button down through every place, then lets go at the last one.
fn drag_through(desk: &mut Desk, from: (f32, f32), places: &[(f32, f32)]) {
    let window = desk.window.into();
    let at = |(x, y): (f32, f32)| point(px(x), px(y));
    let modifiers = Modifiers::default();
    let down =
        MouseDownEvent { button: MouseButton::Left, position: at(from), modifiers, click_count: 1, first_mouse: false };
    desk.cx.update_window(window, |_, window, cx| window.dispatch_event(PlatformInput::MouseDown(down), cx)).unwrap();
    desk.cx.run_until_parked();
    let watch = desk.shell();
    wait_for(&mut desk.cx, "the drag", |cx| {
        let review = watch.update(cx, |shell, cx| shell.review_shown(cx)).unwrap();
        review.read_with(cx, |review, _| review.has_drag())
    });
    for &to in places {
        let moved = MouseMoveEvent { position: at(to), pressed_button: Some(MouseButton::Left), modifiers };
        desk.cx
            .update_window(window, |_, window, cx| window.dispatch_event(PlatformInput::MouseMove(moved), cx))
            .unwrap();
        desk.cx.run_until_parked();
    }
    let last = *places.last().unwrap_or(&from);
    let up = MouseUpEvent { button: MouseButton::Left, position: at(last), modifiers, click_count: 1 };
    desk.cx.update_window(window, |_, window, cx| window.dispatch_event(PlatformInput::MouseUp(up), cx)).unwrap();
    desk.cx.run_until_parked();
}

/// Keeps the button down and moves to the last place, without letting go.
fn hold_drag_through(desk: &mut Desk, from: (f32, f32), places: &[(f32, f32)]) {
    let window = desk.window.into();
    let at = |(x, y): (f32, f32)| point(px(x), px(y));
    let modifiers = Modifiers::default();
    let down =
        MouseDownEvent { button: MouseButton::Left, position: at(from), modifiers, click_count: 1, first_mouse: false };
    desk.cx.update_window(window, |_, window, cx| window.dispatch_event(PlatformInput::MouseDown(down), cx)).unwrap();
    desk.cx.run_until_parked();
    for &to in places {
        let moved = MouseMoveEvent { position: at(to), pressed_button: Some(MouseButton::Left), modifiers };
        desk.cx
            .update_window(window, |_, window, cx| window.dispatch_event(PlatformInput::MouseMove(moved), cx))
            .unwrap();
        desk.cx.run_until_parked();
    }
}

fn release(desk: &mut Desk, at: (f32, f32)) {
    let window = desk.window.into();
    let position = point(px(at.0), px(at.1));
    let modifiers = Modifiers::default();
    let up = MouseUpEvent { button: MouseButton::Left, position, modifiers, click_count: 1 };
    desk.cx.update_window(window, |_, window, cx| window.dispatch_event(PlatformInput::MouseUp(up), cx)).unwrap();
    desk.cx.run_until_parked();
}

/// Picks "Collect" in the open card with the keyboard.
fn collect(desk: &mut Desk) {
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("enter", "enter");
}

fn open_note(desk: &mut Desk) {
    desk.press("f7", "f7");
    desk.press("cmd-shift-a", "ctrl-alt-a");
}

fn prompts(desk: &Desk) -> Vec<(String, String)> {
    let requests = desk.daemon.requests.lock().unwrap();
    requests
        .iter()
        .filter_map(|request| match request {
            Request::ReviewAgent { agent, text, unsure, workspace } => {
                assert!(!unsure);
                assert_eq!(workspace.as_ref(), Some(&WorkspaceId::new("ws_2")));
                Some((agent.to_string(), text.clone()))
            }
            _ => None,
        })
        .collect()
}

fn text_of(note: &Note) -> String {
    let lines = if note.first == note.last {
        format!("Line: {}", note.last)
    } else {
        format!("Lines: {}-{}", note.first, note.last)
    };
    let text = note.text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    format!("File: {}\n{}\nUser comment: \"{}\"", note.path.display(), lines, text)
}

#[test]
fn given_two_lines_when_dragging_upwards_then_the_note_is_about_both() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    let from = place_when_ready(&mut desk, PATH, 6);
    let to = place_when_ready(&mut desk, PATH, 5);

    // When
    drag_through(&mut desk, from, &[to]);
    desk.write("Both");
    shot(&mut desk.cx, desk.window.into(), "note-range");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(5, 6, "Both")]);
}

#[test]
fn given_open_field_when_shift_clicking_another_line_then_its_range_extends() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    let (five, four) = (place_when_ready(&mut desk, PATH, 5), place_when_ready(&mut desk, PATH, 4));
    click_at(&mut desk, five, false);

    // When
    click_at(&mut desk, four, true);
    desk.write("Range");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(4, 5, "Range")]);
}

fn long_versions(path: &Path) -> Versions {
    if path.extension().and_then(|end| end.to_str()) == Some("rs") {
        let before: String = (1..=45).map(|line| format!("line {line}\n")).collect();
        let after = before.replace("line 2\n", "changed two\n").replace("line 38\n", "changed thirty-eight\n");
        return Versions { before: Content::Text(before), after: Content::Text(after) };
    }
    versions(path)
}

const LONG: &str = "crates/web/src/long.rs";

fn long_changed() -> Desk {
    changed_with(
        selected("ws_2"),
        vec![file(LONG, Area::Changes, ChangeKind::Modified, 2, 2)],
        long_versions,
        Arc::new(|_| None),
    )
}

#[test]
fn given_folded_lines_when_dragging_across_them_then_the_choice_stops_before_the_fold() {
    // Given
    let mut desk = long_changed();
    review(&mut desk);
    let from = place_when_ready(&mut desk, LONG, 2);
    let to = place_when_ready(&mut desk, LONG, 38);

    // When
    drag_through(&mut desk, from, &[to]);
    desk.write("Up to the fold");
    collect(&mut desk);
    desk.settle();

    // Then
    let saved = notes(&desk);
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].first, saved[0].last, saved[0].text.as_str()), (2, 5, "Up to the fold"));
}

#[test]
fn given_two_files_when_dragging_into_the_other_then_the_note_stays_in_the_first() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    let (six, five, other) = (
        place_when_ready(&mut desk, PATH, 6),
        place_when_ready(&mut desk, PATH, 5),
        place_when_ready(&mut desk, "docs/login.md", 1),
    );

    // When
    hold_drag_through(&mut desk, five, &[six, other]);
    release(&mut desk, other);
    desk.write("Still here");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(5, 6, "Still here")]);
}

const BIG: &str = "crates/web/src/big.rs";

fn big_versions(path: &Path) -> Versions {
    if path.extension().and_then(|end| end.to_str()) == Some("rs") {
        let before = "old\n".to_owned();
        let after: String = (1..=120).map(|line| format!("new {line}\n")).collect();
        return Versions { before: Content::Text(before), after: Content::Text(after) };
    }
    versions(path)
}

fn tick(desk: &mut Desk, frames: u32) {
    for _ in 0..frames {
        desk.cx.advance_clock(Duration::from_millis(16));
        desk.cx.run_until_parked();
    }
}

#[test]
fn given_long_change_when_holding_at_the_bottom_edge_then_the_choice_scrolls_and_grows() {
    // Given
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file(BIG, Area::Changes, ChangeKind::Modified, 120, 1)],
        big_versions,
        Arc::new(|_| None),
    );
    review(&mut desk);
    let from = place_when_ready(&mut desk, BIG, 5);
    let edge = (from.0, 715.0);

    // When
    hold_drag_through(&mut desk, from, &[edge]);
    tick(&mut desk, 60);
    release(&mut desk, edge);
    desk.write("Long range");
    collect(&mut desk);
    desk.settle();

    // Then
    let saved = notes(&desk);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].first, 5);
    assert!(saved[0].last > 25, "the range grew to {}", saved[0].last);
}

#[test]
fn given_drag_when_a_move_arrives_without_a_button_then_the_drag_ends_and_keeps_its_lines() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    let (five, six) = (place_when_ready(&mut desk, PATH, 5), place_when_ready(&mut desk, PATH, 6));
    hold_drag_through(&mut desk, five, &[six]);

    // When
    desk.hovers_at((six.0 + 60.0, six.1));
    desk.write("Lost release");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(5, 6, "Lost release")]);
}

#[test]
fn given_drag_at_the_edge_when_escape_is_pressed_then_it_stops_and_no_note_is_made() {
    // Given
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file(BIG, Area::Changes, ChangeKind::Modified, 120, 1)],
        big_versions,
        Arc::new(|_| None),
    );
    review(&mut desk);
    let from = place_when_ready(&mut desk, BIG, 5);
    hold_drag_through(&mut desk, from, &[(from.0, 715.0)]);
    tick(&mut desk, 4);

    // When
    desk.press("escape", "escape");
    tick(&mut desk, 4);
    release(&mut desk, (from.0, 715.0));

    // Then
    let view = shown(&mut desk);
    assert!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).is_none());
    assert!(notes(&desk).is_empty());
}

#[test]
fn given_existing_note_when_sending_one_new_note_then_only_it_is_sent_and_the_other_stays() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("First");
    collect(&mut desk);
    desk.settle();

    // When
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Second");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(prompts(&desk), [("ag_1".to_owned(), text_of(&note(3, 3, "Second")))]);
    assert_eq!(notes(&desk), [note(3, 3, "First")]);
}

#[rstest]
#[case::refused("the agent is waiting for an answer in its terminal")]
#[case::typed_not_submitted("the text was typed but not submitted: somebody is typing there, too")]
fn given_agent_that_refuses_when_sending_the_field_then_the_note_stays_and_the_reason_is_shown(
    #[case] reason: &'static str,
) {
    // Given
    let reason = reason.to_owned();
    let expected = reason.clone();
    let mut desk = changed_with(
        selected("ws_2"),
        several(),
        versions,
        Arc::new(move |request| sends_note(request).then(|| Err(Failure::new(FailureKind::Conflict, reason.clone())))),
    );
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Keep me");

    // When
    desk.press("enter", "enter");
    desk.settle();
    desk.pass(500);

    // Then
    assert_eq!(notes(&desk), [note(3, 3, "Keep me")]);
    assert_eq!(desk.daemon.count(sends_note), 1);
    let said =
        desk.store.read_with(&desk.cx, |store, _| store.note_error(&WorkspaceId::new("ws_2")).map(str::to_owned));
    assert!(said.as_deref().is_some_and(|said| said.contains(&expected)), "{said:?}");
}

#[test]
fn given_two_identical_notes_when_sending_one_then_only_one_is_gone() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Same");
    collect(&mut desk);
    desk.settle();

    // When
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Same");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(3, 3, "Same")]);
    assert_eq!(prompts(&desk).len(), 1);
}

#[test]
fn given_note_on_its_way_when_another_view_sends_it_then_only_one_prompt_goes_out() {
    // Given
    let (gate, blocked) = std::sync::mpsc::channel();
    let blocked = Mutex::new(blocked);
    let files = several();
    let mut desk =
        changed_with(selected("ws_2"), files, versions, Arc::new(move |request| held_prompt_answer(request, &blocked)));
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Once");
    collect(&mut desk);
    desk.settle();
    let workspace = WorkspaceId::new("ws_2");
    let id = desk.store.read_with(&desk.cx, |store, _| store.note_ids(&workspace)[0]);

    // When
    let first = desk
        .store
        .update(&mut desk.cx, |store, cx| store.send_notes(&workspace, &[id], kw_core::id::AgentId::new("ag_1"), cx));
    let second = desk
        .store
        .update(&mut desk.cx, |store, cx| store.send_notes(&workspace, &[id], kw_core::id::AgentId::new("ag_1"), cx));
    desk.asked("the one prompt", sends_note);
    desk.settle();
    gate.send(()).unwrap();
    wait_for(&mut desk.cx, "the note to go", |cx| {
        desk.store.read_with(cx, |store, _| store.notes(&workspace).is_empty())
    });
    desk.settle();

    // Then
    assert_eq!((first, second), (true, false));
    assert_eq!(prompts(&desk).len(), 1);
}

#[rstest]
#[case::waiting(json!({"needs_you": "permission"}), "hook")]
#[case::unknown(json!("unknown"), "hook")]
fn given_agent_that_cannot_take_text_now_when_enter_is_pressed_then_the_note_is_collected(
    #[case] activity: Value,
    #[case] source: &str,
) {
    // Given
    let mut value = busy();
    value["agents"][0]["status"]["activity"] = activity;
    value["agents"][0]["status"]["source"] = json!(source);
    let mut desk = with_value(value);
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Collected");

    // When
    desk.press("enter", "enter");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "note-unavailable");

    // Then
    assert!(prompts(&desk).is_empty());
    assert_eq!(notes(&desk), [note(3, 3, "Collected")]);
}

#[test]
fn given_no_agent_when_enter_is_pressed_then_the_note_is_collected_and_start_is_offered() {
    // Given
    let mut value = busy();
    value["agents"].as_array_mut().unwrap().retain(|agent| agent["workspace"] != "ws_2");
    let mut desk = with_value(value);
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Keep it");

    // When
    desk.press("enter", "enter");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "note-no-agent");

    // Then
    assert!(prompts(&desk).is_empty());
    assert_eq!(notes(&desk), [note(3, 3, "Keep it")]);
}

#[test]
fn given_two_agents_when_enter_is_pressed_then_it_asks_which_one_and_sends_to_the_chosen() {
    // Given
    let mut value = busy();
    let mut second = value["agents"][0].clone();
    second["id"] = json!("ag_4");
    second["kind"] = json!("codex");
    second["session"] = json!("se_2");
    second["task"] = json!("Second task");
    value["agents"].as_array_mut().unwrap().push(second);
    let mut desk = with_value(value);
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Choose");

    // When
    desk.press("enter", "enter");
    desk.settle();
    let asked = prompts(&desk).is_empty();
    shot(&mut desk.cx, desk.window.into(), "note-choose-agent");
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert!(asked);
    assert_eq!(prompts(&desk).len(), 1);
    assert_eq!(prompts(&desk)[0].0, "ag_4");
    assert_eq!(prompts(&desk)[0].1, text_of(&note(3, 3, "Choose")));
    assert!(notes(&desk).is_empty());
}

#[test]
fn given_composing_korean_letter_when_enter_is_pressed_then_the_note_is_not_sent() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    let view = shown(&mut desk);
    let input = view.read_with(&desk.cx, |review, cx| review.note_input(cx)).unwrap();
    let window = desk.window.into();
    desk.cx
        .update_window(window, |_, window, cx| {
            input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "\u{d55c}", None, window, cx);
            });
        })
        .unwrap();
    desk.cx.run_until_parked();

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert!(prompts(&desk).is_empty());
    assert_eq!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)), Some("\u{d55c}".to_owned()));
}

#[test]
fn given_open_field_when_pressing_shift_enter_then_it_breaks_the_line_and_enter_sends() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("one");

    // When
    desk.press("shift-enter", "shift-enter");
    desk.write("two");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(prompts(&desk), [("ag_1".to_owned(), text_of(&note(3, 3, "one\ntwo")))]);
}

#[test]
fn given_written_text_when_escape_is_pressed_then_it_asks_before_discarding() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Do not lose");
    let view = shown(&mut desk);

    // When
    desk.press("escape", "escape");
    let kept = view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx));
    shot(&mut desk.cx, desk.window.into(), "note-discard");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("enter", "enter");

    // Then
    assert_eq!(kept.as_deref(), Some("Do not lose"));
    assert!(notes(&desk).is_empty());
    assert!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).is_none());
}

#[test]
fn given_empty_field_when_escape_is_pressed_then_it_closes_at_once() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);

    // When
    desk.press("escape", "escape");

    // Then
    let view = shown(&mut desk);
    assert!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).is_none());
    assert!(notes(&desk).is_empty());
}

#[test]
fn given_shortcut_opened_field_when_shift_arrows_extend_and_enter_is_pressed_then_several_lines_are_sent() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);

    // When
    desk.press("shift-down", "shift-down");
    desk.press("shift-down", "shift-down");
    desk.write("Many");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(prompts(&desk), [("ag_1".to_owned(), text_of(&note(3, 5, "Many")))]);
}

#[test]
fn given_text_in_field_when_shift_down_is_pressed_then_it_selects_text_and_not_lines() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Words");

    // When
    desk.press("shift-down", "shift-down");
    desk.press("escape", "escape");
    desk.press("escape", "escape");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(3, 3, "Words")]);
}

#[test]
fn given_collected_note_when_edited_then_enter_saves_it_instead_of_sending() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Fix");
    collect(&mut desk);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "note-saved");

    // When
    let line = place_when_ready(&mut desk, PATH, 3);
    click_at(&mut desk, (line.0 + 475.0, line.1 + 50.0), false);
    desk.write(" it");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert!(prompts(&desk).is_empty());
    assert_eq!(notes(&desk), [note(3, 3, "Fix it")]);
}

#[test]
fn given_saved_note_when_mouse_is_on_it_then_its_lines_stand_out() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Look");
    collect(&mut desk);
    desk.settle();
    let line = place_when_ready(&mut desk, PATH, 3);
    let before = support::shot(&mut desk.cx, desk.window.into(), "note-hover-before");

    // When
    desk.hovers_at((600.0, line.1 + 35.0));
    let after = support::shot(&mut desk.cx, desk.window.into(), "note-hover");
    desk.hovers_at((50.0, 50.0));

    // Then
    let scale = before.width() as f32 / 1180.0;
    let (x, y) = (((line.0 - 5.0) * scale) as u32, (line.1 * scale) as u32);
    assert_ne!(before.get_pixel(x, y), after.get_pixel(x, y));
}

#[test]
fn given_removed_line_when_clicking_its_number_then_no_note_begins() {
    // Given
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file("docs/short.md", Area::Changes, ChangeKind::Modified, 0, 1)],
        short_versions,
        Arc::new(|_| None),
    );
    review(&mut desk);
    let two = place_when_ready(&mut desk, "docs/short.md", 2);
    let removed = (two.0, two.1 - 19.0);

    // When
    click_at(&mut desk, removed, false);

    // Then
    let view = shown(&mut desk);
    assert!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).is_none());
    assert!(notes(&desk).is_empty());
}

#[test]
fn given_older_staged_version_beside_newer_changes_when_clicking_its_line_then_no_note_begins() {
    // Given
    let files = vec![
        file(PATH, Area::Staged, ChangeKind::Modified, 3, 3),
        file(PATH, Area::Changes, ChangeKind::Modified, 3, 3),
    ];
    let (mut desk, _) = (changed(selected("ws_2"), files), ());
    review(&mut desk);
    let view = shown(&mut desk);
    let place =
        view.read_with(&desk.cx, |review, _| review.line_place_in(Path::new(PATH), 5, Some(Area::Staged))).unwrap();

    // When
    click_at(&mut desk, place, false);

    // Then
    assert!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).is_none());
    assert_eq!(notes(&desk), Vec::<Note>::new());
}

#[rstest]
#[case::one_column(false, false, "note-column")]
#[case::side_by_side(true, false, "note-split")]
#[case::wrapped(false, true, "note-wrapped")]
fn given_layout_when_choosing_and_sending_a_note_then_it_works_in_every_shape(
    #[case] is_split: bool,
    #[case] wraps: bool,
    #[case] picture: &str,
) {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    apply_shape(&mut desk, is_split, wraps);
    review(&mut desk);
    let from = place_when_ready(&mut desk, PATH, 5);
    let to = place_when_ready(&mut desk, PATH, 6);

    // When
    drag_through(&mut desk, from, &[to]);
    desk.write("Shape");
    desk.press("enter", "enter");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), picture);

    // Then
    assert_eq!(prompts(&desk), [("ag_1".to_owned(), text_of(&note(5, 6, "Shape")))]);
}

#[test]
fn given_dark_and_light_window_when_choosing_lines_then_the_choice_is_drawn_in_both() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    let from = place_when_ready(&mut desk, PATH, 5);
    let to = place_when_ready(&mut desk, PATH, 6);
    let light = support::shot(&mut desk.cx, desk.window.into(), "note-light");

    // When
    hold_drag_through(&mut desk, from, &[to]);
    let light_dragged = support::shot(&mut desk.cx, desk.window.into(), "note-light-dragged");
    desk.cx
        .update_window(desk.window.into(), |_, window, cx| {
            kw_gui::theme::paint(kw_gui::theme::Palette::dark(), window, cx)
        })
        .unwrap();
    let dark_dragged = support::shot(&mut desk.cx, desk.window.into(), "note-dark-dragged");
    desk.cx
        .update_window(desk.window.into(), |_, window, cx| {
            kw_gui::theme::paint(kw_gui::theme::Palette::light(), window, cx)
        })
        .unwrap();
    release(&mut desk, to);

    // Then
    let scale = light.width() as f32 / 1180.0;
    let (x, y) = (((from.0 + 100.0) * scale) as u32, (from.1 * scale) as u32);
    assert_ne!(light.get_pixel(x, y), light_dragged.get_pixel(x, y));
    assert_ne!(light_dragged.get_pixel(x, y), dark_dragged.get_pixel(x, y));
}

#[test]
fn given_narrow_window_when_writing_a_note_then_the_card_still_sends_with_the_keyboard() {
    // Given
    let mut desk = with_value(busy());
    let window = desk.window.into();
    desk.cx
        .update_window(window, |_, window, _| {
            window.resize(gpui::size(px(700.0), px(700.0)));
        })
        .unwrap();
    desk.cx.run_until_parked();
    review(&mut desk);

    // When
    open_note(&mut desk);
    desk.write("Narrow");
    desk.press("enter", "enter");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "note-narrow");

    // Then
    assert_eq!(prompts(&desk), [("ag_1".to_owned(), text_of(&note(3, 3, "Narrow")))]);
}

#[test]
fn given_mouse_on_line_when_hovering_then_plus_appears_without_moving_code_and_opens_a_note() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    let line = place_when_ready(&mut desk, PATH, 5);
    let before = support::shot(&mut desk.cx, desk.window.into(), "note-hover-line-before");

    // When
    desk.hovers_at((line.0 + 100.0, line.1));
    let after = support::shot(&mut desk.cx, desk.window.into(), "note-hover-line");
    click_at(&mut desk, (line.0 - 4.0, line.1), false);

    // Then
    let scale = before.width() as f32 / 1180.0;
    let at = |x: f32, y: f32| (((x * scale) as u32), ((y * scale) as u32));
    let (plus_x, plus_y) = at(line.0 - 4.0, line.1);
    assert_ne!(before.get_pixel(plus_x, plus_y), after.get_pixel(plus_x, plus_y), "line {line:?}");
    let (code_x, code_y) = at(line.0 + 100.0, line.1);
    assert_eq!(before.get_pixel(code_x, code_y), after.get_pixel(code_x, code_y));
    let view = shown(&mut desk);
    assert_eq!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).as_deref(), Some(""));
}

#[test]
fn given_saved_note_when_clicking_remove_then_it_is_gone() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Remove me");
    collect(&mut desk);
    desk.settle();
    let line = place_when_ready(&mut desk, PATH, 3);

    // When
    click_at(&mut desk, (line.0 + 525.0, line.1 + 50.0), false);

    // Then
    assert!(notes(&desk).is_empty());
}

#[test]
fn given_drag_at_the_edge_when_the_view_hides_then_it_stops() {
    // Given
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file(BIG, Area::Changes, ChangeKind::Modified, 120, 1)],
        big_versions,
        Arc::new(|_| None),
    );
    review(&mut desk);
    let from = place_when_ready(&mut desk, BIG, 5);
    hold_drag_through(&mut desk, from, &[(from.0, 715.0)]);
    tick(&mut desk, 4);
    let view = shown(&mut desk);

    // When
    view.update(&mut desk.cx, |review, cx| review.set_in_view(false, cx));
    tick(&mut desk, 4);
    release(&mut desk, (from.0, 715.0));

    // Then
    assert!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).is_none());
    assert!(notes(&desk).is_empty());
    assert!(!view.read_with(&desk.cx, |review, _| review.has_drag()));
}

#[test]
fn given_two_agents_when_choosing_one_then_the_next_note_asks_again() {
    // Given
    let mut value = busy();
    let mut second = value["agents"][0].clone();
    second["id"] = json!("ag_4");
    second["kind"] = json!("codex");
    second["session"] = json!("se_2");
    second["task"] = json!("Second task");
    value["agents"].as_array_mut().unwrap().push(second);
    let mut desk = with_value(value);
    review(&mut desk);
    open_note(&mut desk);
    desk.write("First");
    desk.press("enter", "enter");
    desk.press("enter", "enter");
    desk.settle();

    // When
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Second");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(prompts(&desk).len(), 1);
    let view = shown(&mut desk);
    assert_eq!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).as_deref(), Some("Second"));
}

#[test]
fn given_note_on_its_way_when_edited_then_the_edit_stays_after_the_send_succeeds() {
    // Given
    let (gate, blocked) = std::sync::mpsc::channel();
    let blocked = Mutex::new(blocked);
    let mut desk = changed_with(
        selected("ws_2"),
        several(),
        versions,
        Arc::new(move |request| held_prompt_answer(request, &blocked)),
    );
    review(&mut desk);
    open_note(&mut desk);
    desk.write("First");
    collect(&mut desk);
    desk.settle();
    let line = place_when_ready(&mut desk, PATH, 3);
    click_at(&mut desk, (line.0 + 475.0, line.1 + 50.0), false);
    desk.write(" edited");
    let workspace = WorkspaceId::new("ws_2");
    let id = desk.store.read_with(&desk.cx, |store, _| store.note_ids(&workspace)[0]);

    // When
    let sent =
        desk.store.update(&mut desk.cx, |store, cx| store.send_notes(&workspace, &[id], AgentId::new("ag_1"), cx));
    desk.asked("the original prompt", sends_note);
    desk.press("enter", "enter");
    desk.cx.run_until_parked();
    let edited = notes(&desk);
    gate.send(()).unwrap();
    wait_for(&mut desk.cx, "the send to finish", |cx| {
        desk.store.read_with(cx, |store, _| !store.any_note_sending(&workspace))
    });

    // Then
    assert!(sent);
    assert_eq!(edited, [note(3, 3, "First edited")]);
    assert_eq!(notes(&desk), [note(3, 3, "First edited")]);
    assert_eq!(prompts(&desk), [("ag_1".to_owned(), text_of(&note(3, 3, "First")))]);
}

#[test]
fn given_note_when_starting_a_new_agent_then_the_note_is_held_by_its_identity() {
    // Given
    let (gate, blocked) = std::sync::mpsc::channel();
    let blocked = Mutex::new(blocked);
    let new: Session = serde_json::from_value(session("se_9", "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    let mut desk = changed_with(
        selected("ws_2"),
        several(),
        versions,
        Arc::new(move |request| agent_start_answers(request, &blocked, &new)),
    );
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Once");
    collect(&mut desk);
    desk.settle();

    // When
    desk.does(StartWithNotes(WorkspaceId::new("ws_2")));
    desk.asked("the installed agents", |request| matches!(request, Request::InstalledAgents));
    desk.settle();
    desk.press("enter", "enter");
    desk.asked("the launch", starts_agent);
    let workspace = WorkspaceId::new("ws_2");
    let id = desk.store.read_with(&desk.cx, |store, _| store.note_ids(&workspace)[0]);
    let again =
        desk.store.update(&mut desk.cx, |store, cx| store.send_notes(&workspace, &[id], AgentId::new("ag_1"), cx));
    let three = place_when_ready(&mut desk, PATH, 3);
    click_at(&mut desk, three, false);
    desk.write("Once");
    collect(&mut desk);
    desk.cx.run_until_parked();
    let while_held = notes(&desk);
    gate.send(()).unwrap();
    wait_for(&mut desk.cx, "the launch to finish", |cx| {
        desk.store.read_with(cx, |store, _| !store.any_note_sending(&workspace))
    });

    // Then
    assert!(!again);
    assert_eq!(while_held, [note(3, 3, "Once"), note(3, 3, "Once")]);
    assert_eq!(notes(&desk), [note(3, 3, "Once")]);
    assert!(prompts(&desk).is_empty());
    let requests = desk.daemon.requests.lock().unwrap();
    let launched = requests.iter().any(|request| launches_note(request, &text_of(&note(3, 3, "Once"))));
    assert!(launched);
}

fn start_folder_answers(request: &Request, asked: &WorkspaceId, new: &Session) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgentsIn { workspace } if *workspace == *asked => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude])))
        }
        Request::InstalledAgents => Some(Ok(Reply::Installed(Vec::new()))),
        Request::StartAgentForNotes(_) => Some(Ok(Reply::Session(new.clone()))),
        Request::DeliverStartNotes { .. } => Some(Ok(Reply::Done)),
        _ => None,
    }
}

fn failed_after_start_answers(request: &Request, new: &Session) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgents | Request::InstalledAgentsIn { .. } => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude])))
        }
        Request::StartAgentForNotes(_) => Some(Ok(Reply::Session(new.clone()))),
        Request::DeliverStartNotes { .. } => Some(Err(Failure {
            session: Some(Box::new(new.clone())),
            ..Failure::new(FailureKind::Conflict, "the notes were kept")
        })),
        _ => None,
    }
}

fn failed_start_desk() -> Desk {
    let new: Session = serde_json::from_value(session("se_9", "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    let mut desk = changed_with(
        selected("ws_2"),
        several(),
        versions,
        Arc::new(move |request| failed_after_start_answers(request, &new)),
    );
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Once");
    collect(&mut desk);
    desk.settle();
    desk.does(StartWithNotes(WorkspaceId::new("ws_2")));
    desk.asked("the installed agents", |request| {
        matches!(request, Request::InstalledAgents | Request::InstalledAgentsIn { .. })
    });
    desk.settle();
    desk.write("Do it");
    desk.press("enter", "enter");
    desk.asked("the launch", starts_agent);
    desk.settle();
    desk
}

fn start_notes_prompts(desk: &Desk) -> Vec<String> {
    let requests = desk.daemon.requests.lock().unwrap();
    requests
        .iter()
        .filter_map(|request| match request {
            Request::StartAgentForNotes(new) => new.prompt.clone(),
            _ => None,
        })
        .collect()
}

#[test]
fn given_notes_started_but_not_delivered_when_the_agent_is_running_then_its_terminal_is_shown_and_notes_stay() {
    // Given
    let desk = failed_start_desk();

    // When
    let tabs: Vec<String> = desk.parts().into_iter().flatten().collect();
    let asking = desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking());
    let launches = desk.daemon.count(starts_agent);

    // Then
    assert!(tabs.iter().any(|tab| tab == "se_9"), "{tabs:?}");
    assert_eq!(notes(&desk), [note(3, 3, "Once")]);
    assert!(!asking);
    assert_eq!(launches, 1);
}

#[test]
fn given_start_notes_failure_when_starting_again_then_the_typed_task_is_still_there() {
    // Given
    let mut desk = failed_start_desk();

    // When
    desk.does(StartWithNotes(WorkspaceId::new("ws_2")));
    desk.settle();
    desk.press("enter", "enter");
    desk.settle();
    let prompts = start_notes_prompts(&desk);

    // Then
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(prompts.iter().all(|prompt| prompt.contains("Do it")), "{prompts:?}");
}

fn held_delivery_answers(
    request: &Request,
    gate: &Mutex<std::sync::mpsc::Receiver<()>>,
    new: &Session,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgents | Request::InstalledAgentsIn { .. } => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude])))
        }
        Request::StartAgentForNotes(_) => Some(Ok(Reply::Session(new.clone()))),
        Request::DeliverStartNotes { .. } => {
            gate.lock().unwrap().recv().unwrap();
            Some(Ok(Reply::Done))
        }
        _ => None,
    }
}

#[test]
fn given_started_agent_when_notes_are_not_delivered_yet_then_its_terminal_is_already_shown() {
    // Given
    let (gate, blocked) = std::sync::mpsc::channel();
    let blocked = Mutex::new(blocked);
    let new: Session = serde_json::from_value(session("se_9", "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    let mut desk = changed_with(
        selected("ws_2"),
        several(),
        versions,
        Arc::new(move |request| held_delivery_answers(request, &blocked, &new)),
    );
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Once");
    collect(&mut desk);
    desk.settle();
    desk.does(StartWithNotes(WorkspaceId::new("ws_2")));
    desk.asked("the installed agents", |request| {
        matches!(request, Request::InstalledAgents | Request::InstalledAgentsIn { .. })
    });
    desk.settle();

    // When
    desk.press("enter", "enter");
    desk.asked("the launch", |request| matches!(request, Request::StartAgentForNotes(_)));
    desk.asked("the delivery", |request| matches!(request, Request::DeliverStartNotes { .. }));
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the new terminal tab", |cx| {
        store.read_with(cx, |store, _| {
            store.layout().is_some_and(|layout| {
                layout
                    .tabs()
                    .any(|tab| tab.content == kw_core::layout::Content::Terminal(kw_core::id::SessionId::new("se_9")))
            })
        })
    });
    let still_running = desk.daemon.open_requests.load(Ordering::SeqCst) > 0;
    gate.send(()).unwrap();
    desk.settle();

    // Then
    assert!(still_running);
    assert!(notes(&desk).is_empty());
}

/// The first new agent gets the terminal `se_8`, and the second one `se_9`.
fn two_starts_answers(
    request: &Request,
    gate: &Mutex<std::sync::mpsc::Receiver<()>>,
    starts: &AtomicUsize,
) -> Option<Result<Reply, Failure>> {
    let id = if matches!(request, Request::StartAgentForNotes(_)) && starts.fetch_add(1, Ordering::SeqCst) == 0 {
        "se_8"
    } else {
        "se_9"
    };
    let new = serde_json::from_value(session(id, "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    held_delivery_answers(request, gate, &new)
}

fn is_for(request: &Request, id: &str) -> bool {
    matches!(request, Request::DeliverStartNotes { session, .. } if session.as_str() == id)
}

fn takes_back(request: &Request, id: &str) -> bool {
    matches!(request, Request::CancelStartNotes { session } if session.as_str() == id)
}

#[test]
fn given_two_new_agents_that_wait_when_taking_back_the_notes_of_the_first_then_the_second_still_gets_its_own() {
    // Given
    let (gate, blocked) = std::sync::mpsc::channel();
    let (blocked, starts) = (Mutex::new(blocked), AtomicUsize::new(0));
    let answers = Arc::new(move |request: &Request| two_starts_answers(request, &blocked, &starts));
    let mut desk = changed_with(selected("ws_2"), several(), versions, answers);
    let workspace = WorkspaceId::new("ws_2");
    let starts_with = |desk: &mut Desk, line: u32, text: &str| {
        let id = desk.store.update(&mut desk.cx, |store, cx| store.add_note(&workspace, note(line, line, text), cx));
        desk.does(StartWithNotes(workspace.clone()));
        desk.settle();
        desk.press("enter", "enter");
        id
    };
    let first = starts_with(&mut desk, 1, "One");
    desk.asked("the first delivery", |request| is_for(request, "se_8"));
    let second = starts_with(&mut desk, 2, "Two");
    desk.asked("the second delivery", |request| is_for(request, "se_9"));
    desk.cx.run_until_parked();

    // When
    let terminal = |desk: &Desk, id| {
        desk.store.read_with(&desk.cx, |store, _| store.start_delivery_of(&WorkspaceId::new("ws_2"), id).cloned())
    };
    let terminals = [terminal(&desk, first), terminal(&desk, second)].map(Option::unwrap);
    desk.store.read_with(&desk.cx, |store, _| store.cancel_start_delivery(terminals[0].clone()));

    // Then
    assert_eq!(terminals.each_ref().map(SessionId::as_str), ["se_8", "se_9"]);
    desk.asked("the notes of the first back", |request| takes_back(request, "se_8"));
    assert_eq!(desk.daemon.count(|request| matches!(request, Request::CancelStartNotes { .. })), 1);
    gate.send(()).unwrap();
    gate.send(()).unwrap();
}

fn late_start_answers(
    request: &Request,
    gate: &Mutex<std::sync::mpsc::Receiver<()>>,
    new: &Session,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgents | Request::InstalledAgentsIn { .. } => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude])))
        }
        Request::StartAgentForNotes(_) => {
            gate.lock().unwrap().recv().unwrap();
            Some(Ok(Reply::Session(new.clone())))
        }
        Request::DeliverStartNotes { .. } => Some(Ok(Reply::Done)),
        _ => None,
    }
}

#[test]
fn given_agent_being_started_for_notes_when_the_window_closes_then_they_are_kept_and_not_delivered() {
    // Given
    let (gate, blocked) = std::sync::mpsc::channel();
    let blocked = Mutex::new(blocked);
    let new: Session = serde_json::from_value(session("se_9", "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    let answers = Arc::new(move |request: &Request| late_start_answers(request, &blocked, &new));
    let mut desk = changed_with(selected("ws_2"), several(), versions, answers);
    let workspace = WorkspaceId::new("ws_2");
    let id = desk.store.update(&mut desk.cx, |store, cx| store.add_note(&workspace, note(1, 1, "One"), cx));
    desk.does(StartWithNotes(workspace.clone()));
    desk.settle();
    desk.press("enter", "enter");
    desk.asked("the launch", |request| matches!(request, Request::StartAgentForNotes(_)));

    // When
    let window = desk.window;
    desk.cx.update_window(window.into(), |_, window, _| window.remove_window()).unwrap();
    desk.cx.run_until_parked();
    gate.send(()).unwrap();
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the note to be free again", |cx| {
        store.read_with(cx, |store, _| !store.is_note_sending(&WorkspaceId::new("ws_2"), id))
    });
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(1, 1, "One")]);
    assert_eq!(desk.daemon.count(|request| matches!(request, Request::DeliverStartNotes { .. })), 0);
}

fn cut_off_after_start_answers(request: &Request, new: &Session) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgents | Request::InstalledAgentsIn { .. } => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude])))
        }
        Request::StartAgentForNotes(_) => Some(Ok(Reply::Session(new.clone()))),
        Request::DeliverStartNotes { .. } => {
            Some(Err(Failure::new(FailureKind::Unavailable, "the request was cut off")))
        }
        _ => None,
    }
}

fn cancelled_after_start_answers(request: &Request, new: &Session) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgents | Request::InstalledAgentsIn { .. } => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude])))
        }
        Request::StartAgentForNotes(_) => Some(Ok(Reply::Session(new.clone()))),
        Request::DeliverStartNotes { .. } => {
            Some(Err(Failure { cancelled: true, ..Failure::new(FailureKind::Conflict, "the notes were taken back") }))
        }
        _ => None,
    }
}

fn after_start_desk(
    answers: impl Fn(&Request, &Session) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
) -> Desk {
    let new: Session = serde_json::from_value(session("se_9", "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    let mut desk = changed_with(selected("ws_2"), several(), versions, Arc::new(move |request| answers(request, &new)));
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Once");
    collect(&mut desk);
    desk.settle();
    desk.does(StartWithNotes(WorkspaceId::new("ws_2")));
    desk.asked("the installed agents", |request| {
        matches!(request, Request::InstalledAgents | Request::InstalledAgentsIn { .. })
    });
    desk.settle();
    desk.press("enter", "enter");
    desk.asked("the launch", starts_agent);
    desk.settle();
    desk
}

#[test]
fn given_notes_delivery_cut_off_without_terminal_ending_when_it_fails_then_the_terminal_tab_stays_and_notes_stay() {
    // Given
    let desk = after_start_desk(cut_off_after_start_answers);

    // When
    let tabs: Vec<String> = desk.parts().into_iter().flatten().collect();
    let asking = desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking());
    let launches = desk.daemon.count(starts_agent);

    // Then
    assert!(tabs.iter().any(|tab| tab == "se_9"), "{tabs:?}");
    assert_eq!(notes(&desk), [note(3, 3, "Once")]);
    assert!(!asking);
    assert_eq!(launches, 1);
}

#[test]
fn given_notes_taken_back_when_delivery_answers_then_the_tab_stays_and_notes_are_unsent() {
    // Given
    let desk = after_start_desk(cancelled_after_start_answers);

    // When
    let tabs: Vec<String> = desk.parts().into_iter().flatten().collect();
    let workspace = WorkspaceId::new("ws_2");
    let sending = desk.store.read_with(&desk.cx, |store, _| store.any_note_sending(&workspace));

    // Then
    assert!(tabs.iter().any(|tab| tab == "se_9"), "{tabs:?}");
    assert_eq!(notes(&desk), [note(3, 3, "Once")]);
    assert!(!sending);
}

#[test]
fn given_agent_found_only_in_the_worktrees_start_folder_when_starting_from_a_note_then_it_is_offered() {
    // Given
    let workspace = WorkspaceId::new("ws_2");
    let asked_workspace = workspace.clone();
    let new: Session = serde_json::from_value(session("se_9", "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    let mut desk = changed_with(
        selected("ws_2"),
        several(),
        versions,
        Arc::new(move |request| start_folder_answers(request, &asked_workspace, &new)),
    );
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Once");
    collect(&mut desk);
    desk.settle();

    // When
    desk.does(StartWithNotes(workspace));
    desk.asked("the worktree's installed agents", asks_installed_in);
    desk.settle();
    desk.press("enter", "enter");

    // Then
    desk.asked("the launch", starts_agent);
    let requests = desk.daemon.requests.lock().unwrap();
    assert!(!requests.iter().any(|request| matches!(request, Request::InstalledAgents)), "{requests:?}");
}

#[test]
fn given_note_on_its_way_when_starting_another_agent_then_the_note_is_not_told_twice() {
    // Given
    let (gate, blocked) = std::sync::mpsc::channel();
    let blocked = Mutex::new(blocked);
    let new: Session = serde_json::from_value(session("se_9", "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    let mut desk = changed_with(
        selected("ws_2"),
        several(),
        versions,
        Arc::new(move |request| sending_and_starting_answers(request, &blocked, &new)),
    );
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Once");
    collect(&mut desk);
    desk.settle();
    let workspace = WorkspaceId::new("ws_2");
    let id = desk.store.read_with(&desk.cx, |store, _| store.note_ids(&workspace)[0]);

    // When
    let sent =
        desk.store.update(&mut desk.cx, |store, cx| store.send_notes(&workspace, &[id], AgentId::new("ag_1"), cx));
    desk.asked("the first prompt", sends_note);
    desk.does(StartWithNotes(WorkspaceId::new("ws_2")));
    desk.asked("the installed agents", |request| matches!(request, Request::InstalledAgents));
    desk.settle();
    desk.press("enter", "enter");
    desk.asked("the launch", starts_agent_without_notes);
    let launched = {
        let requests = desk.daemon.requests.lock().unwrap();
        first_launch_prompt(&requests)
    };
    gate.send(()).unwrap();
    wait_for(&mut desk.cx, "the send to finish", |cx| {
        desk.store.read_with(cx, |store, _| store.notes(&workspace).is_empty())
    });

    // Then
    assert!(sent);
    assert!(launched.as_ref().is_none_or(|prompt| !prompt.contains("Once")), "{launched:?}");
    assert_eq!(prompts(&desk).len(), 1);
    assert!(notes(&desk).is_empty());
}

#[test]
fn given_new_note_when_enter_is_pressed_then_it_is_saved_before_the_agent_is_asked() {
    // Given
    let (gate, blocked) = std::sync::mpsc::channel();
    let blocked = Mutex::new(Some(blocked));
    let mut desk = changed_with(
        selected("ws_2"),
        several(),
        versions,
        Arc::new(move |request| holds_saving_note(request, "Saved first", &blocked)),
    );
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Saved first");

    // When
    desk.press("enter", "enter");
    desk.asked("the saved note", |request| saves_note(request, "Saved first"));
    let asked_early = !prompts(&desk).is_empty();
    gate.send(()).unwrap();
    desk.asked("the prompt", sends_note);

    // Then
    assert!(!asked_early);
    assert_eq!(prompts(&desk), [("ag_1".to_owned(), text_of(&note(3, 3, "Saved first")))]);
}

#[test]
fn given_new_note_when_it_cannot_be_saved_then_the_agent_is_not_asked_and_the_note_stays() {
    // Given
    let mut desk = changed_with(
        selected("ws_2"),
        several(),
        versions,
        Arc::new(|request| refuses_saving_note(request, "Must stay")),
    );
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Must stay");

    // When
    desk.press("enter", "enter");
    let workspace = WorkspaceId::new("ws_2");
    wait_for(&mut desk.cx, "the save failure", |cx| {
        desk.store.read_with(cx, |store, _| store.note_error(&workspace).is_some())
    });
    let said = desk.store.read_with(&desk.cx, |store, _| store.note_error(&workspace).map(str::to_owned));

    // Then
    assert!(prompts(&desk).is_empty());
    assert_eq!(notes(&desk), [note(3, 3, "Must stay")]);
    assert!(!desk.store.read_with(&desk.cx, |store, _| store.any_note_sending(&workspace)));
    assert_eq!(said.as_deref(), Some("the note was not stored"));
}

#[test]
fn given_button_down_on_a_line_when_released_on_another_without_a_move_then_both_are_chosen() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    let (five, six) = (place_when_ready(&mut desk, PATH, 5), place_when_ready(&mut desk, PATH, 6));

    // When
    hold_drag_through(&mut desk, five, &[]);
    release(&mut desk, six);
    desk.write("Released there");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(5, 6, "Released there")]);
}

#[test]
fn given_agent_that_cannot_take_text_now_when_tabbing_then_start_is_offered() {
    // Given
    let mut value = busy();
    value["agents"][0]["status"]["activity"] = json!({"needs_you": "permission"});
    value["agents"][0]["status"]["source"] = json!("hook");
    let new: Session = serde_json::from_value(session("se_9", "ws_2", "/code/shop-fix-login", "claude")).unwrap();
    let answers = move |request: &Request| starting_answers(request, &new);
    let mut desk = desk_with(Ui { side: Some(Side::Changes), ..selected("ws_2") }, value, answers);
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    desk.settle();
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Collected");

    // When
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.asked("the installed agents", |request| matches!(request, Request::InstalledAgents));
    desk.settle();
    desk.press("enter", "enter");
    desk.asked("the agent start", starts_agent);

    // Then
    let requests = desk.daemon.requests.lock().unwrap();
    let started = requests.iter().any(|request| launches_note(request, &text_of(&note(3, 3, "Collected"))));
    assert!(started);
}

#[test]
fn given_open_field_with_a_target_when_empty_then_send_is_not_offered() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);

    // When: Collect is off while empty and Send too, so the third Tab is back on Cancel.
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("enter", "enter");

    // Then
    let view = shown(&mut desk);
    assert_eq!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)), None);
    assert!(notes(&desk).is_empty());
    assert!(prompts(&desk).is_empty());
}

#[test]
fn given_another_worktree_selected_when_starting_an_agent_from_a_workspace_notes_then_it_starts_there() {
    // Given
    let workspace = WorkspaceId::new("ws_3");
    let mut value = busy();
    let mut second = value["agents"][0].clone();
    second["id"] = json!("ag_4");
    second["kind"] = json!("codex");
    second["session"] = json!("se_2");
    second["task"] = json!("Second task");
    value["agents"].as_array_mut().unwrap().push(second);
    let new: Session = serde_json::from_value(session("se_9", "ws_3", "/code/shop-fix-login", "claude")).unwrap();
    let mut desk = desk_with(Ui { side: Some(Side::Changes), ..selected("ws_2") }, value, move |request| {
        starting_answers(request, &new)
    });
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    desk.settle();
    let other = note(3, 3, "For the selected one");
    let wanted = Note { path: "docs/login.md".into(), first: 1, last: 1, text: "For three".into(), unverified: false };
    let selected_ws = WorkspaceId::new("ws_2");
    desk.store.update(&mut desk.cx, |store, cx| {
        store.add_note(&selected_ws, other, cx);
        store.add_note(&workspace, wanted.clone(), cx);
    });

    // When
    desk.does(StartWithNotes(workspace.clone()));
    desk.asked("the installed agents", |request| matches!(request, Request::InstalledAgents));
    desk.settle();
    desk.press("enter", "enter");
    desk.asked("the agent start", starts_agent);

    // Then
    let requests = desk.daemon.requests.lock().unwrap();
    let prompt = text_of(&wanted);
    assert!(requests.iter().any(|request| starts_in_workspace_with(request, &workspace, &prompt)));
    assert_eq!(notes(&desk), [note(3, 3, "For the selected one")]);
}

#[test]
fn given_note_opened_for_editing_when_another_view_saves_then_closing_unchanged_keeps_the_saved_edit() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Old");
    collect(&mut desk);
    desk.settle();
    let line = place_when_ready(&mut desk, PATH, 3);
    click_at(&mut desk, (line.0 + 475.0, line.1 + 50.0), false);
    let workspace = WorkspaceId::new("ws_2");
    let id = desk.store.read_with(&desk.cx, |store, _| store.note_ids(&workspace)[0]);
    let revision = desk.store.read_with(&desk.cx, |store, _| store.note_revision(&workspace, id).unwrap());
    let replaced = desk
        .store
        .update(&mut desk.cx, |store, cx| store.replace_note(&workspace, id, revision, note(3, 3, "Other"), cx));

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    desk.settle();

    // Then
    assert!(replaced);
    assert_eq!(notes(&desk), [note(3, 3, "Other")]);
    assert!(prompts(&desk).is_empty());
}

#[test]
fn given_note_changed_for_editing_when_another_view_saved_meanwhile_then_both_edits_stay() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Old");
    collect(&mut desk);
    desk.settle();
    let line = place_when_ready(&mut desk, PATH, 3);
    click_at(&mut desk, (line.0 + 475.0, line.1 + 50.0), false);
    desk.write(" edited");
    let workspace = WorkspaceId::new("ws_2");
    let id = desk.store.read_with(&desk.cx, |store, _| store.note_ids(&workspace)[0]);
    let revision = desk.store.read_with(&desk.cx, |store, _| store.note_revision(&workspace, id).unwrap());
    let replaced = desk
        .store
        .update(&mut desk.cx, |store, cx| store.replace_note(&workspace, id, revision, note(3, 3, "Other"), cx));

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert!(replaced);
    assert_eq!(notes(&desk), [note(3, 3, "Other"), note(3, 3, "Old edited")]);
}

#[test]
fn given_note_not_saved_when_connection_is_lost_then_it_is_not_sent_and_stays() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Keep");
    collect(&mut desk);
    let workspace = WorkspaceId::new("ws_2");
    let id = desk.store.read_with(&desk.cx, |store, _| store.note_ids(&workspace)[0]);
    desk.store.update(&mut desk.cx, |store, _| store.connection = Connection::Lost("it is gone".into()));

    // When
    let sent =
        desk.store.update(&mut desk.cx, |store, cx| store.send_notes(&workspace, &[id], AgentId::new("ag_1"), cx));
    wait_for(&mut desk.cx, "the unsent note", |cx| {
        desk.store
            .read_with(cx, |store, _| !store.any_note_sending(&workspace) && store.note_error(&workspace).is_some())
    });
    let said = desk.store.read_with(&desk.cx, |store, _| store.note_error(&workspace).map(str::to_owned));

    // Then
    assert!(sent);
    assert!(prompts(&desk).is_empty());
    assert_eq!(notes(&desk), [note(3, 3, "Keep")]);
    assert_eq!(said.as_deref(), Some("the request was cut off"));
}

#[test]
fn given_removed_row_between_new_lines_when_dragging_across_it_then_the_choice_stops_before_it() {
    // Given
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file(GAP, Area::Changes, ChangeKind::Modified, 0, 1)],
        gap_versions,
        Arc::new(|_| None),
    );
    review(&mut desk);
    let (ten, eleven) = (place_when_ready(&mut desk, GAP, 10), place_when_ready(&mut desk, GAP, 11));

    // When
    drag_through(&mut desk, ten, &[eleven]);
    desk.write("Stops");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [Note { path: GAP.into(), first: 10, last: 10, text: "Stops".into(), unverified: false }]);
}

#[test]
fn given_open_note_when_the_file_gets_lines_above_then_the_note_follows_its_line() {
    // Given
    let moved = Arc::new(AtomicBool::new(false));
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file(REMAP, Area::Changes, ChangeKind::Modified, 5, 1)],
        remap_versions_fn(moved.clone()),
        Arc::new(|_| None),
    );
    review(&mut desk);
    let five = place_when_ready(&mut desk, REMAP, 5);
    click_at(&mut desk, five, false);
    desk.write("Moved");
    let view = shown(&mut desk);
    let before = desk.daemon.count(|request| asked_versions_of(request, REMAP));
    let moved_for_load = moved.clone();
    moved_for_load.store(true, Ordering::SeqCst);

    // When
    view.update(&mut desk.cx, |review, cx| {
        review.style(|style| style.shows_whitespace = !style.shows_whitespace, cx);
    });
    shot(&mut desk.cx, desk.window.into(), "note-remap");
    let daemon = desk.daemon.clone();
    let checking = view.clone();
    wait_for(&mut desk.cx, "the moved file", |cx| {
        let loads = daemon.count(|request| asked_versions_of(request, REMAP));
        loads > before && !checking.read_with(cx, |review, _| review.is_loading())
    });
    desk.settle();
    collect(&mut desk);
    desk.settle();

    // Then
    let wanted = Note { path: REMAP.into(), first: 7, last: 7, text: "Moved".into(), unverified: false };
    assert_eq!(notes(&desk), [wanted]);
}

#[test]
fn given_changed_lines_when_extending_with_shift_down_then_the_end_and_card_stay_visible() {
    // Given
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file(BIG, Area::Changes, ChangeKind::Modified, 120, 1)],
        big_versions,
        Arc::new(|_| None),
    );
    review(&mut desk);
    let five = place_when_ready(&mut desk, BIG, 5);
    click_at(&mut desk, five, false);

    // When
    extend_down(&mut desk, 30);
    shot(&mut desk.cx, desk.window.into(), "note-extended");
    let view = shown(&mut desk);

    // Then
    assert!(view.read_with(&desk.cx, |review, cx| review.note_end_visible(cx)));
}

#[test]
fn given_agent_chooser_open_when_the_chosen_agent_leaves_then_enter_sends_to_the_remaining_one() {
    // Given
    let mut value = busy();
    let mut second = value["agents"][0].clone();
    second["id"] = json!("ag_4");
    second["kind"] = json!("codex");
    second["session"] = json!("se_2");
    second["task"] = json!("Second task");
    value["agents"].as_array_mut().unwrap().push(second);
    let mut desk = with_value(value);
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Choose");
    desk.press("enter", "enter");

    // When
    let mut left = busy();
    let mut second = left["agents"][0].clone();
    second["id"] = json!("ag_4");
    second["kind"] = json!("codex");
    second["session"] = json!("se_2");
    second["task"] = json!("Second task");
    left["agents"] = json!([second]);
    desk.learns(left);
    desk.press("enter", "enter");
    desk.asked("the prompt", sends_note);

    // Then
    assert_eq!(prompts(&desk), [("ag_4".to_owned(), text_of(&note(3, 3, "Choose")))]);
}

#[test]
fn given_open_note_when_refresh_adds_a_deleted_row_before_the_next_line_then_keyboard_extension_stops() {
    // Given
    let flag = Arc::new(AtomicBool::new(false));
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file(GAP_REFRESH, Area::Changes, ChangeKind::Modified, 10, 1)],
        gap_refresh_versions_fn(flag.clone()),
        Arc::new(|_| None),
    );
    review(&mut desk);
    let five = place_when_ready(&mut desk, GAP_REFRESH, 5);
    click_at(&mut desk, five, false);
    let view = shown(&mut desk);
    let before = desk.daemon.count(|request| asked_versions_of(request, GAP_REFRESH));
    flag.store(true, Ordering::SeqCst);

    // When
    view.update(&mut desk.cx, |review, cx| {
        review.style(|style| style.shows_whitespace = !style.shows_whitespace, cx);
    });
    shot(&mut desk.cx, desk.window.into(), "note-gap-refresh");
    wait_for_versions(&mut desk, view, GAP_REFRESH, before);
    desk.cx.run_until_parked();
    desk.write("Stays");
    extend_down(&mut desk, 1);
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(
        notes(&desk),
        [Note { path: GAP_REFRESH.into(), first: 5, last: 5, text: "Stays".into(), unverified: false }]
    );
}

#[test]
fn given_open_note_on_untracked_file_when_the_file_leaves_the_list_then_the_text_is_kept_as_a_note() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    let line = place_when_ready(&mut desk, "docs/login.md", 1);
    click_at(&mut desk, line, false);
    desk.write("Gone file");
    let view = shown(&mut desk);
    let next = Arc::new(tree(vec![
        file(PATH, Area::Changes, ChangeKind::Modified, 3, 3),
        file("docs/logo.png", Area::Staged, ChangeKind::Added, 0, 0),
    ]));

    // When
    view.update(&mut desk.cx, |review, cx| review.follow(&next, cx));
    desk.cx.run_until_parked();

    // Then
    assert!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).is_none());
    assert_eq!(
        notes(&desk),
        [Note { path: "docs/login.md".into(), first: 1, last: 1, text: "Gone file".into(), unverified: false }]
    );
}

#[test]
fn given_open_note_when_refresh_empties_the_file_then_it_is_kept_as_a_note() {
    // Given
    let flag = Arc::new(AtomicBool::new(false));
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file(EMPTYING, Area::Changes, ChangeKind::Modified, 0, 2)],
        emptying_versions_fn(flag.clone()),
        Arc::new(|_| None),
    );
    review(&mut desk);
    let two = place_when_ready(&mut desk, EMPTYING, 2);
    click_at(&mut desk, two, false);
    desk.write("Kept");
    let view = shown(&mut desk);
    let before = desk.daemon.count(|request| asked_versions_of(request, EMPTYING));
    flag.store(true, Ordering::SeqCst);

    // When
    view.update(&mut desk.cx, |review, cx| {
        review.style(|style| style.shows_whitespace = !style.shows_whitespace, cx);
    });
    shot(&mut desk.cx, desk.window.into(), "note-emptied");
    wait_for_versions(&mut desk, view.clone(), EMPTYING, before);
    desk.cx.run_until_parked();

    // Then
    assert!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)).is_none());
    assert_eq!(
        notes(&desk),
        [Note { path: EMPTYING.into(), first: 2, last: 2, text: "Kept".into(), unverified: false }]
    );
}

#[test]
fn given_shelf_chooser_open_when_only_a_blocked_agent_remains_then_it_closes_for_good() {
    // Given
    let mut value = busy();
    let mut second = value["agents"][0].clone();
    second["id"] = json!("ag_4");
    second["kind"] = json!("codex");
    second["session"] = json!("se_2");
    second["task"] = json!("Second task");
    value["agents"].as_array_mut().unwrap().push(second);
    let mut desk = with_value(value);
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Two");
    collect(&mut desk);
    desk.settle();
    desk.click(MouseButton::Left, 380.0, 112.0);
    let view = shown(&mut desk);
    let opened = view.read_with(&desk.cx, |review, cx| review.shelf_chooser_open(cx));

    // When
    let mut blocked = busy();
    blocked["agents"][0]["status"]["activity"] = json!({"needs_you": "permission"});
    blocked["agents"][0]["status"]["source"] = json!("hook");
    desk.learns(blocked);
    desk.cx.run_until_parked();
    let closed = !view.read_with(&desk.cx, |review, cx| review.shelf_chooser_open(cx));
    let mut again = busy();
    let mut second = again["agents"][0].clone();
    second["id"] = json!("ag_4");
    second["kind"] = json!("codex");
    second["session"] = json!("se_2");
    second["task"] = json!("Second task");
    again["agents"].as_array_mut().unwrap().push(second);
    desk.learns(again);
    desk.cx.run_until_parked();

    // Then
    assert!(opened);
    assert!(closed);
    assert!(!view.read_with(&desk.cx, |review, cx| review.shelf_chooser_open(cx)));
}

#[test]
fn given_agent_outside_the_worktree_when_enter_is_pressed_then_the_note_is_collected() {
    // Given
    let mut value = busy();
    value["agents"][0]["workspace"] = Value::Null;
    let mut desk = with_value(value);
    review(&mut desk);
    open_note(&mut desk);
    desk.write("No home");

    // When
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert!(prompts(&desk).is_empty());
    assert_eq!(notes(&desk), [note(3, 3, "No home")]);
}

#[test]
fn given_collected_note_when_editing_only_its_lines_then_the_new_range_is_saved() {
    // Given
    let (mut desk, _) = (changed(selected("ws_2"), several()), ());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Fix");
    collect(&mut desk);
    desk.settle();
    let line = place_when_ready(&mut desk, PATH, 3);
    click_at(&mut desk, (line.0 + 475.0, line.1 + 50.0), false);
    let four = place_when_ready(&mut desk, PATH, 4);

    // When
    click_at(&mut desk, four, true);
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [note(3, 4, "Fix")]);
    assert!(prompts(&desk).is_empty());
}

#[test]
fn given_capped_list_when_unstaged_entry_is_hidden_then_staged_line_takes_no_note() {
    // Given
    let mut desk = capped_staged(true);
    review(&mut desk);
    wait_for_exact_entries(&mut desk);
    let one = place_staged_when_ready(&mut desk, CAPPED, 1);

    // When
    click_at(&mut desk, one, false);
    let draft = shown(&mut desk).read_with(&desk.cx, |review, cx| review.note_draft_text(cx));

    // Then
    assert_eq!(draft, None);
    assert!(notes(&desk).is_empty());
}

#[test]
fn given_capped_list_when_only_staged_entry_exists_then_staged_line_takes_a_note() {
    // Given
    let mut desk = capped_staged(false);
    review(&mut desk);
    wait_for_exact_entries(&mut desk);
    let one = place_when_ready(&mut desk, CAPPED, 1);

    // When
    click_at(&mut desk, one, false);
    desk.write("Staged note");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(
        notes(&desk),
        [Note { path: CAPPED.into(), first: 1, last: 1, text: "Staged note".into(), unverified: false }]
    );
}

#[test]
fn given_capped_exact_lookup_failed_when_polling_again_then_the_staged_row_takes_a_note() {
    // Given
    let mut desk = capped_staged_with(Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(true)));
    review(&mut desk);
    wait_for_exact_entries(&mut desk);
    let one = place_staged_when_ready(&mut desk, CAPPED, 1);
    let view = shown(&mut desk);

    // When
    let before = desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. }));
    view.update(&mut desk.cx, |review, cx| review.poll_pinned(cx));
    wait_for(&mut desk.cx, "the retried exact lookup", |_| {
        desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })) > before
    });
    desk.settle();
    desk.cx.run_until_parked();
    click_at(&mut desk, one, false);
    desk.write("Staged note");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(
        notes(&desk),
        [Note { path: CAPPED.into(), first: 1, last: 1, text: "Staged note".into(), unverified: false }]
    );
}

#[test]
fn given_capped_hidden_entry_when_poll_finds_it_then_the_staged_line_takes_no_note() {
    // Given
    let hidden = Arc::new(AtomicBool::new(false));
    let mut desk = capped_staged_with(hidden.clone(), Arc::new(AtomicBool::new(false)));
    review(&mut desk);
    wait_for_exact_entries(&mut desk);
    let one = place_staged_when_ready(&mut desk, CAPPED, 1);
    click_at(&mut desk, one, false);
    assert_eq!(shown(&mut desk).read_with(&desk.cx, |review, cx| review.note_draft_text(cx)), Some(String::new()));
    desk.press("escape", "escape");
    let view = shown(&mut desk);

    // When
    hidden.store(true, Ordering::SeqCst);
    let before = desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. }));
    view.update(&mut desk.cx, |review, cx| review.poll_pinned(cx));
    wait_for(&mut desk.cx, "the revalidated exact lookup", |_| {
        desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })) > before
    });
    desk.settle();
    desk.cx.run_until_parked();
    click_at(&mut desk, one, false);

    // Then
    assert_eq!(shown(&mut desk).read_with(&desk.cx, |review, cx| review.note_draft_text(cx)), None);
}

#[allow(clippy::type_complexity, reason = "test answers for two exact-lookup replies")]
fn superseded_exact_answers(
    listed: WorkingTree,
    staged: ChangedFile,
    waiting: Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
    first: Arc<AtomicBool>,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(listed.clone())))),
        Request::Look { look: Look::Versions { path, .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(capped_versions(path)))))
        }
        Request::Look { look: Look::ChangesAtMany { .. }, .. } => {
            if first.swap(false, Ordering::SeqCst) {
                waiting.lock().unwrap().recv().unwrap();
                let files = vec![staged.clone()];
                Some(Ok(Reply::WorkingTree(Box::new(WorkingTree { files, ..WorkingTree::default() }))))
            } else {
                let files = vec![staged.clone(), file(CAPPED, Area::Changes, ChangeKind::Modified, 1, 0)];
                Some(Ok(Reply::WorkingTree(Box::new(WorkingTree { files, ..WorkingTree::default() }))))
            }
        }
        _ => None,
    }
}

#[test]
fn given_a_superseded_clean_exact_lookup_when_it_answers_late_then_it_does_not_allow_a_note() {
    // Given
    let staged = file(CAPPED, Area::Staged, ChangeKind::Modified, 1, 0);
    let listed = WorkingTree {
        head: Some("a".repeat(40)),
        branch: Some("fix-login".to_owned()),
        files: vec![staged.clone()],
        left_out: 5,
        ..WorkingTree::default()
    };
    let (gate, waiting) = std::sync::mpsc::channel();
    let waiting = Arc::new(Mutex::new(waiting));
    let first = Arc::new(AtomicBool::new(true));
    let answer = superseded_exact_answers(listed.clone(), staged, waiting, first);
    let mut desk = desk_with(Ui { side: Some(Side::Changes), ..selected("ws_2") }, busy(), answer);
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    review(&mut desk);
    let view = shown(&mut desk);
    desk.asked("the first exact lookup", |request| {
        matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })
    });
    let newer = Arc::new(listed);

    // When
    view.update(&mut desk.cx, |review, cx| review.follow(&newer, cx));
    desk.asked("the second exact lookup", |request| {
        matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })
    });
    // Let the second reply settle before the superseded first one arrives.
    desk.settle();
    gate.send(()).unwrap();
    desk.settle();
    desk.cx.run_until_parked();
    let one = place_staged_when_ready(&mut desk, CAPPED, 1);
    click_at(&mut desk, one, false);

    // Then
    assert_eq!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)), None);
}

#[rstest]
#[case::one_column(false)]
#[case::side_by_side(true)]
fn given_collapsed_removed_lines_between_new_lines_when_dragging_across_them_then_the_range_stops_the_same(
    #[case] is_split: bool,
) {
    // Given
    let mut desk = changed_with(
        selected("ws_2"),
        vec![file(COLLAPSE, Area::Changes, ChangeKind::Modified, 1, 1)],
        collapse_versions,
        Arc::new(|_| None),
    );
    apply_shape(&mut desk, is_split, false);
    review(&mut desk);
    let (five, six) = (place_when_ready(&mut desk, COLLAPSE, 5), place_when_ready(&mut desk, COLLAPSE, 6));

    // When
    drag_through(&mut desk, five, &[six]);
    desk.write("Stops");
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(
        notes(&desk),
        [Note { path: COLLAPSE.into(), first: 5, last: 5, text: "Stops".into(), unverified: false }]
    );
}

#[test]
fn given_open_note_on_verified_staged_row_when_a_new_tree_arrives_then_it_stays_open_after_recheck() {
    // Given
    let mut desk = capped_staged_with(Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    review(&mut desk);
    wait_for_exact_entries(&mut desk);
    let one = place_staged_when_ready(&mut desk, CAPPED, 1);
    click_at(&mut desk, one, false);
    desk.write("Keep");
    let view = shown(&mut desk);
    let staged = file(CAPPED, Area::Staged, ChangeKind::Modified, 1, 0);
    let newer = Arc::new(WorkingTree {
        head: Some("a".repeat(40)),
        branch: Some("fix-login".to_owned()),
        files: vec![staged],
        left_out: 5,
        ..WorkingTree::default()
    });

    // When
    view.update(&mut desk.cx, |review, cx| review.follow(&newer, cx));
    desk.settle();
    desk.cx.run_until_parked();

    // Then
    assert_eq!(view.read_with(&desk.cx, |review, cx| review.note_draft_text(cx)), Some("Keep".to_owned()));
    assert!(notes(&desk).is_empty());
}

#[test]
fn given_failed_recheck_with_open_note_on_staged_row_when_closed_then_it_stays_open_until_closing_keeps_it_unverified()
{
    // Given
    let fail = Arc::new(AtomicBool::new(false));
    let mut desk = capped_staged_with(Arc::new(AtomicBool::new(false)), fail.clone());
    review(&mut desk);
    wait_for_exact_entries(&mut desk);
    let (one, two) = (place_staged_when_ready(&mut desk, CAPPED, 1), place_staged_when_ready(&mut desk, CAPPED, 2));
    click_at(&mut desk, one, false);
    desk.write("Keep");
    let view = shown(&mut desk);
    fail.store(true, Ordering::SeqCst);

    // When
    let before = desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. }));
    view.update(&mut desk.cx, |review, cx| review.poll_pinned(cx));
    wait_for(&mut desk.cx, "the failed recheck", |_| {
        desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })) > before
    });
    desk.settle();
    desk.cx.run_until_parked();
    desk.press("enter", "enter");
    click_at(&mut desk, two, false);
    desk.settle();
    let still_held = view.read_with(&desk.cx, |review, cx| (review.note_draft_text(cx), review.has_held_draft(cx)));
    let offers_start = view.read_with(&desk.cx, |review, cx| review.offers_start(cx));
    desk.press("cmd-w", "ctrl-shift-w");
    desk.settle();

    // Then
    assert_eq!((still_held, offers_start), ((Some("Keep".to_owned()), true), false));
    assert_eq!(notes(&desk), [Note { path: CAPPED.into(), first: 1, last: 1, text: "Keep".into(), unverified: true }]);
    assert!(!desk.tabs().iter().any(|tab| tab == "review"));
}

#[test]
fn given_failed_recheck_with_held_note_when_its_row_disappears_then_the_note_is_kept_unverified() {
    // Given
    let fail = Arc::new(AtomicBool::new(false));
    let mut desk = capped_staged_with(Arc::new(AtomicBool::new(false)), fail.clone());
    review(&mut desk);
    wait_for_exact_entries(&mut desk);
    let one = place_staged_when_ready(&mut desk, CAPPED, 1);
    click_at(&mut desk, one, false);
    desk.write("Keep");
    let view = shown(&mut desk);
    fail.store(true, Ordering::SeqCst);
    let before = desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. }));
    view.update(&mut desk.cx, |review, cx| review.poll_pinned(cx));
    wait_for(&mut desk.cx, "the failed recheck", |_| {
        desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })) > before
    });
    desk.settle();
    let newer = Arc::new(WorkingTree {
        head: Some("a".repeat(40)),
        branch: Some("fix-login".to_owned()),
        files: Vec::new(),
        left_out: 5,
        ..WorkingTree::default()
    });

    // When
    view.update(&mut desk.cx, |review, cx| review.follow(&newer, cx));
    desk.settle();

    // Then
    assert_eq!(notes(&desk), [Note { path: CAPPED.into(), first: 1, last: 1, text: "Keep".into(), unverified: true }]);
}

#[test]
fn given_held_note_of_a_worktree_that_is_gone_when_its_review_closes_then_the_note_is_still_there() {
    // Given
    let fail = Arc::new(AtomicBool::new(false));
    let mut desk = capped_staged_with(Arc::new(AtomicBool::new(false)), fail.clone());
    review(&mut desk);
    wait_for_exact_entries(&mut desk);
    let one = place_staged_when_ready(&mut desk, CAPPED, 1);
    click_at(&mut desk, one, false);
    desk.write("Keep");
    let view = shown(&mut desk);
    fail.store(true, Ordering::SeqCst);
    let before = desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. }));
    view.update(&mut desk.cx, |review, cx| review.poll_pinned(cx));
    wait_for(&mut desk.cx, "the failed recheck", |_| {
        desk.daemon.count(|request| matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })) > before
    });
    desk.settle();
    let mut without = busy();
    without["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != "ws_2");
    desk.learns(without);

    // When
    view.update(&mut desk.cx, |review, cx| review.keep_draft(cx));

    // Then
    assert_eq!(notes(&desk), [Note { path: CAPPED.into(), first: 1, last: 1, text: "Keep".into(), unverified: true }]);
}

fn unreadable_answers(request: &Request, listed: &WorkingTree, fails: &AtomicBool) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(listed.clone())))),
        Request::Look { look: Look::Versions { .. }, .. } if fails.load(Ordering::SeqCst) => {
            Some(Err(Failure::new(FailureKind::Unavailable, "the file cannot be read")))
        }
        Request::Look { look: Look::Versions { path, .. }, .. } => Some(Ok(Reply::Versions(Box::new(versions(path))))),
        _ => None,
    }
}

#[test]
fn given_open_note_when_its_file_cannot_be_read_again_then_it_is_kept_as_not_checked() {
    // Given
    let fails = Arc::new(AtomicBool::new(false));
    let (listed, fails_now) = (tree(several()), fails.clone());
    let ui = Ui { side: Some(Side::Changes), ..selected("ws_2") };
    let mut desk = desk_with(ui, busy(), move |request| unreadable_answers(request, &listed, &fails_now));
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    review(&mut desk);
    open_note(&mut desk);
    desk.write("Kept");
    let view = shown(&mut desk);
    let before = desk.daemon.count(|request| asked_versions_of(request, PATH));
    fails.store(true, Ordering::SeqCst);

    // When
    view.update(&mut desk.cx, |review, cx| {
        review.style(|style| style.shows_whitespace = !style.shows_whitespace, cx);
    });
    shot(&mut desk.cx, desk.window.into(), "note-unreadable");
    wait_for_versions(&mut desk, view.clone(), PATH, before);
    desk.cx.run_until_parked();

    // Then
    assert_eq!(notes(&desk), [Note { unverified: true, ..note(3, 3, "Kept") }]);
}

#[test]
fn given_empty_note_field_on_staged_row_when_rechecked_then_it_stays_shown() {
    // Given
    let mut desk = capped_staged_with(Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    review(&mut desk);
    wait_for_exact_entries(&mut desk);
    let one = place_staged_when_ready(&mut desk, CAPPED, 1);
    click_at(&mut desk, one, false);
    let view = shown(&mut desk);

    // When
    view.update(&mut desk.cx, |review, cx| review.poll_pinned(cx));
    let shown_while_pending = view.read_with(&desk.cx, |review, cx| review.note_field_shown(Path::new(CAPPED), 1, cx));
    desk.settle();

    // Then
    assert!(shown_while_pending);
    assert!(view.read_with(&desk.cx, |review, cx| review.note_field_shown(Path::new(CAPPED), 1, cx)));
}

#[test]
fn given_draft_on_staged_row_when_an_unstaged_edit_appears_above_then_the_draft_follows_its_line() {
    // Given
    let changed = Arc::new(AtomicBool::new(false));
    let staged = file(CAPPED, Area::Staged, ChangeKind::Modified, 0, 0);
    let mut desk = desk_with(
        Ui { side: Some(Side::Changes), ..selected("ws_2") },
        busy(),
        staged_then_unstaged_answers(changed.clone()),
    );
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    review(&mut desk);
    let eight = place_when_ready(&mut desk, CAPPED, 8);
    click_at(&mut desk, eight, false);
    desk.write("Keep");
    let view = shown(&mut desk);
    let newer = Arc::new(WorkingTree {
        head: Some("a".repeat(40)),
        branch: Some("fix-login".to_owned()),
        files: vec![staged, file(CAPPED, Area::Changes, ChangeKind::Modified, 2, 0)],
        ..WorkingTree::default()
    });
    changed.store(true, Ordering::SeqCst);

    // When
    view.update(&mut desk.cx, |review, cx| review.follow(&newer, cx));
    let _ = place_when_ready(&mut desk, CAPPED, 10);
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(
        notes(&desk),
        [Note { path: CAPPED.into(), first: 10, last: 10, text: "Keep".into(), unverified: false }]
    );
}

/// Both versions have the same line, and only the newer one takes notes.
#[test]
fn given_open_note_on_a_file_that_is_also_staged_when_its_lines_are_read_again_then_its_field_is_there_once() {
    // Given
    let staged = file(CAPPED, Area::Staged, ChangeKind::Modified, 0, 0);
    let tree = |added: u32| WorkingTree {
        head: Some("a".repeat(40)),
        branch: Some("fix-login".to_owned()),
        files: vec![
            staged.clone(),
            ChangedFile { stamp: added.into(), ..file(CAPPED, Area::Changes, ChangeKind::Modified, added, 0) },
        ],
        ..WorkingTree::default()
    };
    let answers = staged_then_unstaged_answers(Arc::new(AtomicBool::new(false)));
    let mut desk = desk_with(Ui { side: Some(Side::Changes), ..selected("ws_2") }, busy(), answers);
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    review(&mut desk);
    let view = shown(&mut desk);
    view.update(&mut desk.cx, |review, cx| review.follow(&Arc::new(tree(1)), cx));
    let three = place_when_ready(&mut desk, CAPPED, 3);
    click_at(&mut desk, three, false);
    desk.write("Keep");

    // When
    let while_read = view.update(&mut desk.cx, |review, cx| {
        review.follow(&Arc::new(tree(2)), cx);
        review.note_fields_shown(Path::new(CAPPED), 3, cx)
    });
    desk.settle();

    // Then
    let after = view.read_with(&desk.cx, |review, cx| review.note_fields_shown(Path::new(CAPPED), 3, cx));
    assert_eq!((while_read, after), (1, 1));
}

fn ended_after_start_answers(request: &Request, new: &Session) -> Option<Result<Reply, Failure>> {
    match request {
        Request::DeliverStartNotes { .. } => {
            Some(Err(Failure { terminal_ended: true, ..Failure::new(FailureKind::Unavailable, "it did not appear") }))
        }
        _ => cut_off_after_start_answers(request, new),
    }
}

/// The user has typed no task, so only the notes are to be sent again.
#[test]
fn given_notes_without_a_task_when_their_terminal_is_ended_then_the_start_dialog_is_offered_again() {
    // Given
    let answers = ended_after_start_answers;

    // When
    let desk = after_start_desk(answers);

    // Then
    let tabs: Vec<String> = desk.parts().into_iter().flatten().collect();
    assert!(!tabs.iter().any(|tab| tab == "se_9"), "{tabs:?}");
    assert!(desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
    assert_eq!(notes(&desk), [note(3, 3, "Once")]);
}

/// Answers about the changed file come only after the gate is open.
fn held_back(
    gate: std::sync::mpsc::Receiver<()>,
    answers: impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    let gate = std::sync::Mutex::new(gate);
    move |request| {
        if let Request::Look { look: Look::Versions { path, comparison: Comparison::Unstaged, .. }, .. } = request
            && path == Path::new(CAPPED)
        {
            let _ = gate.lock().unwrap().recv();
        }
        answers(request)
    }
}

/// Both are read again at the same time, and the other one is there first.
#[test]
fn given_open_note_when_another_file_is_read_again_first_then_the_note_still_follows_its_line() {
    // Given
    let changed = Arc::new(AtomicBool::new(false));
    let (open, gate) = std::sync::mpsc::channel();
    let other = |stamp| ChangedFile { stamp, ..file("a.rs", Area::Changes, ChangeKind::Modified, 1, 0) };
    let tree = |files| WorkingTree {
        head: Some("a".repeat(40)),
        branch: Some("fix-login".to_owned()),
        files,
        ..WorkingTree::default()
    };
    let staged = file(CAPPED, Area::Staged, ChangeKind::Modified, 0, 0);
    let answers = held_back(gate, staged_then_unstaged_answers(changed.clone()));
    let mut desk = desk_with(Ui { side: Some(Side::Changes), ..selected("ws_2") }, busy(), answers);
    desk.opened("se_1");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the changes", |cx| shell.read_with(cx, |shell, cx| shell.knows_changes(cx)));
    review(&mut desk);
    let view = shown(&mut desk);
    view.update(&mut desk.cx, |review, cx| review.follow(&Arc::new(tree(vec![other(1), staged.clone()])), cx));
    let eight = place_when_ready(&mut desk, CAPPED, 8);
    click_at(&mut desk, eight, false);
    desk.write("Keep");
    changed.store(true, Ordering::SeqCst);
    let newer = tree(vec![other(2), staged, file(CAPPED, Area::Changes, ChangeKind::Modified, 2, 0)]);

    // When
    view.update(&mut desk.cx, |review, cx| review.follow(&Arc::new(newer), cx));
    desk.settle();
    drop(open);
    let _ = place_when_ready(&mut desk, CAPPED, 10);
    desk.settle();
    collect(&mut desk);
    desk.settle();

    // Then
    assert_eq!(
        notes(&desk),
        [Note { path: CAPPED.into(), first: 10, last: 10, text: "Keep".into(), unverified: false }]
    );
}

/// The first question takes long.
fn slow_at_first(
    request: &Request,
    asked: &AtomicBool,
    gate: &Mutex<std::sync::mpsc::Receiver<()>>,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::InstalledAgentsIn { .. } if asked.swap(true, Ordering::SeqCst) => {
            Some(Ok(Reply::Installed(vec![AgentKind::Codex])))
        }
        Request::InstalledAgentsIn { .. } => {
            let _ = gate.lock().unwrap().recv();
            Some(Ok(Reply::Installed(vec![AgentKind::Claude])))
        }
        _ => None,
    }
}

#[rstest]
#[case::of_another_worktree("ws_1")]
#[case::of_the_same_worktree("ws_2")]
fn given_start_dialog_when_the_agents_for_an_earlier_one_arrive_late_then_its_own_are_offered(#[case] workspace: &str) {
    // Given
    let (open, gate) = std::sync::mpsc::channel();
    let (asked, gate) = (AtomicBool::new(false), Mutex::new(gate));
    let answers = Arc::new(move |request: &Request| slow_at_first(request, &asked, &gate));
    let mut desk = changed_with(selected("ws_2"), several(), versions, answers);
    desk.does(StartWithNotes(WorkspaceId::new("ws_2")));
    desk.asked("the slow question", asks_installed_in);
    desk.press("escape", "escape");
    desk.does(StartWithNotes(WorkspaceId::new(workspace)));
    desk.settle();

    // When
    drop(open);
    desk.settle();
    desk.press("enter", "enter");

    // Then
    desk.asked("the launch", starts_codex);
}

/// What the daemon had been given when it was first asked for something that can lose it.
fn saved_before(desk: &Desk, is_it: impl Fn(&Request) -> bool) -> Option<Vec<Note>> {
    let requests = desk.daemon.requests.lock().unwrap();
    let at = requests.iter().position(is_it)?;
    requests[..at].iter().rev().find_map(|request| match request {
        Request::SaveUi { ui } => Some(ui.notes.get(&WorkspaceId::new("ws_2")).cloned().unwrap_or_default()),
        _ => None,
    })
}

#[test]
fn given_open_note_when_removing_its_worktree_then_the_daemon_has_it_before_it_tells_what_is_lost() {
    // Given
    let mut desk = changed(selected("ws_2"), several());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("fix this");

    // When
    desk.does(RemoveWorktree);
    desk.asked("the plan", |request| matches!(request, Request::PlanRemoval { .. }));

    // Then
    let saved = saved_before(&desk, |request| matches!(request, Request::PlanRemoval { .. }));
    assert_eq!(saved, Some(vec![note(3, 3, "fix this")]));
}

#[test]
fn given_open_note_when_removing_its_project_then_the_daemon_has_it_before_it_is_asked() {
    // Given
    let mut desk = changed(selected("ws_2"), several());
    review(&mut desk);
    open_note(&mut desk);
    desk.write("fix this");

    // When
    desk.does(RemoveProject);
    desk.is_asked();
    // A key right after the question opened chooses nothing.
    desk.pass(1_000);
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.asked("the removal", |request| matches!(request, Request::ForgetProject { .. }));

    // Then
    let saved = saved_before(&desk, |request| matches!(request, Request::ForgetProject { .. }));
    assert_eq!(saved, Some(vec![note(3, 3, "fix this")]));
}
