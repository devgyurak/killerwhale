//! Worktrees that would conflict, and the order to merge them, as the window shows it.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::MouseButton;
use kw_app::api::{Failure, FailureKind, Look, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::classes::ClassAnswer;
use kw_core::classes::ClassQuery;
use kw_core::git::ChangeKind;
use kw_core::id::WorkspaceId;
use kw_core::notes::Note;
use kw_core::radar::{MergeOrder, RadarMode};
use kw_core::source_control::{Area, ChangedFile, WorkingTree};
use kw_core::source_control::{ChangeSet, Comparison, Content, Versions};
use kw_gui::merges::conflicts;
use kw_gui::shell::ReviewChanges;
use rstest::rstest;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use support::desk::{Desk, busy, desk_with, selected, state};
use support::{shot, wait_for};

/// Places in the tab with the order.
const LOGIN: (f32, f32) = (396.0, 396.0);
const SESSION: (f32, f32) = (404.0, 354.0);
const SOLVE: (f32, f32) = (400.0, 441.0);

/// Two worktrees of the project conflict, and one of them with the base, too.
fn clashing(count: u32) -> Value {
    let mut value = busy();
    let conflict = json!({"files": ["packages/web/login.ts"], "count": count});
    value["conflicts"] = json!([{
        "project": "pr_1", "base": "refs/remotes/origin/main", "looked_at": ["ws_2", "ws_3"], "blind": [],
        "clashes": [
            {"one": "ws_2", "other": "ws_3", "conflict": conflict, "since": 0},
            {"one": "ws_2", "other": null, "conflict": conflict, "since": 0},
        ],
    }]);
    value["checks"] = json!([{
        "workspace": "ws_3", "standing": "fresh", "stage": null,
        "evidence": {
            "workspace": "ws_3", "session": "se_1", "command": "cargo test", "mark": {"head": "h", "tree": "t"},
            "was_disturbed": false, "ending": "passed", "began": 0, "took": 4000, "swap": "proven",
        },
    }]);
    value
}

fn order(missing: &[&str]) -> MergeOrder {
    serde_json::from_value(json!({
        "base": "refs/remotes/origin/main",
        "steps": [
            {"workspace": "ws_3", "missing": [], "files": 1, "conflict": null, "with": []},
            {"workspace": "ws_2", "missing": missing, "files": 12,
             "with": [{"workspace": null, "conflict": {"files": ["packages/web/session.ts"], "count": 1}},
                      {"workspace": "ws_3", "conflict": {"files": ["packages/web/login.ts"], "count": 6}}],
             "conflict": {"files": ["packages/web/login.ts", "packages/web/session.ts"], "count": 7}},
        ],
        "blind": [{"workspace": "ws_1", "why": "its branch has no commit"}],
    }))
    .unwrap()
}

fn answer(request: &Request) -> Option<Result<Reply, Failure>> {
    matches!(request, Request::OrderMerges { .. }).then(|| Ok(Reply::MergeOrder(order(&["rest", "commit"]))))
}

/// The same with every worktree looked at. The README and the site show this picture.
fn answer_without_blind(request: &Request) -> Option<Result<Reply, Failure>> {
    let order = MergeOrder { blind: Vec::new(), ..order(&["rest", "commit"]) };
    matches!(request, Request::OrderMerges { .. }).then(|| Ok(Reply::MergeOrder(order)))
}

fn asks_classes_in(desk: &Desk, path: &str) -> bool {
    class_queries(desk).iter().any(
        |query| matches!(query, ClassQuery::ChangesIn { paths, .. } if paths.contains(&std::path::PathBuf::from(path))),
    )
}

fn class_queries(desk: &Desk) -> Vec<ClassQuery> {
    let requests = desk.daemon.requests.lock().unwrap();
    requests
        .iter()
        .filter_map(|request| match request {
            Request::Look { look: Look::Classes { query }, .. } => Some(query.clone()),
            _ => None,
        })
        .collect()
}

fn times_asked(desk: &Desk) -> usize {
    desk.daemon.count(|request| matches!(request, Request::OrderMerges { project } if project.as_str() == "pr_1"))
}

/// An agent with the prompt the user has begun.
fn starts_with_mine(request: &Request) -> bool {
    matches!(request, Request::StartAgent(new) if new.prompt.as_deref() == Some("mine"))
}

#[test]
fn given_tab_with_the_order_when_the_conflicts_change_then_the_daemon_is_asked_again_and_only_then() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), answer_without_blind);
    let before = times_asked(&desk);

    // When
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    let opened = times_asked(&desk);
    desk.learns(clashing(1));
    let same = times_asked(&desk);
    desk.learns(clashing(2));
    desk.settle();
    let changed = times_asked(&desk);

    // Then
    shot(&mut desk.cx, desk.window.into(), "merges");
    assert_eq!([before, opened, same, changed], [0, 1, 1, 2]);
    assert!(desk.tabs().contains(&"merges".to_owned()));
}

#[test]
fn given_tab_with_the_order_when_it_is_closed_then_nobody_asks_any_more() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), answer);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    desk.learns(clashing(2));
    desk.settle();

    // Then
    assert_eq!(times_asked(&desk), 1);
    assert!(!desk.tabs().contains(&"merges".to_owned()));
}

#[test]
fn given_worktrees_that_clash_when_describing_one_then_all_it_clashes_with_are_named() {
    // Given
    let state = state(clashing(3));
    let name = |id: &WorkspaceId| format!("<{id}>");

    // When
    let own = conflicts(&state.conflicts[0], &WorkspaceId::new("ws_2"), name);
    let other = conflicts(&state.conflicts[0], &WorkspaceId::new("ws_3"), name);

    // Then
    let words = ["Would conflict with <ws_3> in 3 files", "Would conflict with origin/main in 3 files"];
    assert_eq!(own, Some(("conflicts with 2".to_owned(), words.map(str::to_owned).to_vec())));
    assert_eq!(other.map(|(short, _)| short), Some("conflicts with <ws_2>".to_owned()));
    assert_eq!(state.radar, RadarMode::Tell);
}

/// Both worktrees change the file with the conflict, and one more.
fn compares(request: &Request) -> Option<Result<Reply, Failure>> {
    let changed = |path: &str| json!({"path": path, "area": "changes", "kind": "modified", "on_disk": 0, "stamp": 1});
    match request {
        Request::Look { look: Look::Since { .. } | Look::Incoming { .. }, .. } => {
            let files = [changed("README.md"), changed("packages/web/login.ts"), changed("packages/web/session.ts")];
            let files = files.map(|file| serde_json::from_value(file).unwrap()).to_vec();
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        Request::Look { look: Look::Versions { .. }, workspace } => {
            let after = Content::Text(format!("export const next = \"/{workspace}\";\n"));
            let before = Content::Text("export const next = \"/\";\n".into());
            Some(Ok(Reply::Versions(Box::new(Versions { before, after }))))
        }
        Request::InstalledAgents | Request::InstalledAgentsIn { .. } => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude])))
        }
        _ => answer(request),
    }
}

/// The same when no agent works in the second worktree.
fn rests(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::OrderMerges { .. } => Some(Ok(Reply::MergeOrder(order(&["commit"])))),
        _ => compares(request),
    }
}

/// The state in which the agents of the second worktree are in this activity.
fn clashing_with(activity: &str) -> Value {
    let mut value = clashing(1);
    value["agents"][0]["status"]["activity"] = json!(activity);
    value
}

fn times_started(desk: &Desk) -> usize {
    desk.daemon.count(|request| matches!(request, Request::StartAgent(_)))
}

/// Who was asked what they have changed, in this order.
fn compared(desk: &Desk) -> Vec<String> {
    let requests = desk.daemon.requests.lock().unwrap();
    let asked = requests.iter().filter_map(|request| match request {
        Request::Look { workspace, look: Look::Since { base: Some(base) } } => {
            Some(format!("{workspace} since {base}"))
        }
        Request::Look { workspace, look: Look::Incoming { base } } => Some(format!("{base} for {workspace}")),
        _ => None,
    });
    let mut asked: Vec<_> = asked.collect();
    asked.sort();
    asked
}

#[test]
fn given_file_with_a_conflict_when_clicking_it_then_both_sides_are_compared_next_to_each_other() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), compares);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();

    // Then
    shot(&mut desk.cx, desk.window.into(), "merges-both-sides");
    assert_eq!(compared(&desk), ["ws_2 since refs/remotes/origin/main", "ws_3 since refs/remotes/origin/main"]);
}

#[test]
fn given_conflict_comparison_when_collecting_a_note_then_it_belongs_to_the_first_side() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), compares);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the conflict lines", |cx| {
        shell
            .read_with(cx, |shell, _| shell.clash_review(&WorkspaceId::new("ws_2")))
            .is_some_and(|review| !review.read_with(cx, |review, _| review.is_loading()))
    });
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "notes-clash");

    // When
    desk.press("f7", "f7");
    desk.press("cmd-shift-a", "ctrl-alt-a");
    desk.write("Check this");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "notes-clash-collected");

    // Then
    let notes = |id: &str| desk.store.read_with(&desk.cx, |store, _| store.notes(&WorkspaceId::new(id)).to_vec());
    let wanted =
        Note { path: "packages/web/login.ts".into(), first: 1, last: 1, text: "Check this".into(), unverified: false };
    assert_eq!((notes("ws_2"), notes("ws_3")), (vec![wanted], vec![]));
}

#[test]
fn given_conflict_comparison_when_choosing_classes_then_the_saved_preference_stays_lines() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), compares);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();

    // When
    desk.press("alt-c", "alt-c");
    desk.settle();

    // Then
    assert!(desk.shell().read_with(&desk.cx, |shell, cx| shell.shows_classes(cx)));
    assert!(!desk.store.read_with(&desk.cx, |store, _| store.settings.review.shows_classes));
    assert!(asks_classes_in(&desk, "packages/web/login.ts"));
}

#[test]
fn given_file_that_conflicts_with_the_base_when_clicking_it_then_the_news_of_the_base_are_the_other_side() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), compares);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.click(MouseButton::Left, SESSION.0, SESSION.1);
    desk.settle();

    // Then
    shot(&mut desk.cx, desk.window.into(), "merges-with-base");
    assert_eq!(compared(&desk), ["refs/remotes/origin/main for ws_2", "ws_2 since refs/remotes/origin/main"]);
}

#[test]
fn given_worktree_with_a_conflict_when_asking_an_agent_then_the_user_reads_the_task_before_it_starts() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing_with("idle"), rests);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.click(MouseButton::Left, SOLVE.0, SOLVE.1);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "merges-task");
    let has_started = times_started(&desk);
    desk.press("enter", "enter");

    // Then
    assert_eq!(has_started, 0);
    desk.asked("the agent", |request| {
        let Request::StartAgent(new) = request else { return false };
        let prompt = new.prompt.clone().unwrap_or_default();
        new.workspace == Some(WorkspaceId::new("ws_2"))
            && prompt.contains("- \"packages/web/login.ts\"\n")
            && prompt.contains("\"origin/main\": merge it")
    });
}

#[rstest]
#[case::works("working")]
#[case::nobody_can_tell("unknown")]
fn given_agent_in_the_worktree_when_clicking_where_the_button_would_be_then_no_other_one_is_offered(
    #[case] activity: &str,
) {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing_with(activity), rests);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.click(MouseButton::Left, SOLVE.0, SOLVE.1);
    desk.settle();
    desk.press("enter", "enter");

    // Then
    assert_eq!(times_started(&desk), 0);
}

#[test]
fn given_open_task_when_an_agent_begins_to_work_there_then_no_second_one_is_started() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing_with("idle"), rests);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, SOLVE.0, SOLVE.1);
    desk.settle();

    // When
    desk.learns(clashing_with("working"));
    desk.press("enter", "enter");
    let meanwhile = times_started(&desk);
    shot(&mut desk.cx, desk.window.into(), "merges-task-busy");
    desk.learns(clashing_with("idle"));
    desk.press("enter", "enter");

    // Then
    assert_eq!([meanwhile, times_started(&desk)], [0, 1]);
}

#[test]
fn given_prompt_the_user_has_begun_when_a_task_is_looked_at_and_dismissed_then_the_prompt_is_still_there() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing_with("idle"), rests);
    desk.press("cmd-alt-t", "ctrl-alt-t");
    desk.settle();
    desk.write("mine");
    desk.press("escape", "escape");
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.click(MouseButton::Left, SOLVE.0, SOLVE.1);
    desk.settle();
    desk.press("escape", "escape");
    desk.press("cmd-alt-t", "ctrl-alt-t");
    desk.settle();
    desk.press("enter", "enter");

    // Then
    desk.asked("the agent", starts_with_mine);
}

fn changed_file(path: &str, original: Option<&str>) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        original: original.map(Into::into),
        area: Area::Changes,
        kind: if original.is_some() { ChangeKind::Renamed } else { ChangeKind::Modified },
        conflict: None,
        submodule: None,
        lines: None,
        stamp: 1,
        on_disk: 0,
    }
}

fn asks_second_side(request: &Request) -> bool {
    matches!(request, Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_2")
}

fn since_asked(desk: &Desk, wanted: &str) -> usize {
    desk.daemon.count(|request| {
        matches!(request, Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == wanted)
    })
}

fn classes_asked(desk: &Desk) -> usize {
    desk.daemon.count(|request| {
        matches!(request, Request::Look { workspace, look: Look::Classes { .. } }
            if matches!(workspace.as_str(), "ws_2" | "ws_3"))
    })
}

fn class_answer() -> Reply {
    Reply::Classes(ClassAnswer::Report(Box::default()))
}

fn renamed_on_second_side(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_2" => {
            let files = vec![changed_file("packages/web/session.ts", Some("packages/web/login.ts"))];
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_3" => {
            let files = vec![changed_file("packages/web/login.ts", None)];
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        Request::Look { look: Look::Classes { .. }, .. } => Some(Ok(class_answer())),
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        _ => compares(request),
    }
}

#[test]
fn given_conflict_comparison_when_one_side_finds_a_rename_then_the_other_side_lists_again() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), renamed_on_second_side);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();

    // Then
    assert!(since_asked(&desk, "ws_3") >= 2);
    desk.press("alt-c", "alt-c");
    desk.settle();
    assert!(asks_classes_in(&desk, "packages/web/session.ts"));
}

/// The first side leaves out the file of the conflict, and tells only when asked for one path that it was renamed.
fn renamed_beyond_the_cap(request: &Request) -> Option<Result<Reply, Failure>> {
    let comparison = Comparison::Since("a".repeat(40));
    let is_first = |workspace: &WorkspaceId| workspace.as_str() == "ws_2";
    match request {
        Request::Look { workspace, look: Look::Since { .. } } if is_first(workspace) => {
            let files = vec![changed_file("README.md", None)];
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet { left_out: 5, ..ChangeSet::new(comparison, files) }))))
        }
        Request::Look { workspace, look: Look::ChangeAt { .. } } if is_first(workspace) => {
            let files = vec![changed_file("packages/web/session.ts", Some("packages/web/login.ts"))];
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(comparison, files)))))
        }
        Request::Look { look: Look::ChangeAtMany { .. }, .. } => {
            Some(Err(Failure::new(FailureKind::Unavailable, "git was busy")))
        }
        Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_3" => {
            let files = vec![changed_file("packages/web/session.ts", None)];
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(comparison, files)))))
        }
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        _ => compares(request),
    }
}

#[test]
fn given_capped_side_when_a_jump_finds_a_rename_then_the_other_side_shows_the_file_too() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), renamed_beyond_the_cap);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();
    let side = |desk: &Desk, id: &str| {
        desk.shell().read_with(&desk.cx, |shell, _| shell.clash_review(&WorkspaceId::new(id))).unwrap()
    };
    let (first, second) = (side(&desk, "ws_2"), side(&desk, "ws_3"));
    let before = second.read_with(&desk.cx, |review, _| review.shown_paths());

    // When
    first.update(&mut desk.cx, |review, cx| review.go_to("packages/web/session.ts".into(), Some(1), false, cx));
    desk.settle();
    desk.settle();

    // Then
    let after = second.read_with(&desk.cx, |review, _| review.shown_paths());
    assert_eq!((before, after), (vec![], vec!["packages/web/session.ts".into()]));
}

#[test]
fn given_conflict_comparison_when_a_jump_leaves_its_files_then_it_says_why_nothing_opens() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), renamed_beyond_the_cap);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();
    let first = desk.shell().read_with(&desk.cx, |shell, _| shell.clash_review(&WorkspaceId::new("ws_2"))).unwrap();

    // When
    first.update(&mut desk.cx, |review, cx| review.go_to("docs/other.md".into(), Some(1), false, cx));
    desk.settle();
    desk.settle();

    // Then
    let said = first.read_with(&desk.cx, |review, _| review.open_error().map(ToOwned::to_owned));
    assert_eq!(said.as_deref(), Some("This comparison shows only the files that conflict"));
}

/// Once the worktree has changed, the first side is told about one path only when the test says so.
fn changing_first(
    request: &Request,
    is_changed: &AtomicBool,
    told: &Mutex<mpsc::Receiver<()>>,
) -> Option<Result<Reply, Failure>> {
    let is_changed = is_changed.load(Ordering::SeqCst);
    match request {
        Request::Look { workspace, look: Look::Changes } if is_changed && workspace.as_str() == "ws_2" => {
            let tree = WorkingTree { files: vec![changed_file("README.md", None)], ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        Request::Look { look: Look::ChangeAt { .. }, .. } if is_changed => {
            told.lock().unwrap().recv().unwrap();
            renamed_beyond_the_cap(request)
        }
        _ => renamed_beyond_the_cap(request),
    }
}

#[test]
fn given_jump_that_leaves_the_comparison_when_the_worktree_changes_then_the_reason_stays() {
    // Given
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let is_changed = Arc::new(AtomicBool::new(false));
    let own = is_changed.clone();
    let mut desk = desk_with(selected("ws_2"), clashing(1), move |request| changing_first(request, &own, &told));
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();
    let first = desk.shell().read_with(&desk.cx, |shell, _| shell.clash_review(&WorkspaceId::new("ws_2"))).unwrap();
    first.update(&mut desk.cx, |review, cx| review.go_to("docs/other.md".into(), Some(1), false, cx));
    desk.settle();
    desk.settle();
    let before = since_asked(&desk, "ws_2");

    // When
    is_changed.store(true, Ordering::SeqCst);
    pass_until_asked(&mut desk, "ws_2", before);
    desk.settle();

    // Then
    let said = first.read_with(&desk.cx, |review, _| review.open_error().map(ToOwned::to_owned));
    tell.send(()).unwrap();
    assert_eq!(said.as_deref(), Some("This comparison shows only the files that conflict"));
}

fn held_rename(
    request: &Request,
    told: &Mutex<mpsc::Receiver<()>>,
    held: &AtomicBool,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_2" => {
            if held.swap(false, Ordering::SeqCst) {
                told.lock().unwrap().recv().unwrap();
            }
            let files = vec![changed_file("packages/web/session.ts", Some("packages/web/login.ts"))];
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_3" => {
            let files = vec![changed_file("packages/web/login.ts", None)];
            Some(Ok(Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))))
        }
        Request::Look { look: Look::Classes { .. }, .. } => Some(Ok(class_answer())),
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        _ => compares(request),
    }
}

#[test]
fn given_hidden_conflict_comparison_when_an_alias_arrives_then_nothing_is_asked_until_it_is_shown_again() {
    // Given
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let held = AtomicBool::new(true);
    let mut desk = desk_with(selected("ws_2"), clashing(1), move |request| held_rename(request, &told, &held));
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.asked("the first side", asks_second_side);

    // When
    desk.does(ReviewChanges);
    // What was asked before it was hidden may still be on its way to the daemon.
    desk.settle();
    let before_lists: Vec<_> = ["ws_2", "ws_3"].iter().map(|workspace| since_asked(&desk, workspace)).collect();
    let before_classes = classes_asked(&desk);
    tell.send(()).unwrap();
    desk.settle();
    let hidden_lists: Vec<_> = ["ws_2", "ws_3"].iter().map(|workspace| since_asked(&desk, workspace)).collect();
    let hidden_classes = classes_asked(&desk);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // Then
    assert_eq!(hidden_lists, before_lists);
    assert_eq!(hidden_classes, before_classes);
    assert!(since_asked(&desk, "ws_3") > before_lists[1]);
    desk.press("alt-c", "alt-c");
    desk.settle();
    assert!(asks_classes_in(&desk, "packages/web/session.ts"));
}

#[test]
fn given_conflict_classes_showing_when_an_alias_arrives_then_the_widened_query_starts_at_once() {
    // Given
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let held = AtomicBool::new(true);
    let mut desk = desk_with(selected("ws_2"), clashing(1), move |request| held_rename(request, &told, &held));
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.asked("the first side", asks_second_side);
    desk.press("alt-c", "alt-c");
    desk.asked("the first classes", |request| {
        matches!(request, Request::Look { look: Look::Classes { query: ClassQuery::ChangesIn { .. } }, .. })
    });
    desk.settle();

    // When
    tell.send(()).unwrap();
    desk.settle();

    // Then
    assert!(asks_classes_in(&desk, "packages/web/session.ts"));
}

fn capped_third(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_3" => {
            let mut files: Vec<_> = (0..1002).map(|at| changed_file(&format!("a/d{at:04}.rs"), None)).collect();
            files.push(changed_file("packages/web/login.ts", None));
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { workspace, look: Look::ChangeAtMany { paths, .. } } if workspace.as_str() == "ws_3" => {
            let files = if paths.iter().any(|path| {
                path == std::path::Path::new("packages/web/login.ts")
                    || path == std::path::Path::new("packages/web/session.ts")
            }) {
                vec![changed_file("packages/web/session.ts", Some("packages/web/login.ts"))]
            } else {
                Vec::new()
            };
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::Classes { .. }, .. } => Some(Ok(class_answer())),
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        _ => compares(request),
    }
}

fn change_at_many_count(desk: &Desk, workspace: &str) -> usize {
    desk.daemon.count(|request| {
        matches!(request, Request::Look { workspace: own, look: Look::ChangeAtMany { .. } } if own.as_str() == workspace)
    })
}

fn pass_until_only_looks_again(desk: &mut Desk, before: usize) {
    for _ in 0..6 {
        desk.pass(20_000);
        if change_at_many_count(desk, "ws_3") > before {
            return;
        }
    }
    assert!(change_at_many_count(desk, "ws_3") > before, "the fixed paths were not asked again");
}

fn asks_capped_side(request: &Request) -> bool {
    matches!(
        request,
        Request::Look { workspace, look: Look::ChangeAtMany { paths, .. } }
            if workspace.as_str() == "ws_3"
                && paths.iter().any(|path| path == std::path::Path::new("packages/web/login.ts"))
    )
}

#[test]
fn given_capped_conflict_side_when_clicking_a_file_then_its_path_is_read_and_widens_aliases() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), capped_third);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();

    // Then
    assert!(desk.daemon.asked(asks_capped_side));
    let side = desk.shell().read_with(&desk.cx, |shell, _| shell.clash_review(&WorkspaceId::new("ws_3"))).unwrap();
    assert_eq!(side.read_with(&desk.cx, |view, _| view.hidden_count()), 2);
    assert!(side.read_with(&desk.cx, |view, _| {
        view.shown_paths().contains(&std::path::PathBuf::from("packages/web/session.ts"))
    }));
    let before = change_at_many_count(&desk, "ws_3");
    pass_until_only_looks_again(&mut desk, before);
    assert_eq!(side.read_with(&desk.cx, |view, _| view.hidden_count()), 2);
    desk.press("alt-c", "alt-c");
    desk.settle();
    assert!(asks_classes_in(&desk, "packages/web/session.ts"));
}

fn held_capped_third(
    request: &Request,
    told: &Mutex<mpsc::Receiver<()>>,
    held: &AtomicBool,
) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_3" => {
            let mut files: Vec<_> = (0..1002).map(|at| changed_file(&format!("a/d{at:04}.rs"), None)).collect();
            files.push(changed_file("packages/web/login.ts", None));
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { workspace, look: Look::ChangeAtMany { .. } } if workspace.as_str() == "ws_3" => {
            if held.swap(false, Ordering::SeqCst) {
                told.lock().unwrap().recv().unwrap();
            }
            let files = vec![changed_file("packages/web/session.ts", Some("packages/web/login.ts"))];
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::Classes { .. }, .. } => Some(Ok(class_answer())),
        _ => compares(request),
    }
}

fn capped_listed_then_fail(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_3" => {
            let mut files = vec![changed_file("packages/web/login.ts", None)];
            files.extend((0..1002).map(|at| changed_file(&format!("z/d{at:04}.rs"), None)));
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { workspace, look: Look::ChangeAtMany { .. } } if workspace.as_str() == "ws_3" => {
            Some(Err(Failure::new(FailureKind::Unavailable, "the daemon cannot read")))
        }
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Classes { .. }, .. } => Some(Ok(class_answer())),
        _ => compares(request),
    }
}

#[test]
fn given_failed_capped_lookup_when_the_clicked_file_is_listed_then_it_is_selected() {
    // Given
    let mut desk = desk_with(selected("ws_2"), clashing(1), capped_listed_then_fail);
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();

    // When
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();

    // Then
    let side = desk.shell().read_with(&desk.cx, |shell, _| shell.clash_review(&WorkspaceId::new("ws_3"))).unwrap();
    assert!(side.read_with(&desk.cx, |view, _| {
        view.shown_paths().contains(&std::path::PathBuf::from("packages/web/login.ts"))
    }));
    assert_eq!(
        side.read_with(&desk.cx, |view, _| view.only_error().map(str::to_owned)),
        Some("the daemon cannot read".to_owned())
    );
}

fn asks_third_capped_lookup(request: &Request) -> bool {
    matches!(
        request,
        Request::Look { workspace, look: Look::ChangeAtMany { .. } } if workspace.as_str() == "ws_3"
    )
}

#[test]
fn given_capped_lookup_in_flight_when_side_hides_then_reply_waits_until_visible() {
    // Given
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let held = AtomicBool::new(true);
    let mut desk = desk_with(selected("ws_2"), clashing(1), move |request| held_capped_third(request, &told, &held));
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.asked("the capped lookup", asks_third_capped_lookup);
    desk.press("alt-c", "alt-c");
    desk.settle();

    // When
    desk.does(ReviewChanges);
    let classes_before = classes_asked(&desk);
    tell.send(()).unwrap();
    desk.settle();
    let side = desk.shell().read_with(&desk.cx, |shell, _| shell.clash_review(&WorkspaceId::new("ws_3"))).unwrap();
    let hidden_paths = side.read_with(&desk.cx, |view, _| view.shown_paths());
    let hidden_pending = side.read_with(&desk.cx, |view, _| view.only_pending());
    let hidden_classes = classes_asked(&desk);
    let before_lookup = change_at_many_count(&desk, "ws_3");
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    pass_until_only_looks_again(&mut desk, before_lookup);

    // Then
    assert!(!hidden_paths.contains(&std::path::PathBuf::from("packages/web/session.ts")));
    assert!(!hidden_pending);
    assert_eq!(hidden_classes, classes_before);
    assert!(side.read_with(&desk.cx, |view, _| {
        view.shown_paths().contains(&std::path::PathBuf::from("packages/web/session.ts"))
    }));
}

fn capped_third_then_fail(request: &Request, calls: &AtomicU32) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { workspace, look: Look::ChangeAtMany { .. } } if workspace.as_str() == "ws_3" => {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                let files = vec![changed_file("packages/web/session.ts", Some("packages/web/login.ts"))];
                let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
                Some(Ok(Reply::ChangeSet(Box::new(set))))
            } else {
                Some(Err(Failure::new(FailureKind::Unavailable, "the daemon cannot read")))
            }
        }
        Request::Look { workspace, look: Look::Since { .. } } if workspace.as_str() == "ws_3" => {
            let mut files: Vec<_> = (0..1002).map(|at| changed_file(&format!("a/d{at:04}.rs"), None)).collect();
            files.push(changed_file("packages/web/login.ts", None));
            let set = ChangeSet::new(Comparison::Since("a".repeat(40)), files);
            Some(Ok(Reply::ChangeSet(Box::new(set))))
        }
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::default()))),
        Request::Look { look: Look::Classes { .. }, .. } => Some(Ok(class_answer())),
        _ => compares(request),
    }
}

#[test]
fn given_fetched_capped_row_when_a_new_list_keeps_it_and_lookup_fails_then_row_and_count_stay() {
    // Given
    let calls = Arc::new(AtomicU32::new(0));
    let own = calls.clone();
    let mut desk = desk_with(selected("ws_2"), clashing(1), move |request| capped_third_then_fail(request, &own));
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();
    let side = desk.shell().read_with(&desk.cx, |shell, _| shell.clash_review(&WorkspaceId::new("ws_3"))).unwrap();
    assert!(side.read_with(&desk.cx, |view, _| {
        view.shown_paths().contains(&std::path::PathBuf::from("packages/web/session.ts"))
    }));

    // When
    let before_lookup = change_at_many_count(&desk, "ws_3");
    let tree = Arc::new(WorkingTree::default());
    side.update(&mut desk.cx, |view, cx| view.follow(&tree, cx));
    desk.settle();
    pass_until_only_looks_again(&mut desk, before_lookup);

    // Then
    assert!(calls.load(Ordering::SeqCst) >= 2);
    assert_eq!(
        side.read_with(&desk.cx, |view, _| view.only_error().map(str::to_owned)),
        Some("the daemon cannot read".to_owned())
    );
    assert!(side.read_with(&desk.cx, |view, _| {
        view.shown_paths().contains(&std::path::PathBuf::from("packages/web/session.ts"))
    }));
    assert_eq!(side.read_with(&desk.cx, |view, _| view.hidden_count()), 2);
}

fn changing_third(request: &Request, changed: &Arc<Mutex<bool>>) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Look { workspace, look: Look::Changes } if workspace.as_str() == "ws_3" => {
            let is_changed = *changed.lock().unwrap();
            let mut files = vec![changed_file("packages/web/login.ts", None)];
            if is_changed {
                files.push(changed_file("packages/web/session.ts", None));
            }
            let tree = WorkingTree { files, ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        Request::Look { workspace, look: Look::Changes } if workspace.as_str() == "ws_2" => {
            let tree =
                WorkingTree { files: vec![changed_file("packages/web/login.ts", None)], ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        Request::Look { look: Look::Classes { .. }, .. } => Some(Ok(class_answer())),
        _ => compares(request),
    }
}

fn pass_until_asked(desk: &mut Desk, workspace: &str, before: usize) {
    for _ in 0..6 {
        desk.pass(20_000);
        if since_asked(desk, workspace) > before {
            return;
        }
    }
    assert!(since_asked(desk, workspace) > before, "the side of {workspace} did not ask again");
}

#[test]
fn given_conflict_comparison_when_the_other_worktree_changes_then_its_side_lists_again() {
    // Given
    let changed = Arc::new(Mutex::new(false));
    let own = changed.clone();
    let mut desk = desk_with(selected("ws_2"), clashing(1), move |request| changing_third(request, &own));
    desk.press("cmd-shift-m", "ctrl-shift-m");
    desk.settle();
    desk.click(MouseButton::Left, LOGIN.0, LOGIN.1);
    desk.settle();
    let before_third = since_asked(&desk, "ws_3");
    let before_selected = since_asked(&desk, "ws_2");

    // When
    *changed.lock().unwrap() = true;
    pass_until_asked(&mut desk, "ws_3", before_third);

    // Then
    assert!(since_asked(&desk, "ws_3") > before_third);
    assert_eq!(since_asked(&desk, "ws_2"), before_selected);
}
