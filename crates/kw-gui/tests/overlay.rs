//! The changes of all worktrees laid over each other, in a window with a daemon that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use gpui::MouseButton;
use kw_app::api::{Failure, FailureKind, Look, Reply, Request};
use kw_core::classes::{ClassAnswer, ClassQuery, ClassReport};
use kw_core::id::WorkspaceId;
use kw_core::notes::Note;
use kw_core::overlay::{Fit, SharedFile};
use kw_core::radar::Findings;
use kw_core::source_control::{ChangeSet, Comparison, Content, Scope, Versions};
use kw_gui::diagram::{By, Card};
use kw_gui::shell::ShowAllWorktrees;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk_with, selected};
use support::shot;

const BASE: &str = "refs/remotes/origin/main";
/// Places in the tab.
const CLASSES: (f32, f32) = (1125.0, 92.0);
const SECOND_CHIP: (f32, f32) = (400.0, 124.0);
const SECOND_SHARE: (f32, f32) = (350.0, 225.0);

/// Five worktrees with work of their own, and one that cannot be read.
fn crowd() -> Value {
    let mut value = busy();
    let made = |id: &str, name: &str| {
        let mut worktree = value["workspaces"][1].clone();
        (worktree["id"], worktree["name"], worktree["branch"]) = (json!(id), json!(name), json!(name));
        worktree["path"] = json!(format!("/code/shop-{name}"));
        worktree
    };
    let more = [made("ws_5", "receipts"), made("ws_6", "refunds"), made("ws_7", "broken-disk")];
    value["workspaces"].as_array_mut().unwrap().extend(more);
    value["radar"] = json!("off");
    value
}

fn files(workspace: &str, stamp: u32) -> ChangeSet {
    let file = |path: &str, kind: &str, lines: (u32, u32)| {
        json!({
            "path": path, "area": "changes", "kind": kind, "on_disk": 0, "stamp": stamp,
            "lines": {"added": lines.0, "removed": lines.1},
        })
    };
    let files = match workspace {
        "ws_1" => vec![file("README.md", "modified", (1, 1))],
        "ws_2" => vec![file("src/order.py", "modified", (12, 3)), file("src/login.py", "added", (80, 0))],
        "ws_3" => vec![file("src/order.py", "modified", (7, 1)), file("src/cart.py", "modified", (9, 9))],
        "ws_5" => vec![file("src/order.py", "modified", (4, 0)), file("src/receipt.py", "added", (31, 0))],
        _ => vec![file("src/cart.py", "modified", (2, 2)), file("docs/old.md", "deleted", (0, 40))],
    };
    let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
    ChangeSet::new(Comparison::Since("a".repeat(40)), files)
}

/// `Order` with one new method for each worktree but the first.
fn report(workspace: &str) -> ClassReport {
    if workspace == "ws_1" {
        return ClassReport::default();
    }
    let name = match workspace {
        "ws_2" => "login",
        "ws_3" => "check_out",
        "ws_5" => "print_receipt",
        _ => "refund",
    };
    let place = |line: u32| json!([{"path": "src/order.py", "first": line, "last": line}]);
    let member = |name: &str, line: u32| {
        json!({
            "name": name, "kind": "method", "of": null, "parameters": [], "from": null, "visibility": "public",
            "is_static": false, "is_abstract": false, "places": place(line), "text": 1,
        })
    };
    let change = |name: &str, line| json!({"member": member(name, line), "change": "added", "before": null});
    let order = json!({
        "class": {
            "id": "src/order/Order", "name": "Order", "space": "src/order", "kind": "class", "places": place(3),
            "members": [], "outside": [], "outline": 1,
        },
        "change": "changed", "moved_from": null, "has_other_outline": false,
        "members": [change(name, 9), change("total", 20)],
    });
    let changes = json!({"classes": [order], "relations": [], "unresolved": []});
    ClassReport { changes: serde_json::from_value(changes).unwrap(), ..ClassReport::default() }
}

fn findings() -> Findings {
    let conflict = json!({"files": ["src/order.py"], "count": 1});
    serde_json::from_value(json!({
        "project": "pr_1", "base": BASE, "looked_at": ["ws_1", "ws_2", "ws_3", "ws_5", "ws_6"], "blind": [],
        "clashes": [{"one": "ws_2", "other": "ws_3", "conflict": conflict, "since": 0}],
    }))
    .unwrap()
}

/// `stamp` is that of the files in `ws_3`.
fn answer(request: &Request, stamp: u32) -> Option<Result<Reply, Failure>> {
    let failed = || Some(Err(Failure::new(FailureKind::Unavailable, "the disk cannot be read")));
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => Some(Ok(Reply::Conflicts(findings()))),
        Request::Look { workspace, .. } if workspace.as_str() == "ws_7" => failed(),
        Request::Look { workspace, look: Look::Since { .. } } => {
            let stamp = if workspace.as_str() == "ws_3" { stamp } else { 1 };
            Some(Ok(Reply::ChangeSet(Box::new(files(workspace.as_str(), stamp)))))
        }
        Request::Look { workspace, look: Look::Classes { .. } } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report(workspace.as_str()))))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            let text = |first: &str| Content::Text((0..40).map(|at| format!("{first} {at}\n")).collect());
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("old"), after: text("new") }))))
        }
        _ => None,
    }
}

/// With the tab in front. Changing the number is as if somebody had written into a file of `ws_3`.
fn with_tab(value: Value) -> (Desk, Arc<AtomicU32>) {
    let stamp = Arc::new(AtomicU32::new(1));
    let own = stamp.clone();
    let mut desk = desk_with(selected("ws_2"), value, move |request| answer(request, own.load(Ordering::SeqCst)));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    (desk, stamp)
}

/// Each answer leads to the next question.
fn settle(desk: &mut Desk) {
    (0..4).for_each(|_| desk.settle());
}

/// The worktrees whose classes were read, in this order.
fn read(desk: &Desk) -> Vec<String> {
    let requests = desk.daemon.requests.lock().unwrap();
    let asked = requests.iter().filter_map(|request| match request {
        Request::Look { workspace, look: Look::Classes { query: ClassQuery::Changes(Scope::Since(Some(base))) } } => {
            assert_eq!(base, BASE);
            Some(workspace.to_string())
        }
        _ => None,
    });
    asked.collect()
}

fn fit(file: &SharedFile) -> &'static str {
    match file.fit {
        Fit::Alone => "",
        Fit::Fits => " (fits)",
        Fit::Unknown => " (unknown)",
        Fit::Conflicts(_) => " (conflict)",
    }
}

fn listed(desk: &Desk) -> Vec<String> {
    let overlay = desk.shell().read_with(&desk.cx, |shell, _| shell.overlay().clone());
    let line = |file: &SharedFile| {
        let by: Vec<_> = file.by.iter().map(|share| share.workspace.to_string()).collect();
        format!("{}: {}{}", file.path.display(), by.join(", "), fit(file))
    };
    overlay.read_with(&desk.cx, |all, _| all.files().iter().map(line).collect())
}

fn gaps(desk: &Desk) -> Vec<String> {
    let overlay = desk.shell().read_with(&desk.cx, |shell, _| shell.overlay().clone());
    overlay.read_with(&desk.cx, |all, cx| all.gaps(cx))
}

/// Each class and each of its members with the names behind it.
fn drawn(desk: &Desk) -> Vec<String> {
    let overlay = desk.shell().read_with(&desk.cx, |shell, _| shell.overlay().clone());
    let names = |by: &[By]| by.iter().map(|by| by.name.clone()).collect::<Vec<_>>().join(", ");
    let lines = |card: &Card| {
        let rows = card.rows.iter().map(|row| format!("  {}: {}", row.text, names(&row.by)));
        std::iter::once(format!("{}: {}", card.name, names(&card.by))).chain(rows).collect::<Vec<_>>()
    };
    overlay.read_with(&desk.cx, |all, _| all.cards().iter().flat_map(lines).collect())
}

fn notes(desk: &Desk, workspace: &str) -> Vec<Note> {
    desk.store.read_with(&desk.cx, |store, _| store.notes(&WorkspaceId::new(workspace)).to_vec())
}

fn is_order_of_checkout(request: &Request) -> bool {
    match request {
        Request::Look { workspace, look: Look::Versions { path, .. } } => {
            workspace.as_str() == "ws_3" && path.ends_with("order.py")
        }
        _ => false,
    }
}

fn looks(desk: &Desk) -> usize {
    desk.daemon.count(|request| matches!(request, Request::Look { look: Look::Since { .. }, .. }))
}

#[test]
fn given_five_worktrees_when_looking_at_all_of_them_then_their_changes_are_in_one_list() {
    // Given
    let value = crowd();

    // When
    let (mut desk, _) = with_tab(value);

    // Then
    shot(&mut desk.cx, desk.window.into(), "overlay");
    let expected = [
        "src/order.py: ws_2, ws_3, ws_5 (conflict)",
        "src/cart.py: ws_3, ws_6 (fits)",
        "docs/old.md: ws_6",
        "README.md: ws_1",
        "src/login.py: ws_2",
        "src/receipt.py: ws_5",
    ];
    assert_eq!(listed(&desk), expected);
    assert_eq!(gaps(&desk), ["broken-disk could not be looked at: the disk cannot be read"]);
    assert_eq!(read(&desk), Vec::<String>::new());
}

#[test]
fn given_one_class_that_several_worktrees_change_when_looking_at_classes_then_it_is_one_box_with_their_names() {
    // Given
    let (mut desk, _) = with_tab(crowd());

    // When
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1);
    settle(&mut desk);

    // Then
    shot(&mut desk.cx, desk.window.into(), "overlay-classes");
    let expected = [
        "Order: fix-login, checkout, receipts, refunds",
        "  login(): fix-login",
        "  total(): fix-login, checkout, receipts, refunds",
        "  check_out(): checkout",
        "  print_receipt(): receipts",
        "  refund(): refunds",
    ];
    assert_eq!(drawn(&desk), expected);
}

#[test]
fn given_classes_of_all_when_one_worktree_changes_then_only_that_one_is_read_again() {
    // Given
    let (mut desk, stamp) = with_tab(crowd());
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1);
    settle(&mut desk);
    let before = read(&desk);

    // When
    stamp.store(2, Ordering::SeqCst);
    desk.pass(130_000);
    settle(&mut desk);

    // Then
    assert_eq!(before, ["ws_1", "ws_2", "ws_3", "ws_5", "ws_6"]);
    assert_eq!(read(&desk)[5..], ["ws_3"]);
}

#[test]
fn given_a_worktree_of_the_list_when_clicking_it_then_its_lines_are_shown_there() {
    // Given
    let (mut desk, _) = with_tab(crowd());

    // When
    desk.click(MouseButton::Left, SECOND_SHARE.0, SECOND_SHARE.1);
    settle(&mut desk);

    // Then
    shot(&mut desk.cx, desk.window.into(), "overlay-opened");
    assert_eq!((desk.selected(), desk.tabs().contains(&"review".to_owned())), ("ws_3".to_owned(), true));
    desk.asked("the lines", is_order_of_checkout);
}

/// `check_out()` of the class picture.
const MEMBER: (f32, f32) = (366.0, 302.0);

#[test]
fn given_a_member_of_a_class_when_clicking_it_then_a_note_there_goes_to_the_worktree_that_made_it() {
    // Given
    let (mut desk, _) = with_tab(crowd());
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, MEMBER.0, MEMBER.1);
    settle(&mut desk);

    // Then
    shot(&mut desk.cx, desk.window.into(), "overlay-member");
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Say why");
    desk.press("enter", "enter");
    let note = Note { path: "src/order.py".into(), first: 9, last: 9, text: "Say why".into() };
    assert_eq!(notes(&desk, "ws_3"), [note]);
}

#[test]
fn given_name_of_a_worktree_when_clicking_it_then_its_changes_go_and_come_back() {
    // Given
    let (mut desk, _) = with_tab(crowd());

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    let without = listed(&desk);
    shot(&mut desk.cx, desk.window.into(), "overlay-hidden");
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    let with = listed(&desk);

    // Then
    let expected = [
        "src/cart.py: ws_3, ws_6 (fits)",
        "src/order.py: ws_3, ws_5 (fits)",
        "docs/old.md: ws_6",
        "README.md: ws_1",
        "src/receipt.py: ws_5",
    ];
    assert_eq!(without, expected);
    assert_eq!(with.len(), 6);
}

#[test]
fn given_the_tab_when_it_is_closed_then_nobody_asks_any_more() {
    // Given
    let (mut desk, _) = with_tab(crowd());
    let before = looks(&desk);

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    desk.pass(130_000);
    settle(&mut desk);

    // Then
    assert_eq!((before, looks(&desk)), (6, 6));
}
