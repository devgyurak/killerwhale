//! The diagram of changed classes, in a window with a daemon that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point, px};
use kw_app::api::{Failure, FailureKind, Look, Reply, Request};
use kw_core::classes::{
    Amount, Change, Class, ClassAnswer, ClassChange, ClassChanges, ClassKind, ClassName, ClassQuery, ClassReport,
    Doubt, Member, MemberChange, MemberKind, Place, Relation, RelationChange, RelationKind, Unresolved, Visibility,
};
use kw_core::git::ChangeKind;
use kw_core::settings::Settings;
use kw_core::source_control::{Area, ChangeSet, ChangedFile, Comparison, Content, Versions, WorkingTree};
use kw_core::ui::ReviewStyle;
use kw_gui::shell::{ReviewBranch, ReviewChanges};
use rstest::rstest;
use serde_json::json;
use support::desk::{Desk, busy, chosen, desk_with, selected};
use support::shot;

const EARLY_FILE: &str = "src/shop/aaa.py";
const FILE: &str = "src/shop/order.py";
const LATER_FILE: &str = "src/shop/later.py";

fn place(line: u32) -> Place {
    Place { path: FILE.into(), first: line, last: line }
}

fn member(name: &str, of: &str, is_method: bool, change: Change, line: u32) -> MemberChange {
    let member = Member {
        name: name.into(),
        kind: if is_method { MemberKind::Method } else { MemberKind::Field },
        of: Some(of.into()),
        parameters: is_method.then(Vec::new),
        from: None,
        visibility: Visibility::Public,
        is_static: false,
        is_abstract: false,
        places: vec![place(line)],
        text: 1,
    };
    MemberChange { member, change, before: None }
}

fn class(name: &str, kind: ClassKind, change: Change, members: Vec<MemberChange>) -> ClassChange {
    let class = Class {
        id: format!("shop.order/{name}"),
        name: name.into(),
        space: "shop.order".into(),
        kind,
        places: vec![place(3)],
        members: vec![],
        outside: vec![],
        outline: 1,
    };
    ClassChange { class, change, origin: None, moved_from: None, members, has_other_outline: false }
}

fn relation(from: &str, kind: RelationKind, to: &str, amount: Option<Amount>, change: Change) -> RelationChange {
    let id = |name: &str| format!("shop.order/{name}");
    RelationChange { relation: Relation { from: id(from), to: id(to), kind, amount, members: vec![] }, change }
}

fn report() -> ClassReport {
    use Change::{Added, Changed, Removed, Same};
    use RelationKind::{Extends, Holds, Implements, Uses};
    let classes = vec![
        class(
            "Order",
            ClassKind::Class,
            Changed,
            vec![
                member("id", "OrderId", false, Same, 4),
                member("lines", "list[OrderLine]", false, Added, 6),
                member("total", "Money", false, Removed, 5),
                member("pay", "Receipt", true, Changed, 8),
                member("cancel", "None", true, Same, 12),
            ],
        ),
        class("OrderLine", ClassKind::Record, Added, vec![member("price", "Money", false, Added, 20)]),
        class("Gateway", ClassKind::Interface, Same, vec![]),
        class("StripeGateway", ClassKind::Class, Changed, vec![member("charge", "Receipt", true, Changed, 30)]),
        class("PaperGateway", ClassKind::Class, Removed, vec![member("charge", "Receipt", true, Removed, 40)]),
        class("BaseEntity", ClassKind::AbstractClass, Same, vec![]),
        class("OrderService", ClassKind::Class, Same, vec![]),
        class("Receipt", ClassKind::Class, Same, vec![]),
    ];
    let relations = vec![
        relation("Order", Extends, "BaseEntity", None, Same),
        relation("Order", Holds, "OrderLine", Some(Amount::Many), Added),
        relation("StripeGateway", Implements, "Gateway", None, Same),
        relation("PaperGateway", Implements, "Gateway", None, Removed),
        relation("OrderService", Holds, "Gateway", Some(Amount::One), Same),
        relation("OrderService", Holds, "Order", Some(Amount::Many), Same),
        relation("Order", Uses, "Receipt", None, Changed),
    ];
    let unresolved =
        vec![Unresolved { class: "shop.order/Order".into(), name: "Money".into(), doubt: Doubt::Ambiguous }];
    ClassReport {
        changes: ClassChanges { classes, relations, unresolved, ..ClassChanges::default() },
        ..ClassReport::default()
    }
}

/// More classes than a window has room for, in both directions.
fn crowd() -> ClassReport {
    let mut report = report();
    let name = |row: usize, at: usize| format!("Part{row}{at}");
    let all = || (0..7).flat_map(|row| (0..5).map(move |at| (row, at)));
    report.changes.classes.extend(all().map(|(row, at)| class(&name(row, at), ClassKind::Class, Change::Same, vec![])));
    let below = all().filter(|(row, _)| *row > 0);
    let extends =
        below.map(|(row, at)| relation(&name(row, at), RelationKind::Extends, &name(row - 1, at), None, Change::Same));
    report.changes.relations.extend(extends);
    report
}

/// Nothing changed around it.
fn nearby() -> ClassReport {
    let classes = vec![
        class("BaseEntity", ClassKind::AbstractClass, Change::Same, vec![member("id", "int", false, Change::Same, 1)]),
        class("Customer", ClassKind::Class, Change::Same, vec![]),
    ];
    let relations = vec![relation("Customer", RelationKind::Extends, "BaseEntity", None, Change::Same)];
    ClassReport { changes: ClassChanges { classes, relations, ..ClassChanges::default() }, ..ClassReport::default() }
}

fn text(first: &str) -> Content {
    Content::Text((0..60).map(|line| if line == 5 { format!("{first}\n") } else { format!("line {line}\n") }).collect())
}

/// What the daemon says of a workspace with these classes. `stamp` is another one when the file has changed.
fn answering(
    report: ClassReport,
    stamp: u64,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    let file = ChangedFile {
        path: FILE.into(),
        original: None,
        area: Area::Changes,
        kind: ChangeKind::Modified,
        conflict: None,
        submodule: None,
        lines: None,
        stamp,
        on_disk: 0,
    };
    let tree = WorkingTree { head: Some("a".repeat(40)), files: vec![file], ..WorkingTree::default() };
    move |request| {
        let Request::Look { look, .. } = request else { return None };
        let answer = |report: &ClassReport| Reply::Classes(ClassAnswer::Report(Box::new(report.clone())));
        Some(Ok(match look {
            Look::Changes => Reply::WorkingTree(Box::new(tree.clone())),
            Look::Versions { .. } => {
                Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))
            }
            Look::Classes { query: ClassQuery::Changes(_) } => answer(&report),
            Look::Classes { query: ClassQuery::Around(_) } => answer(&nearby()),
            Look::Classes { query: ClassQuery::Names } => {
                let name = |name: &str| ClassName {
                    id: format!("shop.order/{name}"),
                    name: name.into(),
                    space: "shop.order".into(),
                    kind: ClassKind::Class,
                };
                Reply::Classes(ClassAnswer::Names(["Customer", "BaseEntity", "Basket"].map(name).to_vec()))
            }
            _ => return None,
        }))
    }
}

fn changed(path: &str) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        original: None,
        area: Area::Changes,
        kind: ChangeKind::Modified,
        conflict: None,
        submodule: None,
        lines: None,
        stamp: 1,
        on_disk: 0,
    }
}

fn delayed_branch(
    request: &Request,
    told: &Mutex<mpsc::Receiver<()>>,
    report: &ClassReport,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Since { .. }, .. } => {
            told.lock().unwrap().recv().unwrap();
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), vec![changed(FILE)]);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn later_branch(
    request: &Request,
    calls: &AtomicU32,
    told: &Mutex<mpsc::Receiver<()>>,
    report: &ClassReport,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Since { .. }, .. } => {
            let is_first = calls.fetch_add(1, Ordering::SeqCst) == 0;
            if !is_first {
                told.lock().unwrap().recv().unwrap();
            }
            let files = if is_first { vec![changed(FILE)] } else { vec![changed(FILE), changed(LATER_FILE)] };
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::ChangeAt { path, .. }, .. } => {
            let files = vec![changed(&path.to_string_lossy())];
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn retry_branch(
    request: &Request,
    calls: &AtomicU32,
    told: &Mutex<mpsc::Receiver<()>>,
    report: &ClassReport,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Since { .. }, .. } => {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            if call == 1 {
                told.lock().unwrap().recv().unwrap();
            }
            let files = if call >= 2 { vec![changed(FILE), changed(LATER_FILE)] } else { vec![changed(FILE)] };
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::ChangeAt { path, .. }, .. } => {
            let files: Vec<_> = (path == Path::new(LATER_FILE)).then(|| changed(LATER_FILE)).into_iter().collect();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn refresh_branch(
    request: &Request,
    calls: &AtomicU32,
    told: &Mutex<mpsc::Receiver<()>>,
    report: &ClassReport,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Since { .. }, .. } => {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            if call > 0 {
                told.lock().unwrap().recv().unwrap();
            }
            let files = if call == 0 {
                vec![changed(FILE)]
            } else {
                let mut files = vec![changed(EARLY_FILE)];
                files.extend((0..60).map(|at| changed(&format!("src/shop/dummy{at}.py"))));
                files.push(changed(LATER_FILE));
                files.push(changed(FILE));
                files
            };
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn plain_branch(request: &Request, report: &ClassReport, missing: bool) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Since { .. }, .. } => {
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), vec![changed(FILE)]);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::ChangeAt { path, .. }, .. } => {
            let files = if missing { Vec::new() } else { vec![changed(&path.to_string_lossy())] };
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        Request::Look { look: Look::ChangeAtMany { paths, .. }, .. } => {
            let files = if missing {
                Vec::new()
            } else {
                paths
                    .iter()
                    .map(|path| {
                        let mut file = changed(&path.to_string_lossy());
                        file.stamp = 2;
                        file
                    })
                    .collect()
            };
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            let versions = if missing {
                Versions { before: Content::Missing, after: Content::Missing }
            } else {
                Versions { before: text("total: Money"), after: text("lines: list") }
            };
            Some(Ok(Reply::Versions(Box::new(versions))))
        }
        _ => None,
    }
}

fn capped_uncommitted(request: &Request, report: &ClassReport) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => {
            let tree = WorkingTree { head: Some("a".repeat(40)), files: vec![changed(FILE)], ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        Request::Look { look: Look::ChangesAt { path }, .. } if path == Path::new(EARLY_FILE) => {
            let tree =
                WorkingTree { head: Some("a".repeat(40)), files: vec![changed(EARLY_FILE)], ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn first_delayed_uncommitted(request: &Request, report: &ClassReport) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::ChangesAt { path }, .. } if path == Path::new(EARLY_FILE) => {
            let tree =
                WorkingTree { head: Some("a".repeat(40)), files: vec![changed(EARLY_FILE)], ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn delayed_change_branch(
    request: &Request,
    told: &Mutex<mpsc::Receiver<()>>,
    report: &ClassReport,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Since { .. }, .. } => {
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), vec![changed(FILE)]);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::ChangeAt { path, .. }, .. } => {
            told.lock().unwrap().recv().unwrap();
            let files = vec![changed(&path.to_string_lossy())];
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn staged_then_unstaged(
    request: &Request,
    staged: &AtomicBool,
    report: &ClassReport,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => {
            let tree = WorkingTree { head: Some("a".repeat(40)), files: vec![changed(FILE)], ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        Request::Look { look: Look::ChangesAt { path }, .. } if path == Path::new(EARLY_FILE) => {
            let mut file = changed(EARLY_FILE);
            if staged.load(Ordering::SeqCst) {
                file.area = Area::Staged;
            }
            let tree = WorkingTree { head: Some("a".repeat(40)), files: vec![file], ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        Request::Look { look: Look::ChangesAtMany { paths }, .. } => {
            let files: Vec<_> = paths
                .iter()
                .map(|path| {
                    let mut file = changed(&path.to_string_lossy());
                    if staged.load(Ordering::SeqCst) {
                        file.area = Area::Staged;
                    }
                    file
                })
                .collect();
            let tree = WorkingTree { head: Some("a".repeat(40)), files, ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn blocking_branch(
    request: &Request,
    told: &Mutex<mpsc::Receiver<()>>,
    report: &ClassReport,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Since { .. }, .. } => {
            told.lock().unwrap().recv().unwrap();
            let mut files = vec![changed(EARLY_FILE)];
            files.extend((0..60).map(|at| changed(&format!("src/shop/dummy{at}.py"))));
            files.push(changed(LATER_FILE));
            files.push(changed(FILE));
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report.clone())))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn failed_direct_branch(request: &Request, calls: &AtomicU32) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Since { .. }, .. } => {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let files = if call == 0 {
                vec![changed("src/shop/zzz.py")]
            } else {
                let mut files = vec![changed(EARLY_FILE)];
                files.extend((0..80).map(|at| changed(&format!("src/shop/dummy{at}.py"))));
                files.push(changed("src/shop/zzz.py"));
                files
            };
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::ChangeAt { .. }, .. } => {
            Some(Err(Failure::new(FailureKind::Invalid, "unreadable request")))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

fn report_at(path: &str) -> ClassReport {
    let mut report = report();
    for class in &mut report.changes.classes {
        for member in &mut class.members {
            for place in &mut member.member.places {
                place.path = path.into();
            }
        }
    }
    report
}

fn is_later_file(request: &Request) -> bool {
    matches!(request, Request::Look { look: Look::Versions { path, .. }, .. } if path == Path::new(LATER_FILE))
}

fn is_early_file(request: &Request) -> bool {
    matches!(request, Request::Look { look: Look::Versions { path, .. }, .. } if path == Path::new(EARLY_FILE))
}

fn is_early_change(request: &Request) -> bool {
    matches!(request, Request::Look { look: Look::ChangeAt { path, .. }, .. } if path == Path::new(EARLY_FILE))
}

fn is_early_changes_at(request: &Request) -> bool {
    matches!(request, Request::Look { look: Look::ChangesAt { path }, .. } if path == Path::new(EARLY_FILE))
}

fn is_early_unstaged(request: &Request) -> bool {
    matches!(
        request,
        Request::Look { look: Look::Versions { path, comparison: Comparison::Unstaged, .. }, .. }
            if path == Path::new(EARLY_FILE)
    )
}

fn versions(desk: &Desk, wanted: &str) -> usize {
    let requests = desk.daemon.requests.lock().unwrap();
    requests
        .iter()
        .filter(|request| {
            matches!(request, Request::Look { look: Look::Versions { path, .. }, .. } if path == Path::new(wanted))
        })
        .count()
}

fn window(report: ClassReport) -> Desk {
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), answering(report, 1));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    desk
}

fn asked(desk: &mut Desk, wanted: impl Fn(&ClassQuery) -> bool) {
    desk.asked(
        "the classes",
        |request| matches!(request, Request::Look { look: Look::Classes { query }, .. } if wanted(query)),
    );
    desk.settle();
    desk.settle();
}

fn click(desk: &mut Desk, x: f32, y: f32) {
    let window = desk.window.into();
    desk.cx
        .update_window(window, |_, window, cx| {
            let (position, button, modifiers) = (point(px(x), px(y)), MouseButton::Left, Modifiers::default());
            let down = MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
            let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        })
        .unwrap();
    desk.cx.run_until_parked();
}

#[test]
fn given_changes_line_by_line_when_using_the_class_diagram_command_then_the_diagram_is_asked_for() {
    // Given
    let mut desk = desk_with(selected("ws_2"), busy(), |request| {
        matches!(request, Request::Look { look: Look::Changes, .. }).then(|| Ok(Reply::WorkingTree(Box::default())))
    });
    desk.opened("se_1");

    // When
    desk.press("cmd-alt-c", "ctrl-alt-c");

    // Then
    desk.asked("the classes", |request| matches!(request, Request::Look { look: Look::Classes { .. }, .. }));
    assert_eq!(desk.tabs(), ["review", "se_1", "se_2"]);
}

#[test]
fn given_unreadable_settings_when_using_the_class_diagram_command_then_the_diagram_is_shown_locally() {
    // Given
    let mut value = chosen(Settings::default(), busy());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut desk = desk_with(selected("ws_2"), value, answering(report(), 1));
    desk.opened("se_1");

    // When
    desk.press("cmd-alt-c", "ctrl-alt-c");
    desk.settle();

    // Then
    assert!(desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
    assert!(!desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
}

#[test]
fn given_lines_preview_when_choosing_classes_with_unreadable_settings_then_it_switches_locally() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let mut value = chosen(settings, busy());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut desk = desk_with(selected("ws_2"), value, answering(report(), 1));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    let before = view.read_with(&desk.cx, |view, _| view.shows_classes());

    // When
    view.update(&mut desk.cx, |view, cx| view.choose_classes(true, cx));
    desk.cx.run_until_parked();

    // Then
    assert!(!before);
    assert!(view.read_with(&desk.cx, |view, _| view.shows_classes()));
    let why = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string));
    assert!(why.as_deref().is_some_and(|why| why.contains("cannot be read")), "{why:?}");
}

#[test]
fn given_local_diagram_when_choosing_lines_with_unreadable_settings_then_it_switches_locally() {
    // Given
    let mut value = chosen(Settings::default(), busy());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut desk = desk_with(selected("ws_2"), value, answering(report(), 1));
    desk.opened("se_1");
    desk.press("cmd-alt-c", "ctrl-alt-c");
    desk.settle();
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();

    // When
    view.update(&mut desk.cx, |view, cx| view.choose_classes(false, cx));
    desk.cx.run_until_parked();

    // Then
    assert!(!desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
    assert!(!desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
}

#[test]
fn given_local_diagram_when_settings_are_repaired_and_wrap_changes_then_classes_are_not_saved() {
    // Given
    let mut value = chosen(Settings::default(), busy());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut repaired = value.clone();
    repaired["settings"]["is_readable"] = json!(true);
    repaired["settings"]["problems"] = json!([]);
    let mut desk = desk_with(selected("ws_2"), value, answering(report(), 1));
    desk.opened("se_1");
    desk.press("cmd-alt-c", "ctrl-alt-c");
    desk.settle();

    // When
    desk.learns(repaired);
    desk.settle();
    desk.does(kw_gui::review::ToggleWrap);
    desk.settle();

    // Then
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.review.wraps));
    assert!(!desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
    assert!(desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
}

#[test]
fn given_changed_classes_when_reviewing_class_by_class_then_a_diagram_is_drawn() {
    // Given
    let mut desk = window(report());

    // When
    let picture = shot(&mut desk.cx, desk.window.into(), "classes");

    // Then
    assert!(picture.pixels().collect::<std::collections::HashSet<_>>().len() > 50);
}

/// Where things of `report` are drawn.
const REMOVED_MEMBER: (f32, f32) = (430.0, 309.0);
const LINKS_OF_BASE: (f32, f32) = (499.0, 162.0);
const FIND: (f32, f32) = (1130.0, 78.0);

fn shows_classes(desk: &Desk) -> bool {
    desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes)
}

fn around(desk: &Desk) -> Vec<Vec<String>> {
    let requests = desk.daemon.requests.lock().unwrap();
    let ids = requests.iter().filter_map(|request| match request {
        Request::Look { look: Look::Classes { query: ClassQuery::Around(ids) }, .. } => Some(ids.clone()),
        _ => None,
    });
    ids.collect()
}

#[test]
fn given_diagram_when_clicking_a_member_then_its_lines_are_shown_and_the_setting_stays() {
    // Given
    let mut desk = window(report());

    // When
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    desk.asked("the file", |request| matches!(request, Request::Look { look: Look::Versions { .. }, .. }));
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "classes-lines");

    // Then
    assert!(shows_classes(&desk));
    assert!(!desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
}

#[test]
fn given_delayed_file_list_when_clicking_a_class_member_then_its_lines_open_when_the_list_arrives() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report();
    let own = report.clone();
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let mut desk =
        desk_with(selected("ws_2"), chosen(settings, busy()), move |request| delayed_branch(request, &told, &own));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));

    // When
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    let preview = desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx));
    tell.send(()).unwrap();
    desk.asked("the file", |request| matches!(request, Request::Look { look: Look::Versions { .. }, .. }));
    desk.settle();

    // Then
    assert!(!preview);
    assert!(shows_classes(&desk));
}

#[test]
fn given_outdated_list_when_a_member_is_chosen_then_the_queued_refresh_keeps_it_open() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(LATER_FILE);
    let own = report.clone();
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let calls = Arc::new(AtomicU32::new(0));
    let own_calls = calls.clone();
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), move |request| {
        retry_branch(request, &own_calls, &told, &own)
    });
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();

    // When
    view.update(&mut desk.cx, |view, cx| view.go_to("old-a".into(), Some(1), false, cx));
    desk.cx.run_until_parked();
    view.update(&mut desk.cx, |view, cx| view.go_to("old-b".into(), Some(1), false, cx));
    view.update(&mut desk.cx, |view, cx| view.choose_classes(true, cx));
    desk.cx.run_until_parked();
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    tell.send(()).unwrap();
    desk.asked("the later file", is_later_file);
    desk.settle();

    // Then
    assert!(versions(&desk, LATER_FILE) > 0);
}

#[test]
fn given_member_beyond_file_list_when_clicked_then_its_lines_are_requested_directly() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let (_tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let calls = Arc::new(AtomicU32::new(0));
    let own_calls = calls.clone();
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), move |request| {
        later_branch(request, &own_calls, &told, &own)
    });
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));

    // When
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    desk.asked("the earlier file", is_early_file);
    desk.settle();

    // Then
    assert!(versions(&desk, EARLY_FILE) > 0);
    assert!(!desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
}

#[test]
fn given_uncommitted_member_beyond_file_list_when_clicked_then_path_lookup_opens_it() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let mut desk =
        desk_with(selected("ws_2"), chosen(settings, busy()), move |request| capped_uncommitted(request, &own));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));

    // When
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    desk.asked("the earlier file", is_early_file);
    desk.settle();

    // Then
    assert!(versions(&desk, EARLY_FILE) > 0);
    assert!(!desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
}

#[test]
fn given_stale_class_destination_when_clicked_then_the_diagram_stays_with_an_error() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let mut desk =
        desk_with(selected("ws_2"), chosen(settings, busy()), move |request| plain_branch(request, &own, true));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));

    // When
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    desk.asked("the check", is_early_change);
    desk.settle();

    // Then
    assert!(desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    assert_eq!(
        view.read_with(&desk.cx, |review, _| review.open_error().map(str::to_owned)),
        Some("The file could not be read".to_owned())
    );
}

#[test]
fn given_file_opened_in_lines_when_a_later_jump_fails_then_lines_stay_with_an_error() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let mut desk =
        desk_with(selected("ws_2"), chosen(settings, busy()), move |request| plain_branch(request, &own, true));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    view.update(&mut desk.cx, |view, cx| {
        view.show_lines(cx);
        view.show((Area::Changes, FILE.into()), cx);
    });
    desk.settle();
    assert!(!desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));

    // When
    view.update(&mut desk.cx, |view, cx| view.go_to(EARLY_FILE.into(), Some(1), false, cx));
    desk.asked("the check", is_early_change);
    desk.settle();

    // Then
    assert!(!desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    assert_eq!(
        view.read_with(&desk.cx, |review, _| review.open_error().map(str::to_owned)),
        Some("The file could not be read".to_owned())
    );
}

#[test]
fn given_pinned_file_when_the_list_refreshes_then_its_lines_are_read_again() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let mut desk =
        desk_with(selected("ws_2"), chosen(settings, busy()), move |request| plain_branch(request, &own, false));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    desk.asked("the direct file", is_early_file);
    desk.settle();
    let before = versions(&desk, EARLY_FILE);

    // When
    view.update(&mut desk.cx, |view, cx| view.go_to(FILE.into(), Some(1), false, cx));
    desk.settle();

    // Then
    assert!(versions(&desk, EARLY_FILE) > before);
}

#[test]
fn given_failed_direct_lookup_when_the_list_brings_the_file_then_the_pending_jump_stays() {
    // Given
    let calls = Arc::new(AtomicU32::new(0));
    let own_calls = calls.clone();
    let mut desk = desk_with(selected("ws_2"), busy(), move |request| failed_direct_branch(request, &own_calls));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    desk.asked("the first list", |request| matches!(request, Request::Look { look: Look::Since { .. }, .. }));
    desk.pass(200);
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();

    // When
    view.update(&mut desk.cx, |view, cx| view.go_to(EARLY_FILE.into(), Some(1), false, cx));

    // Then
    desk.pass_until_up_to("the early lines", 1_800, |desk| versions(desk, EARLY_FILE) > 0);
}

#[test]
fn given_uncommitted_member_before_first_list_when_list_omits_it_then_path_lookup_opens_it() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let mut desk =
        desk_with(selected("ws_2"), chosen(settings, busy()), move |request| first_delayed_uncommitted(request, &own));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();

    // When
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    let tree =
        Arc::new(WorkingTree { head: Some("a".repeat(40)), files: vec![changed(FILE)], ..WorkingTree::default() });
    view.update(&mut desk.cx, |view, cx| view.follow(&tree, cx));
    desk.asked("the path lookup", is_early_changes_at);
    desk.asked("the earlier file", is_early_file);
    desk.settle();

    // Then
    assert!(versions(&desk, EARLY_FILE) > 0);
}

/// A file beyond the cap is found by its path, and reading it again fails as soon as the test lets it.
fn failed_refresh_of_pinned(
    request: &Request,
    told: &Mutex<mpsc::Receiver<()>>,
    report: &ClassReport,
) -> Option<Result<Reply, Failure>> {
    if !matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. }) {
        return capped_uncommitted(request, report);
    }
    let _ = told.lock().unwrap().recv();
    Some(Err(Failure::new(FailureKind::Unavailable, "git was busy")))
}

#[rstest]
#[case::still_beyond_the_cap(&[FILE], Some("git was busy"))]
#[case::listed_meanwhile(&[FILE, EARLY_FILE], None)]
fn given_pinned_file_when_reading_it_again_fails_then_only_a_file_that_is_not_listed_is_called_old(
    #[case] listed: &[&str],
    #[case] expected: Option<&str>,
) {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), move |request| {
        failed_refresh_of_pinned(request, &told, &own)
    });
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    desk.asked("the pinned file", is_early_file);
    view.update(&mut desk.cx, |view, cx| view.poll_pinned(cx));
    desk.asked("the pinned file again", |request| {
        matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })
    });

    // When
    let files = listed.iter().map(|path| changed(path)).collect();
    let tree = Arc::new(WorkingTree { head: Some("a".repeat(40)), files, ..WorkingTree::default() });
    view.update(&mut desk.cx, |view, cx| view.follow(&tree, cx));
    tell.send(()).unwrap();
    desk.settle();

    // Then
    assert_eq!(view.read_with(&desk.cx, |view, _| view.pinned_error().map(str::to_owned)).as_deref(), expected);
}

#[test]
fn given_late_change_lookup_when_classes_are_chosen_then_the_choice_survives() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), move |request| {
        delayed_change_branch(request, &told, &own)
    });
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();

    // When
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    desk.asked("the pending lookup", is_early_change);
    view.update(&mut desk.cx, |view, cx| view.choose_classes(true, cx));
    tell.send(()).unwrap();
    desk.settle();

    // Then
    assert!(desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
}

#[test]
fn given_pinned_uncommitted_file_when_it_becomes_unstaged_then_its_row_and_lines_update() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let staged = Arc::new(AtomicBool::new(true));
    let own_staged = staged.clone();
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), move |request| {
        staged_then_unstaged(request, &own_staged, &own)
    });
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    desk.asked("the pinned file", is_early_file);
    desk.settle();
    staged.store(false, Ordering::SeqCst);

    // When
    let tree =
        Arc::new(WorkingTree { head: Some("a".repeat(40)), files: vec![changed(FILE)], ..WorkingTree::default() });
    view.update(&mut desk.cx, |view, cx| view.follow(&tree, cx));
    desk.asked("the unstaged lines", is_early_unstaged);
    desk.settle();

    // Then
    assert!(desk.daemon.count(is_early_unstaged) > 0);
}

#[test]
fn given_pending_member_when_a_file_is_chosen_then_the_reply_does_not_jump_back() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let own = report.clone();
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let mut desk =
        desk_with(selected("ws_2"), chosen(settings, busy()), move |request| blocking_branch(request, &told, &own));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();

    // When
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    view.update(&mut desk.cx, |view, cx| view.show((Area::Changes, FILE.into()), cx));
    tell.send(()).unwrap();
    desk.settle();

    // Then
    assert_eq!(versions(&desk, EARLY_FILE), 0);
}

#[test]
fn given_pending_file_when_a_member_is_chosen_then_the_reply_does_not_jump_back() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(FILE);
    let own = report.clone();
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let calls = Arc::new(AtomicU32::new(0));
    let own_calls = calls.clone();
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), move |request| {
        refresh_branch(request, &own_calls, &told, &own)
    });
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewBranch), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();

    // When
    view.update(&mut desk.cx, |view, cx| view.go_to("old-a".into(), Some(1), false, cx));
    desk.cx.run_until_parked();
    view.update(&mut desk.cx, |view, cx| view.show((Area::Changes, EARLY_FILE.into()), cx));
    view.update(&mut desk.cx, |view, cx| view.choose_classes(true, cx));
    desk.cx.run_until_parked();
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    tell.send(()).unwrap();
    desk.settle();

    // Then
    assert_eq!(versions(&desk, EARLY_FILE), 0);
}

#[test]
fn given_uncommitted_review_when_a_member_lookup_fails_then_the_pending_jump_is_cleared() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), answering(report_at(LATER_FILE), 1));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();

    // When
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    let old = Arc::new(WorkingTree { head: Some("a".repeat(40)), files: Vec::new(), ..WorkingTree::default() });
    view.update(&mut desk.cx, |view, cx| view.follow(&old, cx));
    desk.cx.run_until_parked();
    let new = Arc::new(WorkingTree {
        head: Some("a".repeat(40)),
        files: vec![changed(LATER_FILE)],
        ..WorkingTree::default()
    });
    view.update(&mut desk.cx, |view, cx| view.follow(&new, cx));
    desk.settle();

    // Then
    assert_eq!(versions(&desk, LATER_FILE), 0);
}

/// A capped list with the file only as staged. Its lines come when told, and nothing is known about paths beyond the cap.
fn capped_staged(request: &Request, told: &Mutex<mpsc::Receiver<()>>) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::Changes, .. } => {
            let files = vec![ChangedFile { area: Area::Staged, ..changed(FILE) }];
            let head = Some("a".repeat(40));
            Some(Ok(Reply::WorkingTree(Box::new(WorkingTree { head, files, left_out: 5, ..WorkingTree::default() }))))
        }
        Request::Look { look: Look::ChangesAt { .. }, .. } => {
            Some(Err(Failure::new(FailureKind::Invalid, "restart the daemon")))
        }
        Request::Look { look: Look::Classes { query: ClassQuery::Changes(_) }, .. } => {
            Some(Ok(Reply::Classes(ClassAnswer::Report(Box::new(report())))))
        }
        Request::Look { look: Look::Versions { .. }, .. } => {
            told.lock().unwrap().recv().unwrap();
            Some(Ok(Reply::Versions(Box::new(Versions { before: text("total: Money"), after: text("lines: list") }))))
        }
        _ => None,
    }
}

#[test]
fn given_member_of_a_staged_file_in_a_capped_list_when_the_lookup_fails_then_its_line_is_still_reached() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), move |request| capped_staged(request, &told));
    desk.opened("se_1");
    desk.does(ReviewChanges);
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    let failed = |desk: &Desk| view.read_with(&desk.cx, |review, _| review.open_error() == Some("restart the daemon"));
    desk.pass_until("the failed lookup", failed);

    // When
    tell.send(()).unwrap();
    desk.settle();

    // Then
    let place = view.read_with(&desk.cx, |review, _| review.place().map(|(path, row)| (path.to_owned(), row)));
    assert_eq!(place, Some((FILE.into(), 2)));
}

#[test]
fn given_staged_row_of_a_capped_list_when_going_to_its_file_then_a_newer_edit_is_looked_for() {
    // Given
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let mut desk = desk_with(selected("ws_2"), busy(), move |request| capped_staged(request, &told));
    tell.send(()).unwrap();
    desk.opened("se_1");
    desk.does(ReviewChanges);
    desk.settle();
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();

    // When
    view.update(&mut desk.cx, |view, cx| view.go_to(FILE.into(), Some(1), false, cx));
    desk.settle();

    // Then
    assert!(desk.daemon.asked(|request| matches!(request, Request::Look { look: Look::ChangesAt { .. }, .. })));
}

#[test]
fn given_jump_that_failed_when_choosing_the_classes_that_are_shown_then_the_reason_goes_at_once() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let report = report_at(EARLY_FILE);
    let mut desk =
        desk_with(selected("ws_2"), chosen(settings, busy()), move |request| plain_branch(request, &report, true));
    desk.opened("se_1");
    desk.does(ReviewBranch);
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);
    desk.asked("the check", is_early_change);
    desk.settle();
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    let before = view.read_with(&desk.cx, |view, _| view.open_error().is_some());
    let drawn = Arc::new(AtomicU32::new(0));
    let own = drawn.clone();
    desk.cx.update(|cx| {
        cx.observe(&view, move |_, _| {
            own.fetch_add(1, Ordering::SeqCst);
        })
        .detach()
    });

    // When
    view.update(&mut desk.cx, |view, cx| view.choose_classes(true, cx));
    desk.cx.run_until_parked();

    // Then
    let after = view.read_with(&desk.cx, |view, _| view.open_error().is_some());
    assert_eq!((before, after, drawn.load(Ordering::SeqCst)), (true, false, 1));
}

/// The same, but without a first list until the test brings one.
fn capped_staged_later(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { look: Look::ChangesAt { .. }, .. } => {
            Some(Err(Failure::new(FailureKind::Invalid, "restart the daemon")))
        }
        _ => first_delayed_uncommitted(request, &report()),
    }
}

#[test]
fn given_member_chosen_before_the_first_list_when_only_its_staged_row_is_found_then_its_lines_stay() {
    // Given
    let review = ReviewStyle { shows_classes: true, ..ReviewStyle::default() };
    let settings = Settings { review, ..Settings::default() };
    let mut desk = desk_with(selected("ws_2"), chosen(settings, busy()), capped_staged_later);
    desk.opened("se_1");
    desk.does(ReviewChanges);
    asked(&mut desk, |query| matches!(query, ClassQuery::Changes(_)));
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    click(&mut desk, REMOVED_MEMBER.0, REMOVED_MEMBER.1);

    // When
    let files = vec![ChangedFile { area: Area::Staged, ..changed(FILE) }];
    let head = Some("a".repeat(40));
    let tree = Arc::new(WorkingTree { head, files, left_out: 5, ..WorkingTree::default() });
    view.update(&mut desk.cx, |view, cx| view.follow(&tree, cx));
    let failed = |desk: &Desk| view.read_with(&desk.cx, |review, _| review.open_error() == Some("restart the daemon"));
    desk.pass_until("the failed lookup", failed);
    desk.settle();

    // Then
    let place = view.read_with(&desk.cx, |review, _| review.place().map(|(path, row)| (path.to_owned(), row)));
    let shows_classes = desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx));
    // Two rows are above the third line of the file, and the member was on the fifth.
    assert_eq!((shows_classes, place), (false, Some((FILE.into(), 4))));
}

/// Every path beyond the cap is found alone, and the pinned files come again only when told.
fn held_refresh_of_pinned(request: &Request, told: &Mutex<mpsc::Receiver<()>>) -> Option<Result<Reply, Failure>> {
    let found = |paths: &[PathBuf]| {
        let files = paths.iter().map(|path| changed(&path.to_string_lossy())).collect();
        let tree = WorkingTree { head: Some("a".repeat(40)), files, ..WorkingTree::default() };
        Some(Ok(Reply::WorkingTree(Box::new(tree))))
    };
    match request {
        Request::Look { look: Look::ChangesAtMany { paths }, .. } => {
            let _ = told.lock().unwrap().recv();
            found(paths)
        }
        Request::Look { look: Look::ChangesAt { path }, .. } => found(std::slice::from_ref(path)),
        _ => capped_uncommitted(request, &report()),
    }
}

#[test]
fn given_pinned_files_on_their_way_when_another_one_is_pinned_then_the_answer_keeps_both() {
    // Given
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let mut desk = desk_with(selected("ws_2"), busy(), move |request| held_refresh_of_pinned(request, &told));
    desk.opened("se_1");
    desk.does(ReviewChanges);
    desk.settle();
    let view = desk.shell().update(&mut desk.cx, |shell, cx| shell.review_shown(cx)).unwrap();
    view.update(&mut desk.cx, |view, cx| view.go_to(EARLY_FILE.into(), Some(1), false, cx));
    desk.asked("the first pinned file", is_early_file);
    view.update(&mut desk.cx, |view, cx| view.poll_pinned(cx));
    desk.asked("the pinned file again", |request| {
        matches!(request, Request::Look { look: Look::ChangesAtMany { .. }, .. })
    });

    // When
    view.update(&mut desk.cx, |view, cx| view.go_to(LATER_FILE.into(), Some(1), false, cx));
    desk.settle();
    tell.send(()).unwrap();
    desk.settle();

    // Then
    let mut shown = view.read_with(&desk.cx, |view, _| view.shown_paths());
    shown.sort();
    assert_eq!(shown, [EARLY_FILE, LATER_FILE, FILE].map(PathBuf::from));
}

#[test]
fn given_unreadable_settings_when_choosing_classes_in_a_review_then_it_switches_locally() {
    // Given
    let mut value = chosen(Settings::default(), busy());
    value["settings"]["is_readable"] = json!(false);
    value["settings"]["problems"] = json!(["line 2: invalid table header"]);
    let mut desk = desk_with(selected("ws_2"), value, answering(report(), 1));
    desk.opened("se_1");
    let handle = desk.window.into();
    desk.cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ReviewChanges), cx)).unwrap();
    desk.settle();

    // When
    desk.does(kw_gui::review::ToggleClasses);
    desk.settle();
    desk.does(kw_gui::review::ToggleWrap);
    desk.settle();

    // Then
    assert!(!desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
    assert!(desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
    let why = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string));
    assert!(why.as_deref().is_some_and(|why| why.contains("cannot be read")), "{why:?}");
}

#[test]
fn given_classes_first_when_switching_to_lines_then_the_setting_becomes_false() {
    // Given
    let mut desk = window(report());
    assert!(shows_classes(&desk));

    // When
    desk.does(kw_gui::review::ToggleClasses);
    desk.settle();

    // Then
    assert!(!shows_classes(&desk));
    assert!(!desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
}

#[test]
fn given_diagram_when_asking_for_the_links_of_a_class_then_its_neighbours_are_added() {
    // Given
    let mut desk = window(report());

    // When
    click(&mut desk, LINKS_OF_BASE.0, LINKS_OF_BASE.1);
    asked(&mut desk, |query| matches!(query, ClassQuery::Around(_)));
    shot(&mut desk.cx, desk.window.into(), "classes-links");

    // Then
    assert_eq!(around(&desk), [["shop.order/BaseEntity"]]);
    assert!(shows_classes(&desk));
}

#[test]
fn given_nothing_changed_when_finding_a_class_by_name_then_it_is_drawn_with_what_is_around_it() {
    // Given
    let mut desk = window(ClassReport::default());

    // When
    click(&mut desk, FIND.0, FIND.1);
    asked(&mut desk, |query| *query == ClassQuery::Names);
    desk.write("cust");
    shot(&mut desk.cx, desk.window.into(), "classes-find");
    desk.press("enter", "enter");
    asked(&mut desk, |query| matches!(query, ClassQuery::Around(_)));
    shot(&mut desk.cx, desk.window.into(), "classes-found");

    // Then
    assert_eq!(around(&desk), [["shop.order/Customer"]]);
}

/// Left of all classes, also when they are large.
const GROUND: (f32, f32) = (286.0, 140.0);

/// On the name of the first class, and not on what can be clicked there.
const CLASS: (f32, f32) = (610.0, 161.0);

/// How many of a hundred places in the middle look different after it went this far to the left and up?
fn differ(before: &image::RgbaImage, after: &image::RgbaImage, left: u32, up: u32) -> usize {
    let places = || (1000..1900).step_by(3).flat_map(|x| (400..1200).step_by(3).map(move |y| (x, y)));
    // Pictures have two pixels for each point.
    let is_other = |(x, y): &(u32, u32)| before.get_pixel(*x, *y) != after.get_pixel(x - left * 2, y - up * 2);
    places().filter(is_other).count() * 100 / places().count()
}

/// How many of a hundred places in the middle are not empty?
fn drawn(picture: &image::RgbaImage, ground: image::Rgba<u8>) -> usize {
    let places = || (600..2200).step_by(5).flat_map(|x| (250..1250).step_by(5).map(move |y| (x, y)));
    places().filter(|(x, y)| *picture.get_pixel(*x, *y) != ground).count() * 100 / places().count()
}

#[test]
fn given_diagram_larger_than_its_place_when_pulling_the_ground_then_the_classes_go_along() {
    // Given
    let mut desk = window(crowd());
    let before = shot(&mut desk.cx, desk.window.into(), "classes-crowd");

    // When
    desk.drag(GROUND, (GROUND.0 - 100.0, GROUND.1 - 20.0), "classes-held");

    // Then
    let after = shot(&mut desk.cx, desk.window.into(), "classes-pulled");
    assert_eq!(differ(&before, &after, 100, 20), 0);
    assert!(shows_classes(&desk));
}

/// The bars at the edges of the diagram.
const BAR_BELOW: (f32, f32) = (400.0, 660.0);
const BAR_BESIDE: (f32, f32) = (1167.0, 150.0);

#[test]
fn given_diagram_larger_than_its_place_when_scrolling_sideways_then_the_classes_go_along() {
    // Given
    let mut desk = window(crowd());
    let before = shot(&mut desk.cx, desk.window.into(), "classes-crowd");

    // When
    desk.scroll_by(GROUND.0, GROUND.1, (-100.0, 0.0));

    // Then
    let after = shot(&mut desk.cx, desk.window.into(), "classes-sideways");
    assert_eq!(differ(&before, &after, 100, 0), 0);
}

#[rstest]
#[case::below(BAR_BELOW, (BAR_BELOW.0 + 60.0, BAR_BELOW.1))]
#[case::beside(BAR_BESIDE, (BAR_BESIDE.0, BAR_BESIDE.1 + 60.0))]
fn given_diagram_larger_than_its_place_when_dragging_a_bar_there_and_back_then_the_classes_go_along(
    #[case] bar: (f32, f32),
    #[case] end: (f32, f32),
) {
    // Given
    let mut desk = window(crowd());
    let before = shot(&mut desk.cx, desk.window.into(), "classes-crowd");

    // When
    desk.drag(bar, end, "classes-bar");
    let there = shot(&mut desk.cx, desk.window.into(), "classes-bar-there");
    desk.drag(end, (bar.0 - 200.0, bar.1 - 200.0), "classes-bar");

    // Then
    let back = shot(&mut desk.cx, desk.window.into(), "classes-bar-back");
    assert!(differ(&before, &there, 0, 0) > 5);
    assert_eq!(differ(&before, &back, 0, 0), 0);
}

#[test]
fn given_diagram_larger_than_its_place_when_pulling_a_class_then_nothing_moves() {
    // Given
    let mut desk = window(crowd());
    let before = shot(&mut desk.cx, desk.window.into(), "classes-crowd");

    // When
    desk.drag(CLASS, (CLASS.0 - 100.0, CLASS.1 - 20.0), "classes-held");

    // Then
    let after = shot(&mut desk.cx, desk.window.into(), "classes-stay");
    assert_eq!(differ(&before, &after, 0, 0), 0);
}

/// The magnifier below the picture.
const LARGER: (f32, f32) = (1151.0, 681.0);

#[test]
fn given_diagram_when_clicking_the_magnifier_then_it_is_drawn_larger() {
    // Given
    let mut desk = window(report());
    let before = shot(&mut desk.cx, desk.window.into(), "classes");

    // When
    click(&mut desk, LARGER.0, LARGER.1);

    // Then
    let after = shot(&mut desk.cx, desk.window.into(), "classes-large");
    assert!(differ(&before, &after, 0, 0) > 10);
}

#[test]
fn given_diagram_pulled_to_its_end_when_only_few_classes_are_left_then_they_are_in_sight() {
    // Given
    let mut desk = window(crowd());
    desk.drag(GROUND, (GROUND.0 - 1500.0, GROUND.1 - 1500.0), "classes-end");
    let ground = *shot(&mut desk.cx, desk.window.into(), "classes-end").get_pixel(GROUND.0 as u32 * 2, 1300);

    // When
    desk.answers(answering(report(), 2));
    desk.pass(20_000);

    // Then
    let after = shot(&mut desk.cx, desk.window.into(), "classes-few");
    assert!(drawn(&after, ground) > 5, "{}", drawn(&after, ground));
}
