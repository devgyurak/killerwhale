//! What is kept about the work of agents, and when their conversations are read.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::collections::HashSet;
use std::sync::Arc;

use kw_app::ledger::{Ledger, Place};
use kw_core::agent::Agent;
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::ledger::{Bill, Part, Talk};
use kw_core::project::{Millis, Workspace};
use kw_core::transcript::Tokens;
use rstest::rstest;
use serde_json::json;
use support::MemoryStore;

const SECOND: Millis = 1000;
const MINUTE: Millis = 60 * SECOND;

/// One that has started with the clock, and does since `since` what it does.
fn agent(since: Millis, ended_at: Option<Millis>) -> Agent {
    let status = json!({"activity": "working", "source": "hook", "since": since, "seen": false, "updated": since});
    serde_json::from_value(json!({
        "id": "ag_1", "kind": "claude", "session": "se_1", "workspace": "ws_1", "cwd": "/app/packages/web",
        "conversation": "talk-1", "pid": 1, "status": status, "started_at": 0, "ended_at": ended_at,
    }))
    .unwrap()
}

fn workspace() -> Workspace {
    serde_json::from_value(json!({
        "id": "ws_1", "project": "pr_1", "path": "/app", "name": "fix", "branch": "fix", "head": null, "is_main": false,
        "locked": false, "present": true, "ignores_case": true, "created_by_us": true, "base_ref": null,
        "port_base": 41000, "pinned": false, "note": "", "created_at": 0,
    }))
    .unwrap()
}

fn at_work(agent: Agent) -> Vec<(Agent, Option<Place>)> {
    vec![(agent, Some(Place::of(&workspace())))]
}

/// The conversation, which has cost this much by now.
fn talk(micros: u64) -> Talk {
    let bill = Bill { micros, tokens: Tokens { output: micros, ..Tokens::default() }, ..Bill::default() };
    Talk { conversation: "talk-1".into(), parts: vec![Part { task: None, bill }], ..Talk::default() }
}

/// A ledger that has read the conversation at `read`.
fn ledger(store: &Arc<MemoryStore>, read: Millis) -> Ledger {
    let ledger = Ledger::open(store.clone());
    ledger.note(&agent(0, None), &Place::of(&workspace()), talk(7)).unwrap();
    ledger.was_read(&agent(0, None).id, read);
    ledger
}

#[rstest]
#[case::right_after_a_turn(30 * SECOND, None, 31 * SECOND, false)]
#[case::when_all_is_written(30 * SECOND, None, 32 * SECOND, true)]
#[case::nothing_new(0, None, 9 * MINUTE, false)]
#[case::long_turn(0, None, 11 * MINUTE, true)]
#[case::end(0, Some(MINUTE), MINUTE + 2 * SECOND, true)]
fn given_conversation_read_after_ten_seconds_when_time_passes_then_it_is_read_again_once_there_is_more(
    #[case] since: Millis,
    #[case] ended_at: Option<Millis>,
    #[case] now: Millis,
    #[case] expected: bool,
) {
    // Given
    let ledger = ledger(&Arc::default(), 10 * SECOND);

    // When
    let due = ledger.due(at_work(agent(since, ended_at)), now);

    // Then
    assert_eq!(!due.is_empty(), expected);
}

#[test]
fn given_agent_that_goes_with_its_terminal_when_looking_then_it_is_read_one_last_time() {
    // Given
    let ledger = ledger(&Arc::default(), 10 * SECOND);
    ledger.due(at_work(agent(0, None)), 20 * SECOND);

    // When
    let last = ledger.due(Vec::new(), 22 * SECOND);
    ledger.was_read(&agent(0, None).id, 22 * SECOND);
    let later = ledger.due(Vec::new(), 24 * SECOND);

    // Then
    let ends: Vec<_> = last.iter().map(|(agent, _)| agent.ended_at).collect();
    assert_eq!((ends, later.len()), (vec![Some(22 * SECOND)], 0));
}

#[test]
fn given_conversation_that_was_deleted_when_reading_it_again_then_what_it_cost_stays_also_after_a_restart() {
    // Given
    let store = Arc::default();
    let before = ledger(&store, 10 * SECOND);

    // When
    let empty = Talk { parts: Vec::new(), ..talk(0) };
    before.note(&agent(0, None), &Place::of(&workspace()), empty).unwrap();
    let after = Ledger::open(store);

    // Then
    let costs: Vec<_> = after.report(None).worktrees.iter().map(|cost| (cost.name.clone(), cost.bill.micros)).collect();
    assert_eq!(costs, [("fix".to_owned(), 7)]);
}

#[test]
fn given_worktree_that_is_gone_when_asking_then_its_cost_is_known_until_the_project_goes() {
    // Given
    let ledger = ledger(&Arc::default(), 10 * SECOND);
    let count = |project: &str| {
        ledger.keep_only(&HashSet::from([ProjectId::new(project)]));
        ledger.report(None).worktrees.len()
    };

    // When
    let there = ledger.worktrees(&HashSet::from([WorkspaceId::new("ws_2")])).len();
    let counts = [count("pr_1"), count("pr_2")];

    // Then
    assert_eq!((there, counts), (0, [1, 0]));
}

#[test]
fn given_agent_that_was_in_three_conversations_since_the_last_look_when_reading_then_each_is_read_once() {
    // Given
    let ledger = ledger(&Arc::default(), 10 * SECOND);
    let now = Agent { conversation: Some("talk-4".into()), ..agent(30 * SECOND, None) };
    let left = ["talk-1", "talk-2", "talk-4", "talk-2", "talk-3"];

    // When
    left.into_iter().for_each(|conversation| ledger.left(now.id.clone(), conversation.into()));
    let first = ledger.conversations(&now);
    ledger.was_read(&now.id, 32 * SECOND);
    let second = ledger.conversations(&now);

    // Then
    assert_eq!(first, ["talk-1", "talk-2", "talk-3", "talk-4"]);
    assert_eq!(second, ["talk-1", "talk-4"]);
}

#[test]
fn given_conversation_without_anything_of_the_agent_when_it_has_not_changed_then_it_is_known_until_the_agent_goes() {
    // Given
    let ledger = Ledger::open(Arc::<MemoryStore>::default());
    let own = agent(0, None);
    let talk = Talk { conversation: "talk-1".into(), seen: 5, ..Talk::default() };
    ledger.due(at_work(own.clone()), SECOND);

    // When
    let is_new = ledger.note(&own, &Place::of(&workspace()), talk).unwrap();
    let known = [5, 6].map(|seen| ledger.has_seen(&own.id, "talk-1", seen));
    ledger.due(Vec::new(), MINUTE);
    ledger.due(Vec::new(), 4 * MINUTE);

    // Then
    assert_eq!((is_new, known), (false, [true, false]));
    assert!(!ledger.has_seen(&own.id, "talk-1", 5));
}

#[test]
fn given_worktree_that_goes_before_anything_was_noted_when_its_agent_is_read_then_the_place_is_still_known() {
    // Given
    let ledger = Ledger::open(Arc::<MemoryStore>::default());
    ledger.due(at_work(agent(0, None)), SECOND);

    // When
    let without_worktree = ledger.due(vec![(agent(0, None), None)], 3 * SECOND);
    let gone = ledger.due(Vec::new(), 4 * SECOND);

    // Then
    let places = [without_worktree, gone].map(|due| due.into_iter().map(|(_, place)| place.name).collect::<Vec<_>>());
    assert_eq!(places, [["fix"], ["fix"]]);
}

#[rstest]
#[case::at_once(33 * SECOND, false)]
#[case::a_little_later(43 * SECOND, true)]
fn given_conversation_that_is_not_there_yet_when_time_passes_then_it_is_looked_for_again(
    #[case] now: Millis,
    #[case] expected: bool,
) {
    // Given
    let [there, gone] = [Ledger::open(Arc::<MemoryStore>::default()), Ledger::open(Arc::<MemoryStore>::default())];
    let own = agent(30 * SECOND, None);
    [&there, &gone].into_iter().for_each(|ledger| drop(ledger.due(at_work(own.clone()), 32 * SECOND)));
    there.was_missing(&own.id, 32 * SECOND);
    gone.due(Vec::new(), 32 * SECOND);
    gone.was_missing(&own.id, 32 * SECOND);

    // When
    let due = [there.due(at_work(own.clone()), now), gone.due(Vec::new(), now)];

    // Then
    assert_eq!(due.map(|due| !due.is_empty()), [expected, expected]);
}

#[test]
fn given_conversation_that_never_comes_when_two_minutes_have_passed_then_it_is_left_alone() {
    // Given
    let ledger = Ledger::open(Arc::<MemoryStore>::default());
    let own = agent(30 * SECOND, None);
    let count = |now| ledger.due(at_work(own.clone()), now).len();

    // When
    let first = count(3 * MINUTE);
    ledger.was_missing(&own.id, 3 * MINUTE);
    let second = count(4 * MINUTE);

    // Then
    assert_eq!([first, second], [1, 0]);
}
