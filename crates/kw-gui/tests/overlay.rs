//! The changes of all worktrees laid over each other, in a window with a daemon that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use gpui::{Entity, HeadlessAppContext, MouseButton};
use kw_app::api::{Failure, FailureKind, Look, Reply, Request};
use kw_core::classes::{ClassAnswer, ClassQuery, ClassReport};
use kw_core::id::WorkspaceId;
use kw_core::notes::Note;
use kw_core::overlay::{Fit, SharedFile};
use kw_core::radar::Findings;
use kw_core::settings::Settings;
use kw_core::source_control::{ChangeSet, Comparison, Content, Scope, Versions};
use kw_gui::diagram::{By, Card};
use kw_gui::overlay::Overlay;
use kw_gui::shell::{ShowAgents, ShowAllWorktrees};
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, chosen, desk_with, selected};
use support::{shot, wait_for};

const BASE: &str = "refs/remotes/origin/main";
/// Places in the tab.
const FILES: (f32, f32) = (311.0, 79.0);
const CLASSES: (f32, f32) = (362.0, 79.0);
const SECOND_CHIP: (f32, f32) = (400.0, 124.0);
const THIRD_CHIP: (f32, f32) = (480.0, 124.0);
const SECOND_SHARE: (f32, f32) = (350.0, 225.0);

/// How high the line is in which the window says that something is wrong. Everything stands lower then.
const STRIP: f32 = 41.0;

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

/// Where the member of `ws_3` is after a change above it, below the end of the file as it was.
const LATER: u32 = 60;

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
            let mut report = report(workspace.as_str());
            if workspace.as_str() == "ws_3" && stamp > 1 {
                let place = &mut report.changes.classes[0].members[0].member.places[0];
                (place.first, place.last) = (LATER, LATER);
            }
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report)))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            let text =
                |lines: u32, first: &str| Content::Text((0..lines).map(|at| format!("{first} {at}\n")).collect());
            let after = text(if stamp > 1 { LATER + 20 } else { 40 }, "new");
            Some(Ok(Reply::Versions(Box::new(Versions { before: text(40, "old"), after }))))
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

fn lines_of(overlay: &Entity<Overlay>, cx: &HeadlessAppContext) -> Vec<String> {
    let line = |file: &SharedFile| {
        let by: Vec<_> = file.by.iter().map(|share| share.workspace.to_string()).collect();
        format!("{}: {}{}", file.path.display(), by.join(", "), fit(file))
    };
    overlay.read_with(cx, |all, _| all.files().iter().map(line).collect())
}

fn listed(desk: &Desk) -> Vec<String> {
    let overlay = desk.shell().read_with(&desk.cx, |shell, _| shell.overlay().clone());
    lines_of(&overlay, &desk.cx)
}

fn gaps(desk: &Desk) -> Vec<String> {
    let overlay = desk.shell().read_with(&desk.cx, |shell, _| shell.overlay().clone());
    overlay.read_with(&desk.cx, |all, cx| all.gaps(cx))
}

fn trouble(desk: &Desk) -> Option<String> {
    desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string))
}

fn conflict_pairs(desk: &Desk) -> Vec<(WorkspaceId, WorkspaceId)> {
    let overlay = desk.shell().read_with(&desk.cx, |shell, _| shell.overlay().clone());
    overlay.read_with(&desk.cx, |all, _| {
        all.files()
            .iter()
            .flat_map(|file| match &file.fit {
                Fit::Conflicts(pairs) => pairs.clone(),
                _ => Vec::new(),
            })
            .collect()
    })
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

fn delayed_checkout_list(request: &Request, told: &Mutex<mpsc::Receiver<()>>) -> Option<Result<Reply, Failure>> {
    if matches!(request, Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_3") {
        told.lock().unwrap().recv().unwrap();
    }
    answer(request, 1)
}

fn fail_until_allowed(
    request: &Request,
    base: &AtomicBool,
    failed: &AtomicBool,
    allowed: &AtomicBool,
) -> Option<Result<Reply, Failure>> {
    if matches!(request, Request::DefaultBranch { .. }) {
        let base = if base.load(Ordering::SeqCst) { "refs/remotes/origin/master" } else { BASE };
        return Some(Ok(Reply::DefaultBranch(base.to_owned())));
    }
    if base.load(Ordering::SeqCst)
        && matches!(request, Request::Look { workspace, look: Look::Since { base: Some(base) } }
            if workspace.as_str() == "ws_2" && base == "refs/remotes/origin/master")
        && !allowed.load(Ordering::SeqCst)
    {
        failed.store(true, Ordering::SeqCst);
        return Some(Err(Failure::new(FailureKind::Unavailable, "the disk cannot be read")));
    }
    answer(request, 1)
}

fn renamed_files(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: &str, original: Option<&str>, kind: &str| {
        json!({
            "path": path, "original": original, "area": "changes", "kind": kind, "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => Some(Ok(Reply::Conflicts(findings()))),
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files = match workspace.as_str() {
                "ws_1" => vec![file("README.md", None, "modified")],
                "ws_2" => vec![
                    file("src/shared", Some("src/alpha"), "renamed"),
                    file("src/other", Some("src/beta"), "renamed"),
                ],
                "ws_3" => vec![file("src/shared", Some("src/beta"), "renamed")],
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

fn renamed_files_with_other_conflict(request: &Request) -> Option<Result<Reply, Failure>> {
    if matches!(request, Request::FindConflicts { .. }) {
        let mut found = findings();
        found.clashes = serde_json::from_value(json!([{
            "one": "ws_2", "other": "ws_3", "conflict": {"files": ["src/other"], "count": 1}, "since": 0,
        }]))
        .unwrap();
        return Some(Ok(Reply::Conflicts(found)));
    }
    renamed_files(request)
}

/// A renamed a file that two hidden worktrees changed incompatibly with each other.
fn renamed_with_hidden_conflict(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: &str, original: Option<&str>, kind: &str| {
        json!({
            "path": path, "original": original, "area": "changes", "kind": kind, "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            found.clashes = serde_json::from_value(json!([{
                "one": "ws_3", "other": "ws_5", "conflict": {"files": ["login.ts"], "count": 1}, "since": 0,
            }]))
            .unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files = match workspace.as_str() {
                "ws_1" => vec![file("README.md", None, "modified")],
                "ws_2" => vec![file("session.ts", Some("login.ts"), "renamed")],
                "ws_3" | "ws_5" => vec![file("login.ts", None, "modified")],
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

/// The isolated worktree changes `x`; a hidden one renames `x` to `y` and changes it.
fn modified_with_renamed_hidden(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: &str, original: Option<&str>, kind: &str| {
        json!({
            "path": path, "original": original, "area": "changes", "kind": kind, "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            found.clashes = serde_json::from_value(json!([{
                "one": "ws_2", "other": "ws_3", "conflict": {"files": ["y"], "count": 1}, "since": 0,
            }]))
            .unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files = match workspace.as_str() {
                "ws_1" => vec![file("README.md", None, "modified")],
                "ws_2" => vec![file("x", None, "modified")],
                "ws_3" => vec![file("y", Some("x"), "renamed")],
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

/// The isolated worktree changes `x` and adds `y`; a hidden one renames `x` to `y` and another adds `y`.
fn renamed_onto_other_file(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: &str, original: Option<&str>, kind: &str| {
        json!({
            "path": path, "original": original, "area": "changes", "kind": kind, "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            found.clashes = serde_json::from_value(json!([{
                "one": "ws_2", "other": "ws_5", "conflict": {"files": ["y"], "count": 1}, "since": 0,
            }]))
            .unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files = match workspace.as_str() {
                "ws_1" => vec![file("README.md", None, "modified")],
                "ws_2" => vec![file("x", None, "modified"), file("y", None, "added")],
                "ws_3" => vec![file("y", Some("x"), "renamed")],
                "ws_5" => vec![file("y", None, "added")],
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

/// The isolated worktree changes `x`; a hidden rename and an unchecked addition both touch `y`.
fn renamed_with_blind_addition(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: &str, original: Option<&str>, kind: &str| {
        json!({
            "path": path, "original": original, "area": "changes", "kind": kind, "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            found.clashes.clear();
            found.looked_at.retain(|id| id != &WorkspaceId::new("ws_5"));
            found.blind = serde_json::from_value(json!([{"workspace": "ws_5", "why": "git took too long"}])).unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files = match workspace.as_str() {
                "ws_1" => vec![file("README.md", None, "modified")],
                "ws_2" => vec![file("x", None, "modified")],
                "ws_3" => vec![file("y", Some("x"), "renamed")],
                "ws_5" => vec![file("y", None, "added")],
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

/// The isolated worktree renames `x` to `y`; a hidden one renames `x` to `z` and adds `y`.
fn renamed_with_two_hidden_paths(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: &str, original: Option<&str>, kind: &str| {
        json!({
            "path": path, "original": original, "area": "changes", "kind": kind, "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            found.clashes = serde_json::from_value(json!([{
                "one": "ws_2", "other": "ws_3", "conflict": {"files": ["y"], "count": 1}, "since": 0,
            }]))
            .unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files = match workspace.as_str() {
                "ws_1" => vec![file("README.md", None, "modified")],
                "ws_2" => vec![file("y", Some("x"), "renamed")],
                "ws_3" => vec![file("z", Some("x"), "renamed"), file("y", None, "added")],
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

/// The hidden worktree's capped list omits `z.txt`, but the conflict names it between the two.
fn truncated_hidden_conflict(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: &str| {
        json!({
            "path": path, "area": "changes", "kind": "modified", "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            found.clashes = serde_json::from_value(json!([{
                "one": "ws_2", "other": "ws_3", "conflict": {"files": ["z.txt"], "count": 1}, "since": 0,
            }]))
            .unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files = match workspace.as_str() {
                "ws_1" => vec![file("README.md")],
                "ws_2" => vec![file("a.txt"), file("z.txt")],
                "ws_3" => vec![file("a.txt")],
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

/// The hidden list is capped before `z.txt` and the conflict leaves some files unnamed.
fn truncated_unnamed_conflict(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: &str| {
        json!({
            "path": path, "area": "changes", "kind": "modified", "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            let files: Vec<String> = (0..50).map(|at| format!("other{at}.txt")).collect();
            found.clashes = serde_json::from_value(json!([{
                "one": "ws_2", "other": "ws_3", "conflict": {"files": files, "count": 51}, "since": 0,
            }]))
            .unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files = match workspace.as_str() {
                "ws_1" => vec![file("README.md")],
                "ws_2" => vec![file("z.txt")],
                "ws_3" => (0..1001).map(|at| file(&format!("src/d{at:04}.txt"))).collect(),
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

/// The hidden capped list omits `z.txt` and conflicts for `ws_3` could not be checked.
fn capped_blind_conflict(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: String| {
        json!({
            "path": path, "area": "changes", "kind": "modified", "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            found.clashes.clear();
            found.blind = serde_json::from_value(json!([{"workspace": "ws_3", "why": "git took too long"}])).unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files: Vec<_> = match workspace.as_str() {
                "ws_1" => vec![file("README.md".to_owned())],
                "ws_2" => vec![file("z.txt".to_owned())],
                "ws_3" => {
                    let mut files: Vec<_> = (0..1000).map(|at| file(format!("src/d{at:04}.txt"))).collect();
                    files.push(file("z.txt".to_owned()));
                    files
                }
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

/// The hidden capped list omits its rename `x` to `y`, which the conflict names.
fn capped_rename_conflict(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: String, original: Option<&str>| {
        json!({
            "path": path, "original": original, "area": "changes", "kind": "renamed", "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            found.clashes = serde_json::from_value(json!([{
                "one": "ws_2", "other": "ws_3", "conflict": {"files": ["y"], "count": 1}, "since": 0,
            }]))
            .unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files: Vec<_> = match workspace.as_str() {
                "ws_1" => vec![file("README.md".to_owned(), None)],
                "ws_2" => vec![file("x".to_owned(), None)],
                "ws_3" => {
                    let mut files: Vec<_> = (0..1000).map(|at| file(format!("src/d{at:04}.txt"), None)).collect();
                    files.push(file("y".to_owned(), Some("x")));
                    files
                }
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
}

/// The hidden list is capped before `z.txt`, which the named conflict still attributes to it.
fn capped_overlap_conflict(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: String| {
        json!({
            "path": path, "area": "changes", "kind": "modified", "on_disk": 0, "stamp": 1,
            "lines": {"added": 1, "removed": 1},
        })
    };
    match request {
        Request::DefaultBranch { .. } => Some(Ok(Reply::DefaultBranch(BASE.to_owned()))),
        Request::FindConflicts { .. } => {
            let mut found = findings();
            found.clashes = serde_json::from_value(json!([{
                "one": "ws_2", "other": "ws_3", "conflict": {"files": ["z.txt"], "count": 1}, "since": 0,
            }]))
            .unwrap();
            Some(Ok(Reply::Conflicts(found)))
        }
        Request::Look { workspace, look: Look::Since { .. } } => {
            let files: Vec<_> = match workspace.as_str() {
                "ws_1" => vec![file("README.md".to_owned())],
                "ws_2" => vec![file("z.txt".to_owned())],
                "ws_3" => {
                    let mut files: Vec<_> = (0..1000).map(|at| file(format!("src/d{at:04}.txt"))).collect();
                    files.push(file("z.txt".to_owned()));
                    files
                }
                _ => Vec::new(),
            };
            let files = files.into_iter().map(|file| serde_json::from_value(file).unwrap()).collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        _ => None,
    }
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
fn given_unreadable_settings_when_clicking_the_chosen_switch_then_no_error_is_raised() {
    // Given
    let mut value = chosen(Settings::default(), crowd());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut desk = desk_with(selected("ws_2"), value, |request| answer(request, 1));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    let before = trouble(&desk);

    // When
    desk.click(MouseButton::Left, FILES.0, FILES.1 + STRIP);
    settle(&mut desk);

    // Then
    assert_eq!(trouble(&desk), before);
    assert!(!desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
}

#[test]
fn given_settings_that_cannot_be_read_when_choosing_files_in_all_changes_then_it_switches_locally() {
    // Given
    let mut settings = Settings::default();
    settings.review.shows_classes = true;
    let mut value = chosen(settings, crowd());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let (mut desk, _) = with_tab(value);

    // When
    desk.click(MouseButton::Left, FILES.0, FILES.1 + STRIP);
    settle(&mut desk);

    // Then
    let overlay = desk.shell().read_with(&desk.cx, |shell, _| shell.overlay().clone());
    assert!(!overlay.read_with(&desk.cx, |all, _| all.shows_classes()));
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
    let why = trouble(&desk);
    assert!(why.as_deref().is_some_and(|why| why.contains("cannot be read")), "{why:?}");
}

#[test]
fn given_local_choice_when_settings_are_repaired_and_clicked_again_then_it_is_saved() {
    // Given
    let mut value = chosen(Settings::default(), crowd());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut repaired = value.clone();
    repaired["settings"]["is_readable"] = json!(true);
    repaired["settings"]["problems"] = json!([]);
    let (mut desk, _) = with_tab(value);
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1 + STRIP);
    settle(&mut desk);
    desk.learns(repaired);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1 + STRIP);
    settle(&mut desk);

    // Then
    let overlay = desk.shell().read_with(&desk.cx, |shell, _| shell.overlay().clone());
    assert!(overlay.read_with(&desk.cx, |all, _| all.shows_classes()));
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
}

#[test]
fn given_settings_that_cannot_be_read_when_clicking_a_member_then_its_lines_are_shown() {
    // Given
    let mut settings = Settings::default();
    settings.review.shows_classes = true;
    let mut value = chosen(settings, crowd());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let (mut desk, _) = with_tab(value);

    // When
    desk.click(MouseButton::Left, MEMBER.0, MEMBER.1 + STRIP);
    settle(&mut desk);

    // Then
    shot(&mut desk.cx, desk.window.into(), "overlay-opened-unreadable");
    desk.asked("the lines", is_order_of_checkout);
    let says_classes = desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx));
    assert!(!says_classes, "the title bar says that the diagram is shown");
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

#[test]
fn given_classes_first_when_choosing_classes_before_a_delayed_file_list_then_it_stays_in_classes() {
    // Given
    let mut settings = Settings::default();
    settings.review.shows_classes = true;
    let mut desk = desk_with(selected("ws_2"), chosen(settings, crowd()), |request| answer(request, 1));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    desk.answers(move |request| delayed_checkout_list(request, &told));

    // When
    desk.click(MouseButton::Left, MEMBER.0, MEMBER.1);
    let preview = desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx));
    desk.does(kw_gui::review::ToggleClasses);
    let chosen_classes = desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx));
    tell.send(()).unwrap();
    settle(&mut desk);

    // Then
    assert!(!preview);
    assert!(chosen_classes);
    assert!(desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
}

#[test]
fn given_isolated_worktree_when_its_comparison_fails_once_then_it_stays_alone() {
    // Given
    let base = Arc::new(AtomicBool::new(false));
    let failed = Arc::new(AtomicBool::new(false));
    let allowed = Arc::new(AtomicBool::new(false));
    let own_base = base.clone();
    let own_failed = failed.clone();
    let own_allowed = allowed.clone();
    let mut desk = desk_with(selected("ws_2"), crowd(), move |request| {
        fail_until_allowed(request, &own_base, &own_failed, &own_allowed)
    });
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    let alone = listed(&desk);
    base.store(true, Ordering::SeqCst);

    // When
    desk.pass(130_000);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the failed comparison", |cx| {
        cx.run_until_parked();
        failed.load(Ordering::SeqCst) && daemon.open_requests.load(Ordering::SeqCst) == 0
    });
    desk.cx.run_until_parked();
    let after_failure = listed(&desk);
    allowed.store(true, Ordering::SeqCst);
    desk.pass(130_000);
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the recovery", |cx| {
        let overlay = shell.read_with(cx, |shell, _| shell.overlay().clone());
        daemon.open_requests.load(Ordering::SeqCst) == 0 && lines_of(&overlay, cx) == alone
    });
    let after_recovery = listed(&desk);

    // Then
    assert!(!alone.is_empty() && alone.iter().all(|line| line.contains("ws_2")), "{alone:?}");
    // The base changed, so the old files are gone; the failed comparison must still keep other worktrees out.
    assert!(after_failure.is_empty(), "{after_failure:?}");
    let overlay = desk.shell().read_with(&desk.cx, |shell, _| shell.overlay().clone());
    assert!(overlay.read_with(&desk.cx, |all, _| all.has_chip(&WorkspaceId::new("ws_2"))));
    assert_eq!(after_recovery, alone);
}

#[test]
fn given_isolated_worktree_with_two_renames_when_another_shares_one_name_then_both_files_stay_separate() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), renamed_files);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["src/other: ws_2 (fits)", "src/shared: ws_2 (fits)"]);
}

#[test]
fn given_isolated_worktree_when_only_one_rename_conflicts_then_only_its_row_says_so() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), renamed_files_with_other_conflict);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["src/other: ws_2 (conflict)", "src/shared: ws_2 (fits)"]);
}

#[test]
fn given_isolated_worktree_when_a_hidden_rename_conflicts_then_its_old_file_conflicts() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), modified_with_renamed_hidden);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["x: ws_2 (conflict)"]);
}

#[test]
fn given_isolated_worktree_when_hidden_worktrees_conflict_then_its_renamed_file_does_not() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), renamed_with_hidden_conflict);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["session.ts: ws_2 (fits)"]);
}

#[test]
fn given_isolated_worktree_when_a_hidden_conflict_names_another_file_then_only_that_file_conflicts() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), renamed_onto_other_file);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["y: ws_2 (conflict)", "x: ws_2 (fits)"]);
}

#[test]
fn given_isolated_worktree_when_an_unchecked_hidden_change_is_another_file_then_it_is_not_unknown() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), renamed_with_blind_addition);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["x: ws_2 (fits)"]);
}

#[test]
fn given_isolated_worktree_when_hidden_list_omits_conflicting_file_then_its_row_still_conflicts() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), truncated_hidden_conflict);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["z.txt: ws_2 (conflict)", "a.txt: ws_2 (fits)"]);
}

#[test]
fn given_capped_hidden_list_when_it_could_overlap_then_conflicts_are_looked_for_and_shown() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), capped_overlap_conflict);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    assert!(listed(&desk).contains(&"z.txt: ws_2 (conflict)".to_owned()));

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert!(desk.daemon.count(|request| matches!(request, Request::FindConflicts { .. })) > 0);
    assert_eq!(listed(&desk), ["z.txt: ws_2 (conflict)"]);
}

#[test]
fn given_capped_hidden_rename_when_the_conflict_names_it_then_the_row_is_unknown() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), capped_rename_conflict);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    assert!(listed(&desk).contains(&"x: ws_2 (unknown)".to_owned()));

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["x: ws_2 (unknown)"]);
}

#[test]
fn given_hidden_list_omits_row_when_conflict_is_unnamed_then_the_row_is_unknown() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), truncated_unnamed_conflict);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["z.txt: ws_2 (unknown)"]);
}

#[test]
fn given_capped_hidden_list_when_conflicts_cannot_be_checked_then_the_blind_note_is_shown() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), capped_blind_conflict);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    assert!(listed(&desk).contains(&"z.txt: ws_2 (unknown)".to_owned()));

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    let why = gaps(&desk);

    // Then
    assert_eq!(listed(&desk), ["z.txt: ws_2 (unknown)"]);
    assert!(why.contains(&"Nobody knows whether checkout conflicts: git took too long".to_owned()), "{why:?}");
}

#[test]
fn given_isolated_worktree_when_two_hidden_paths_match_then_its_conflict_is_listed_once() {
    // Given
    let mut desk = desk_with(selected("ws_2"), crowd(), renamed_with_two_hidden_paths);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);

    // Then
    assert_eq!(listed(&desk), ["y: ws_2 (conflict)"]);
    assert_eq!(conflict_pairs(&desk), [(WorkspaceId::new("ws_2"), WorkspaceId::new("ws_3"))]);
}

/// `check_out()` of the class picture.
const MEMBER: (f32, f32) = (366.0, 286.0);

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
    let note = Note { path: "src/order.py".into(), first: 9, last: 9, text: "Say why".into(), unverified: false };
    assert_eq!(notes(&desk, "ws_3"), [note]);
}

#[test]
fn given_changes_that_were_open_before_when_clicking_a_member_that_has_moved_since_then_a_note_is_at_its_new_place() {
    // Given
    let (mut desk, stamp) = with_tab(crowd());
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1);
    settle(&mut desk);
    desk.click(MouseButton::Left, MEMBER.0, MEMBER.1);
    settle(&mut desk);
    desk.does(ShowAllWorktrees);
    stamp.store(2, Ordering::SeqCst);
    desk.pass(130_000);
    settle(&mut desk);
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));

    // When
    desk.click(MouseButton::Left, MEMBER.0, MEMBER.1);
    settle(&mut desk);

    // Then
    shot(&mut desk.cx, desk.window.into(), "overlay-member-again");
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Say why");
    desk.press("enter", "enter");
    let note =
        Note { path: "src/order.py".into(), first: LATER, last: LATER, text: "Say why".into(), unverified: false };
    assert_eq!(notes(&desk, "ws_3"), [note]);
}

/// Something in `ws_3` is another one at each look, such as the number of its commits.
fn busy_checkout(request: &Request, looks: &AtomicU32, stamp: u32) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, workspace } if workspace.as_str() == "ws_3" => {
            let tree = json!({
                "head": "b", "branch": "checkout", "upstream": null, "ahead": looks.fetch_add(1, Ordering::SeqCst),
                "behind": 0, "operation": null, "files": [], "left_out": 0,
            });
            Some(Ok(Reply::WorkingTree(Box::new(serde_json::from_value(tree).unwrap()))))
        }
        _ => answer(request, stamp),
    }
}

#[rstest]
#[case::beside_a_line_that_is_gone(1, 9)]
#[case::below_the_end_of_the_file_as_it_was(2, LATER)]
fn given_line_that_was_jumped_to_when_the_list_comes_again_then_a_note_still_goes_there(
    #[case] stamp: u32,
    #[case] line: u32,
) {
    // Given
    let looked = Arc::new(AtomicU32::new(0));
    let own = looked.clone();
    let mut desk = desk_with(selected("ws_2"), crowd(), move |request| busy_checkout(request, &own, stamp));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1);
    settle(&mut desk);
    desk.click(MouseButton::Left, MEMBER.0, MEMBER.1);
    settle(&mut desk);
    let before = (looked.load(Ordering::SeqCst), looks(&desk));

    // When
    desk.pass(30_000);
    settle(&mut desk);

    // Then
    assert!(looked.load(Ordering::SeqCst) > before.0 && looks(&desk) > before.1, "{before:?}");
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Say why");
    desk.press("enter", "enter");
    let note = Note { path: "src/order.py".into(), first: line, last: line, text: "Say why".into(), unverified: false };
    assert_eq!(notes(&desk, "ws_3"), [note]);
}

/// Git takes too long for `ws_3` the first times.
fn blind_at_first(request: &Request, tries: &AtomicU32, blind: u32) -> Option<Result<Reply, Failure>> {
    match request {
        Request::FindConflicts { .. } if tries.fetch_add(1, Ordering::SeqCst) < blind => {
            let mut some = findings();
            some.clashes.clear();
            some.blind = serde_json::from_value(json!([{"workspace": "ws_3", "why": "git took too long"}])).unwrap();
            Some(Ok(Reply::Conflicts(some)))
        }
        _ => answer(request, 1),
    }
}

#[test]
fn given_isolated_worktree_when_another_is_blind_to_conflicts_then_the_note_is_kept() {
    // Given
    let tries = Arc::new(AtomicU32::new(0));
    let own = tries.clone();
    let mut desk = desk_with(selected("ws_2"), crowd(), move |request| blind_at_first(request, &own, u32::MAX));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    let why = gaps(&desk);

    // Then
    assert!(why.contains(&"Nobody knows whether checkout conflicts: git took too long".to_owned()), "{why:?}");
}

#[test]
fn given_worktree_that_could_not_be_read_for_conflicts_when_time_passes_then_it_is_looked_at_again() {
    // Given
    let tries = Arc::new(AtomicU32::new(0));
    let own = tries.clone();
    let mut desk = desk_with(selected("ws_2"), crowd(), move |request| blind_at_first(request, &own, 1));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    let (before, why) = (listed(&desk), gaps(&desk));

    // When
    (0..6).for_each(|_| desk.pass(130_000));
    settle(&mut desk);

    // Then
    assert!(before.contains(&"src/order.py: ws_2, ws_3, ws_5 (unknown)".to_owned()), "{before:?}");
    assert!(why.contains(&"Nobody knows whether checkout conflicts: git took too long".to_owned()), "{why:?}");
    assert_eq!(listed(&desk)[0], "src/order.py: ws_2, ws_3, ws_5 (conflict)");
    assert_eq!((gaps(&desk).len(), tries.load(Ordering::SeqCst)), (1, 2));
}

/// With findings of the watch that say nothing of a conflict.
fn watched(mode: &str) -> Value {
    let mut value = crowd();
    let mut calm = serde_json::to_value(findings()).unwrap();
    calm["clashes"] = json!([]);
    (value["radar"], value["conflicts"]) = (json!(mode), json!([calm]));
    value
}

#[test]
fn given_hidden_worktree_that_could_not_be_read_when_it_is_shown_again_then_it_is_looked_at_again() {
    // Given
    let is_blind = Arc::new(AtomicBool::new(true));
    let own = is_blind.clone();
    let mut desk = desk_with(selected("ws_2"), crowd(), move |request| {
        blind_at_first(request, &AtomicU32::new(0), u32::from(own.load(Ordering::SeqCst)))
    });
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    (0..3).for_each(|_| desk.pass(130_000));
    settle(&mut desk);
    let before = listed(&desk);

    // When
    is_blind.store(false, Ordering::SeqCst);
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    (0..12).for_each(|_| desk.pass(130_000));
    settle(&mut desk);

    // Then
    assert!(!before.iter().any(|file| file.contains("ws_3")), "{before:?}");
    assert_eq!(listed(&desk)[0], "src/order.py: ws_2, ws_3, ws_5 (conflict)");
}

/// Nobody can look for conflicts once `ws_3` has changed again.
fn without_later_findings(request: &Request, stamp: u32) -> Option<Result<Reply, Failure>> {
    match request {
        Request::FindConflicts { .. } if stamp > 1 => Some(Err(Failure::new(FailureKind::Unavailable, "no git"))),
        _ => answer(request, stamp),
    }
}

/// The first project says nothing before the gate is open, and has nothing to tell then.
fn late_about_the_first(request: &Request, gate: &Mutex<()>) -> Option<Result<Reply, Failure>> {
    match request {
        Request::DefaultBranch { project } if project.as_str() == "pr_1" => {
            drop(gate.lock());
            answer(request, 1)
        }
        Request::FindConflicts { project } if project.as_str() == "pr_1" => {
            let none = Findings { looked_at: Vec::new(), clashes: Vec::new(), ..findings() };
            Some(Ok(Reply::Conflicts(none)))
        }
        _ => answer(request, 1),
    }
}

#[rstest]
#[case::while_nobody_watches("off")]
#[case::while_the_daemon_watches("show")]
fn given_worktree_that_changes_again_when_nobody_can_say_whether_it_conflicts_then_only_its_files_are_unknown(
    #[case] mode: &str,
) {
    // Given
    let stamp = Arc::new(AtomicU32::new(1));
    let own = stamp.clone();
    let own = move |request: &Request| without_later_findings(request, own.load(Ordering::SeqCst));
    let mut desk = desk_with(selected("ws_2"), watched(mode), own);
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    let before = listed(&desk);

    // When
    stamp.store(2, Ordering::SeqCst);
    desk.pass(130_000);
    settle(&mut desk);

    // Then
    assert_eq!(before[..2], ["src/order.py: ws_2, ws_3, ws_5 (conflict)", "src/cart.py: ws_3, ws_6 (fits)"]);
    let shared: Vec<_> = listed(&desk).into_iter().filter(|line| line.ends_with(')')).collect();
    assert_eq!(shared, ["src/cart.py: ws_3, ws_6 (unknown)", "src/order.py: ws_2, ws_3, ws_5 (unknown)"]);
}

#[test]
fn given_question_about_one_project_when_going_to_another_then_its_answer_says_nothing_about_that_one() {
    // Given
    let mut value = crowd();
    (value["workspaces"][2]["project"], value["workspaces"][4]["project"]) = (json!("pr_2"), json!("pr_2"));
    let gate = Arc::new(Mutex::new(()));
    let own = gate.clone();
    let mut desk = desk_with(selected("ws_2"), value, move |request| late_about_the_first(request, &own));
    let select = |desk: &mut Desk, id| {
        desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new(id), cx));
        desk.cx.run_until_parked();
    };
    // Each worktree has the tab in front.
    select(&mut desk, "ws_3");
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    let closed = gate.lock().unwrap();
    select(&mut desk, "ws_2");
    desk.does(ShowAllWorktrees);
    desk.cx.run_until_parked();

    // When
    select(&mut desk, "ws_3");
    drop(closed);
    settle(&mut desk);
    desk.pass(130_000);
    settle(&mut desk);

    // Then
    assert_eq!(listed(&desk)[..2], ["src/cart.py: ws_3, ws_4 (unknown)", "src/order.py: ws_3, ws_5 (fits)"]);
}

#[test]
fn given_name_of_a_worktree_when_clicking_it_then_only_its_changes_are_shown_and_again_all() {
    // Given
    let (mut desk, _) = with_tab(crowd());

    // When
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    let alone = listed(&desk);
    shot(&mut desk.cx, desk.window.into(), "overlay-isolated");
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    let all = listed(&desk);

    // Then
    assert_eq!(alone, ["src/order.py: ws_2 (conflict)", "src/login.py: ws_2"]);
    assert_eq!(all.len(), 6);
}

#[test]
fn given_setting_to_show_classes_first_when_opening_all_changes_then_the_diagram_is_shown_and_the_switch_writes_it() {
    // Given
    let mut settings = Settings::default();
    settings.review.shows_classes = true;
    let value = chosen(settings, crowd());
    let mut desk = desk_with(selected("ws_2"), value, |request| answer(request, 1));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    let opens_in_classes = !drawn(&desk).is_empty();

    // When
    desk.click(MouseButton::Left, FILES.0, FILES.1);
    settle(&mut desk);
    let after_files =
        (desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes), listed(&desk).len());

    // Then
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1);
    settle(&mut desk);
    assert!(opens_in_classes);
    assert!(!after_files.0);
    assert_eq!(after_files.1, 6);
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
    assert!(!drawn(&desk).is_empty());
}

fn until_empty(request: &Request, empty: &AtomicBool) -> Option<Result<Reply, Failure>> {
    if empty.load(Ordering::SeqCst)
        && matches!(request, Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_2")
    {
        let none = ChangeSet::new(Comparison::Since("a".repeat(40)), Vec::new());
        return Some(Ok(Reply::ChangeSet(Box::new(none))));
    }
    answer(request, 1)
}

#[test]
fn given_settings_that_cannot_be_read_when_choosing_classes_in_all_changes_then_it_switches_locally() {
    // Given
    let mut value = chosen(Settings::default(), crowd());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut desk = desk_with(selected("ws_2"), value, |request| answer(request, 1));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    let before = trouble(&desk);

    // When
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1 + STRIP);
    settle(&mut desk);

    // Then
    assert!(!drawn(&desk).is_empty());
    assert_ne!(trouble(&desk), before);
    assert!(trouble(&desk).is_some_and(|why| why.contains("cannot be read")));
    assert!(!desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
}

#[test]
fn given_isolated_worktree_that_loses_all_its_changes_when_looked_at_again_then_all_are_shown() {
    // Given
    let empty = Arc::new(AtomicBool::new(false));
    let own = empty.clone();
    let mut desk = desk_with(selected("ws_2"), crowd(), move |request| until_empty(request, &own));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    desk.click(MouseButton::Left, SECOND_CHIP.0, SECOND_CHIP.1);
    let alone = listed(&desk);
    empty.store(true, Ordering::SeqCst);

    // When
    desk.pass(130_000);
    settle(&mut desk);

    // Then
    assert_eq!(alone, ["src/order.py: ws_2 (conflict)", "src/login.py: ws_2"]);
    assert!(listed(&desk).iter().any(|line| line.contains("ws_1")), "{:?}", listed(&desk));
}

#[test]
fn given_worktree_renamed_while_the_tab_is_hidden_when_it_returns_then_the_diagram_has_the_new_name() {
    // Given
    let mut renamed = crowd();
    let at = renamed["workspaces"].as_array().unwrap().iter().position(|own| own["id"] == "ws_2").unwrap();
    renamed["workspaces"][at]["name"] = json!("sign-in");
    let (mut desk, _) = with_tab(crowd());
    desk.click(MouseButton::Left, CLASSES.0, CLASSES.1);
    settle(&mut desk);
    let before = drawn(&desk);
    desk.does(ShowAgents);

    // When
    desk.learns(renamed);
    desk.does(ShowAllWorktrees);

    // Then
    assert_eq!(before[0], "Order: fix-login, checkout, receipts, refunds");
    assert_eq!(drawn(&desk)[0], "Order: sign-in, checkout, receipts, refunds");
}

#[test]
fn given_isolated_worktree_removed_while_the_tab_is_hidden_when_it_returns_then_all_remaining_are_shown() {
    // Given
    let value = crowd();
    let mut reduced = value.clone();
    reduced["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != "ws_1");
    reduced["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != "ws_3");
    reduced["workspaces"].as_array_mut().unwrap().retain(|workspace| workspace["id"] != "ws_4");
    let mut desk = desk_with(selected("ws_2"), value, |request| answer(request, 1));
    desk.does(ShowAllWorktrees);
    settle(&mut desk);
    desk.click(MouseButton::Left, THIRD_CHIP.0, THIRD_CHIP.1);
    let alone = listed(&desk);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.cx.run_until_parked();
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_5"), cx));
    desk.cx.run_until_parked();

    // When
    desk.learns(reduced);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_2"), cx));
    desk.cx.run_until_parked();
    desk.does(ShowAllWorktrees);
    let reopened = listed(&desk);
    desk.pass(130_000);
    settle(&mut desk);

    // Then
    assert!(!alone.is_empty() && alone.iter().all(|line| line.contains("ws_3")), "{alone:?}");
    assert!(reopened.iter().any(|line| line.contains("ws_2")), "{reopened:?}");
    assert!(reopened.iter().all(|line| !line.contains("ws_3")), "{reopened:?}");
    let shown = listed(&desk);
    assert!(shown.iter().any(|line| line.contains("ws_2")), "{shown:?}");
    assert!(shown.iter().all(|line| !line.contains("ws_3")), "{shown:?}");
}

#[test]
fn given_all_changes_when_the_setting_changes_then_the_open_tab_follows_it() {
    // Given
    let (mut desk, _) = with_tab(crowd());
    let before = drawn(&desk);

    // When
    desk.store.update(&mut desk.cx, |store, cx| {
        store.change_settings(|settings| settings.review.shows_classes = true, cx);
    });
    settle(&mut desk);

    // Then
    assert!(before.is_empty());
    assert!(!drawn(&desk).is_empty());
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
