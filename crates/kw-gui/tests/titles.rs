//! What names a tab and an agent row show.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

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

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}

#[test]
fn given_title_written_before_the_agent_started_when_named_then_it_is_ignored() {
    // Given
    let mut value = support::desk::busy();
    value["sessions"][0]["title"] = json!("⠂ An old title");
    value["sessions"][0]["title_at"] = json!(0);
    value["agents"][0]["task"] = json!("Fix the login redirect");

    // When
    let (row, tab) = labels(value);

    // Then
    assert_eq!((row.as_str(), tab.as_str()), ("Fix the login redirect", "Fix the login redirect"));
}
