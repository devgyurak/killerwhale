//! What names a tab and an agent row show.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use rstest::rstest;
use serde_json::json;
use support::desk::{desk, selected};

fn labels(value: serde_json::Value) -> (String, String) {
    let desk = desk(selected("ws_2"), value);
    desk.store.read_with(&desk.cx, |store, _| {
        let agent = store.state.agents.iter().find(|agent| agent.id.to_string() == "ag_1").unwrap();
        let session = store.state.sessions.iter().find(|session| session.id.to_string() == "se_1").unwrap();
        (store.label(agent), store.tab_title(session))
    })
}

#[test]
fn given_unnamed_agent_with_summary_when_named_then_tab_and_row_show_it() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠂ Fix the login redirect");
    value["agents"][0]["task"] = json!("please fix the login redirect in the router");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_user_name_when_harness_summary_changes_then_the_user_name_stays() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["name"] = json!("My login work");
    value["sessions"][0]["title"] = json!("⠂ Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("My login work", "My login work"));
}

#[test]
fn given_agent_without_usable_summary_when_named_then_it_keeps_the_task_or_kind() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("✳ Claude Code");
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_summary_that_only_names_the_folder_or_program_when_named_then_it_keeps_the_task() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("✳ web");
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_agent_without_summary_or_task_when_named_then_it_keeps_its_kind() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("~/work/shop");
    value["agents"][0]["task"] = json!(null);
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Claude Code", "Claude Code"));
}
#[test]
fn given_summary_that_names_the_worktree_folder_from_a_subfolder_when_named_then_it_keeps_the_task() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠹ shop-fix-login");
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[rstest]
#[case::through_a_link("/link/shop-fix-login/packages/web")]
#[case::in_other_letters("/W/Shop-Fix-Login/packages/web")]
#[case::with_the_name_of_the_root_once_more("/link/shop-fix-login/packages/shop-fix-login")]
fn given_terminal_folder_written_in_another_way_when_the_title_names_one_above_it_then_the_task_stays(
    #[case] folder: &str,
) {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠹ packages");
    value["sessions"][0]["cwd"] = json!(folder);
    value["sessions"][0]["start_dir"] = json!("/code/shop-fix-login");
    value["agents"][0]["cwd"] = json!("/code/shop-fix-login");
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_summary_that_only_names_the_program_when_named_then_it_keeps_the_task() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["command"] = json!(["/usr/bin/foo"]);
    value["sessions"][0]["title"] = json!("✳ foo");
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[rstest]
#[case::by_somebody_else("An old title", "Fix the login redirect")]
#[case::with_the_mark_of_the_agent("⠂ An old title", "An old title")]
fn given_title_written_before_the_agent_started_when_named_then_it_counts_only_with_the_mark_of_the_agent(
    #[case] title: &str,
    #[case] expected: &str,
) {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!(title);
    value["sessions"][0]["title_at"] = json!(0);
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), (expected, expected));
}

#[test]
fn given_title_written_after_the_process_started_but_before_discovery_when_named_then_it_is_shown() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠂ Fix the login redirect");
    value["sessions"][0]["title_at"] = json!(support::desk::now() - 5_000);
    value["agents"][0]["started_at"] = json!(support::desk::now() - 1_000);
    value["agents"][0]["began_at"] = json!(support::desk::now() - 10_000);
    value["agents"][0]["task"] = json!("please fix the login redirect in the router");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_suspended_agent_and_another_in_the_same_terminal_when_named_then_only_the_newest_agent_gets_the_summary() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠹ Port the checkout");
    value["agents"].as_array_mut().unwrap().push(json!({
        "id": "ag_4", "kind": "codex", "session": "se_1", "workspace": "ws_2", "cwd": "/code/shop-fix-login",
        "conversation": null, "pid": 2, "task": "Review the login redirect", "started_at": support::desk::now() - 300_000,
        "began_at": support::desk::now() - 310_000, "title_owner": true, "ended_at": null, "crew": [],
        "status": {"activity": "working", "source": "hook", "since": support::desk::now() - 60_000, "seen": false, "updated": support::desk::now()},
    }));

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Port the checkout"));
}

#[test]
fn given_agent_working_outside_every_workspace_when_named_then_its_own_folder_is_still_rejected() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠹ other");
    value["agents"][0]["kind"] = json!("codex");
    value["agents"][0]["workspace"] = json!(null);
    value["agents"][0]["cwd"] = json!("/code/other");
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_title_written_by_another_program_when_named_then_the_agent_keeps_its_task() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("vim main.rs");
    value["agents"][0]["task"] = json!("Fix the login redirect");

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_an_older_agent_wrote_the_title_and_a_newer_agent_is_suspended_when_named_then_the_tab_shows_the_owner() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠂ Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);
    value["agents"][0]["in_front"] = json!(true);
    value["agents"][0]["task"] = json!("please fix the login redirect in the router");
    value["agents"].as_array_mut().unwrap().push(json!({
        "id": "ag_4", "kind": "codex", "session": "se_1", "workspace": "ws_2", "cwd": "/code/shop-fix-login",
        "conversation": null, "pid": 2, "task": "Review the login redirect", "started_at": support::desk::now() - 300_000,
        "began_at": support::desk::now() - 310_000, "title_owner": false, "ended_at": null, "crew": [],
        "status": {"activity": "working", "source": "hook", "since": support::desk::now() - 60_000, "seen": false, "updated": support::desk::now()},
    }));

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_an_older_agent_owns_the_title_when_reading_the_tab_then_its_icon_and_state_come_from_the_same_agent() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠂ Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);
    value["agents"][0]["in_front"] = json!(true);
    value["agents"].as_array_mut().unwrap().push(json!({
        "id": "ag_4", "kind": "codex", "session": "se_1", "workspace": "ws_2", "cwd": "/code/shop-fix-login",
        "conversation": null, "pid": 2, "task": "Review the login redirect", "started_at": support::desk::now() - 300_000,
        "began_at": support::desk::now() - 310_000, "title_owner": false, "ended_at": null, "crew": [],
        "status": {"activity": "working", "source": "hook", "since": support::desk::now() - 60_000, "seen": false, "updated": support::desk::now()},
    }));
    let desk = desk(selected("ws_2"), value);

    // When
    let kind = desk.store.read_with(&desk.cx, |store, _| {
        let session = store.state.sessions.iter().find(|session| session.id.to_string() == "se_1").unwrap();
        store.tab_agent(session).unwrap().kind
    });

    // Then
    assert_eq!(kind, kw_core::agent::AgentKind::Claude);
}

#[test]
fn given_newer_agent_in_front_without_a_title_when_reading_the_tab_then_its_task_names_the_tab() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠂ Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);
    value["agents"].as_array_mut().unwrap().push(json!({
        "id": "ag_4", "kind": "codex", "session": "se_1", "workspace": "ws_2", "cwd": "/code/shop-fix-login",
        "conversation": null, "pid": 2, "task": "Review the login redirect", "started_at": support::desk::now() - 300_000,
        "began_at": support::desk::now() - 310_000, "title_owner": false, "in_front": true, "ended_at": null, "crew": [],
        "status": {"activity": "working", "source": "hook", "since": support::desk::now() - 60_000, "seen": false, "updated": support::desk::now()},
    }));
    let desk = desk(selected("ws_2"), value);

    // When
    let (task, kind) = desk.store.read_with(&desk.cx, |store, _| {
        let session = store.state.sessions.iter().find(|session| session.id.to_string() == "se_1").unwrap();
        let agent = store.tab_agent(session).unwrap();
        (store.tab_title(session), agent.kind)
    });

    // Then
    assert_eq!((task.as_str(), kind), ("Review the login redirect", kw_core::agent::AgentKind::Codex));
}

#[test]
fn given_plain_terminal_title_with_a_mark_when_read_then_it_is_kept() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][1]["title"] = json!("⚠ prod-db");

    // When
    let desk = desk(selected("ws_2"), value);
    let title = desk.store.read_with(&desk.cx, |store, _| {
        let session = store.state.sessions.iter().find(|session| session.id.to_string() == "se_2").unwrap();
        store.tab_title(session)
    });

    // Then
    assert_eq!(title, "⚠ prod-db");
}

#[test]
fn given_agent_in_a_repository_outside_every_workspace_when_named_after_the_root_then_it_keeps_the_task() {
    // Given
    let parent = tempfile::tempdir().unwrap();
    let repo = parent.path().join("other");
    let nested = repo.join("packages").join("api");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(&nested).unwrap();
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠹ other");
    value["sessions"][0]["cwd"] = json!(nested.to_string_lossy());
    value["sessions"][0]["start_dir"] = json!(nested.to_string_lossy());
    value["agents"][0]["kind"] = json!("codex");
    value["agents"][0]["workspace"] = json!(null);
    value["agents"][0]["cwd"] = json!(nested.to_string_lossy());
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let mut desk = desk(selected("ws_2"), value);
    support::wait_for(&mut desk.cx, "the repository root lookup", |cx| {
        desk.store.read_with(cx, |store, _| {
            let agent = store.state.agents.iter().find(|agent| agent.id.to_string() == "ag_1").unwrap();
            store.label(agent) == "Fix the login redirect"
        })
    });
    let (row, tab) = desk.store.read_with(&desk.cx, |store, _| {
        let agent = store.state.agents.iter().find(|agent| agent.id.to_string() == "ag_1").unwrap();
        let session = store.state.sessions.iter().find(|session| session.id.to_string() == "se_1").unwrap();
        (store.label(agent), store.tab_title(session))
    });

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_agent_outside_every_workspace_in_a_plain_folder_when_named_after_a_parent_then_it_is_shown() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("✦ Develop");
    value["sessions"][0]["cwd"] = json!("/Users/alice/Develop/x");
    value["sessions"][0]["start_dir"] = json!("/Users/alice/Develop/x");
    value["agents"][0]["kind"] = json!("codex");
    value["agents"][0]["workspace"] = json!(null);
    value["agents"][0]["cwd"] = json!("/Users/alice/Develop/x");
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Develop", "Develop"));
}

#[test]
fn given_summary_that_only_shortens_the_folder_name_when_named_then_it_keeps_the_task() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠹ killerwhale-title-sum...");
    value["sessions"][0]["cwd"] = json!("/code/shop-fix-login/packages/killerwhale-title-summary");
    value["agents"][0]["kind"] = json!("codex");
    value["agents"][0]["cwd"] = json!("/code/shop-fix-login/packages/killerwhale-title-summary");
    value["agents"][0]["task"] = json!("Fix the login redirect");
    value["agents"][0]["title_owner"] = json!(true);

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}
