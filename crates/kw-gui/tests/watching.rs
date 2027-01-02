//! Tabs that show what a subagent does.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::sync::{Arc, Mutex};

use gpui::{App, ClipboardItem, Entity, EntityId, MouseButton};
use kw_app::api::{Failure, FailureKind, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::id::{AgentId, SessionId, WorkspaceId};
use kw_core::layout::{Content, Edge, Layout};
use kw_core::story::{Ending, Entry, Member, Place, Story};
use kw_gui::shell::{Shell, ShowAgents, Zoom};
use kw_gui::terminal::{Copy, Find, SelectAll};
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk, selected};

/// The first subagent in the diagram.
const SUBAGENT: (f32, f32) = (640.0, 96.0);
/// Somewhere in the text of the tab.
const TEXT: (f32, f32) = (700.0, 300.0);

/// An agent of this kind whose subagents have begun in a conversation that is known.
fn known(kind: &str) -> Value {
    let mut value = busy();
    value["agents"][0]["kind"] = json!(kind);
    for member in value["agents"][0]["crew"].as_array_mut().unwrap() {
        member["conversation"] = json!("talk-1");
    }
    value
}

fn member(id: &str) -> Member {
    Member { agent: AgentId::new("ag_1"), kind: AgentKind::Claude, conversation: Some("talk-1".into()), id: id.into() }
}

fn place(at: u64) -> Option<Place> {
    Some(Place { source: 1, at, mark: 0, changed: None, length: None })
}

fn story(at: u64, entries: Vec<Entry>) -> Story {
    Story { entries, place: place(at), ..Story::default() }
}

fn said(text: &str) -> Entry {
    Entry::Said(text.into())
}

/// What has been written down, and can become more. One that is asked for from a place tells what comes after it.
#[derive(Clone, Default)]
struct Record(Arc<Mutex<Vec<Story>>>);

impl Record {
    fn of(stories: impl IntoIterator<Item = Story>) -> Self {
        Self(Arc::new(Mutex::new(stories.into_iter().collect())))
    }

    fn adds(&self, story: Story) {
        self.0.lock().unwrap().push(story);
    }

    fn after(&self, from: Option<Place>) -> Story {
        let stories = self.0.lock().unwrap();
        let at = from.map_or(0, |from| from.at);
        let next = stories.iter().find(|story| story.place.is_some_and(|place| place.at > at));
        next.cloned().unwrap_or_else(|| Story { place: from, ..Story::default() })
    }
}

fn tells(desk: &Desk, record: &Record) {
    let record = record.clone();
    desk.answers(move |request| match request {
        Request::ReadSubagent { from, .. } => Some(Ok(Reply::Story(record.after(*from)))),
        _ => None,
    });
}

fn window(value: Value) -> Desk {
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");
    desk.does(ShowAgents);
    desk.settle();
    desk
}

/// The first subagent is shown, and was asked for what it does.
fn watching(value: Value, record: &Record) -> Desk {
    let mut desk = window(value);
    tells(&desk, record);
    desk.click(MouseButton::Left, SUBAGENT.0, SUBAGENT.1);
    desk.asked("what it does", |request| matches!(request, Request::ReadSubagent { .. }));
    desk.settle();
    desk
}

/// Everything in the tab, as the user would copy it.
fn copied(desk: &mut Desk) -> String {
    desk.click(MouseButton::Left, TEXT.0, TEXT.1);
    desk.does(SelectAll);
    desk.does(Copy);
    desk.cx.update(|cx| cx.read_from_clipboard()).and_then(|item| item.text()).unwrap_or_default()
}

fn end(desk: &Desk, id: &str) -> Option<&'static str> {
    desk.shell().read_with(&desk.cx, |shell, cx| shell.watching_of(id).unwrap().read(cx).end(cx))
}

fn trouble(desk: &Desk) -> Option<String> {
    desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string))
}

fn times_read(desk: &Desk) -> usize {
    desk.daemon.count(|request| matches!(request, Request::ReadSubagent { .. }))
}

fn was_read(desk: &Desk, id: &str) -> bool {
    desk.daemon.asked(|request| matches!(request, Request::ReadSubagent { member, .. } if member.id == id))
}

fn was_read_from(desk: &Desk, at: u64) -> bool {
    desk.daemon.asked(|request| matches!(request, Request::ReadSubagent { from: Some(from), .. } if from.at == at))
}

#[test]
fn given_subagent_when_clicking_it_then_its_own_tab_shows_what_it_does() {
    // Given
    let call = Entry::Called { call: Some("t1".into()), tool: None, what: "rg redirect".into() };
    let answer = Entry::Answered { call: Some("t1".into()), text: "src/a.ts\nsrc/b.ts".into(), has_failed: false };
    let change = Entry::Changed { path: "src/a.ts".into(), lines: vec!["-x".into(), "+y".into()] };
    let record = Record::of([story(1, vec![Entry::Asked("Find the redirect".into()), call, answer, change])]);

    // When
    let mut desk = watching(known("claude"), &record);

    // Then
    assert_eq!(desk.tabs(), ["agents", "se_1", "se_2", "subagent a"]);
    let expected = "> Find the redirect\n\n$ rg redirect\nsrc/a.ts\nsrc/b.ts\n\nsrc/a.ts\n-x\n+y";
    assert_eq!(copied(&mut desk).trim_end(), expected);
    assert_eq!((end(&desk, "a"), trouble(&desk)), (None, None));
}

#[test]
fn given_subagent_that_works_when_it_goes_on_then_the_tab_does_too() {
    // Given
    let record = Record::of([story(1, vec![said("one")])]);
    let mut desk = watching(known("claude"), &record);

    // When
    record.adds(story(2, vec![said("two")]));
    desk.pass(1_100);

    // Then
    assert_eq!(copied(&mut desk).trim_end(), "one\n\ntwo");
}

#[test]
fn given_answers_that_come_late_when_showing_them_then_each_is_below_the_name_of_its_call() {
    // Given
    let call = |id: &str| Entry::Called { call: Some(id.into()), tool: None, what: format!("run {id}") };
    let answer = |id: &str| Entry::Answered { call: Some(id.into()), text: format!("of {id}"), has_failed: id == "b" };
    let record = Record::of([story(1, vec![call("a"), call("b"), answer("b"), answer("a")])]);

    // When
    let mut desk = watching(known("claude"), &record);

    // Then
    assert_eq!(copied(&mut desk).trim_end(), "$ run a\n\n$ run b\nFailed\nof b\n\n$ run a\nof a");
}

#[test]
fn given_record_that_was_replaced_when_going_on_then_only_the_new_one_is_shown() {
    // Given
    let record = Record::of([story(1, vec![said("old")])]);
    let mut desk = watching(known("claude"), &record);

    // When
    record.adds(Story { is_anew: true, ..story(2, vec![said("new")]) });
    desk.pass(1_100);

    // Then
    assert_eq!(copied(&mut desk).trim_end(), "new");
}

/// A program could otherwise write into the clipboard, or rename the tab, when somebody only looks.
#[test]
fn given_text_with_orders_for_a_terminal_when_showing_it_then_only_what_can_be_read_is_there() {
    // Given
    let record = Record::of([story(1, vec![said("a\x1b]52;c;aGFjaw==\x07b\x1b[2J\x1b[1;1Hc")])]);

    // When
    let mut desk = watching(known("claude"), &record);

    // Then
    assert_eq!(desk.cx.update(|cx| cx.read_from_clipboard()), None);
    assert_eq!(copied(&mut desk).trim_end(), "abc");
}

#[test]
fn given_tab_of_a_subagent_when_typing_and_pasting_then_it_stays_and_can_be_searched() {
    // Given
    let record = Record::of([story(1, vec![said("one two one")])]);
    let mut desk = watching(known("claude"), &record);
    let before = copied(&mut desk);
    desk.cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("y".into())));

    // When
    desk.write("x");
    desk.press("enter", "enter");
    desk.press("cmd-v", "ctrl-shift-v");
    // What is selected would be looked for.
    desk.click(MouseButton::Left, TEXT.0, TEXT.1);
    desk.does(Find);
    desk.write("one");

    // Then
    let view = desk.shell().read_with(&desk.cx, |shell, cx| shell.watching_of("a").unwrap().read(cx).view().cloned());
    assert_eq!(view.unwrap().update(&mut desk.cx, |view, _| view.emulator().matches().count), 2);
    desk.press("escape", "escape");
    assert_eq!(copied(&mut desk), before);
}

/// The answers come from real threads, so each one is waited for before the tab can look again.
fn look_times(desk: &mut Desk, times: usize) {
    (0..times).for_each(|_| desk.pass(5_100));
}

#[rstest]
#[case::done(Ending::Completed, "It is done.")]
#[case::failed(Ending::Failed, "It has failed.")]
#[case::stopped(Ending::Stopped, "It was stopped.")]
fn given_subagent_that_has_ended_when_showing_it_then_the_tab_says_how(#[case] ending: Ending, #[case] expected: &str) {
    // Given
    let late = Entry::Answered { call: Some("t1".into()), text: "told".into(), has_failed: false };
    let record = Record::of([story(1, vec![said("one"), Entry::Over(ending), late])]);
    let mut value = known("claude");
    value["agents"][0]["crew"][0]["ended_at"] = value["agents"][0]["crew"][0]["started_at"].clone();

    // When
    let desk = watching(value, &record);

    // Then
    assert_eq!(end(&desk, "a"), Some(expected));
}

#[test]
fn given_subagent_whose_end_nobody_has_noted_when_showing_it_then_that_is_said_and_not_that_it_works() {
    // Given
    let record = Record::of([story(1, vec![said("one")])]);
    let mut desk = watching(known("claude"), &record);
    let mut value = known("claude");
    value["agents"][0]["crew"][0]["ended_at"] = value["agents"][0]["crew"][0]["started_at"].clone();

    // When
    desk.learns(value);
    desk.pass(1_100);

    // Then
    assert_eq!(end(&desk, "a"), Some("It has ended. Nobody has noted how."));
    desk.asked("how it ended", |request| matches!(request, Request::ReadSubagent { asks_end: true, .. }));
}

/// Its agent does that when its next turn begins.
#[test]
fn given_subagent_that_has_ended_when_its_agent_forgets_it_then_its_tab_still_knows_it() {
    // Given
    let mut desk = watching(known("claude"), &Record::of([story(1, vec![said("one")])]));
    let (mut ended, mut forgotten) = (known("claude"), known("claude"));
    ended["agents"][0]["crew"][0]["ended_at"] = ended["agents"][0]["crew"][0]["started_at"].clone();
    forgotten["agents"][0]["crew"] = json!([]);
    desk.learns(ended);

    // When
    desk.learns(forgotten.clone());
    desk.learns(forgotten);

    // Then
    assert_eq!(end(&desk, "a"), Some("It has ended. Nobody has noted how."));
    let last = desk.store.read_with(&desk.cx, |store, _| store.last_known(&member("a")).cloned()).unwrap();
    assert_eq!(last.kind.as_deref(), Some("Explore"));
}

/// The whole conversation of the agent is read for it.
#[test]
fn given_subagent_whose_end_nobody_notes_when_time_passes_then_it_is_not_asked_for_again_and_again() {
    // Given
    let mut value = known("claude");
    value["agents"][0]["crew"][0]["ended_at"] = value["agents"][0]["crew"][0]["started_at"].clone();
    let mut desk = watching(value, &Record::of([story(1, vec![said("one")])]));

    // When
    look_times(&mut desk, 10);

    // Then
    assert_eq!(desk.daemon.count(|request| matches!(request, Request::ReadSubagent { asks_end: true, .. })), 5);
}

/// An agent can note it only with its next turn.
#[test]
fn given_subagent_that_has_ended_when_its_agent_notes_that_late_then_the_tab_still_hears_it() {
    // Given
    let mut value = known("claude");
    value["agents"][0]["crew"][0]["ended_at"] = value["agents"][0]["crew"][0]["started_at"].clone();
    let mut turned = value.clone();
    turned["agents"][0]["status"]["since"] = json!(1);
    let mut desk = window(value);
    desk.answers(|request| matches!(request, Request::ReadSubagent { .. }).then(|| Ok(Reply::Story(Story::default()))));
    desk.click(MouseButton::Left, SUBAGENT.0, SUBAGENT.1);
    desk.settle();
    look_times(&mut desk, 8);
    let before = end(&desk, "a");

    // When
    desk.answers(only_failed);
    desk.learns(turned);
    look_times(&mut desk, 3);

    // Then
    assert_eq!((before, end(&desk, "a")), (Some("It has ended. Nobody has noted how."), Some("It has failed.")));
}

/// The daemon was started again, or the agent is gone. The record is still there.
#[test]
fn given_subagent_nobody_knows_any_more_when_showing_it_then_its_record_is_there_and_its_state_unknown() {
    // Given
    let record = Record::of([story(1, vec![said("one")])]);
    let mut desk = watching(known("claude"), &record);
    let mut value = known("claude");
    value["agents"][0]["crew"] = json!([]);

    // When
    desk.learns(value);

    // Then
    assert_eq!(copied(&mut desk).trim_end(), "one");
    assert_eq!(end(&desk, "a"), Some("It is not known whether it still works."));
}

#[rstest]
#[case::not_written_down(
    "gemini",
    "Gemini does not write down what each of its subagents does. This is the terminal of its agent."
)]
#[case::conversation_unknown(
    "claude",
    "It is not known in which conversation this subagent was started. This is the terminal of its agent."
)]
fn given_subagent_that_cannot_be_watched_when_clicking_it_then_its_terminal_and_the_reason_are_shown(
    #[case] kind: &str,
    #[case] expected: &str,
) {
    // Given
    let mut value = busy();
    value["agents"][0]["kind"] = json!(kind);
    let mut desk = window(value);

    // When
    desk.click(MouseButton::Left, SUBAGENT.0, SUBAGENT.1);
    desk.settle();

    // Then
    assert_eq!(trouble(&desk).as_deref(), Some(expected));
    assert_eq!(desk.tabs(), ["agents", "se_1", "se_2"]);
    let front = desk.store.read_with(&desk.cx, |store, _| store.layout().unwrap().current().unwrap().content.clone());
    assert_eq!(front, Content::Terminal(SessionId::new("se_1")));
}

#[test]
fn given_grok_that_writes_down_answers_when_showing_its_subagent_then_nothing_is_said_to_be_missing() {
    // Given
    let answer = Entry::Answered { call: None, text: "two".into(), has_failed: false };
    let record = Record::of([story(1, vec![said("one"), answer])]);

    // When
    let mut desk = watching(known("grok"), &record);

    // Then
    assert!(copied(&mut desk).starts_with("one"));
}

#[test]
fn given_grok_when_showing_its_subagent_then_it_is_said_that_answers_are_missing() {
    // Given
    let record = Record::of([story(1, vec![said("one")])]);

    // When
    let mut desk = watching(known("grok"), &record);

    // Then
    assert_eq!(copied(&mut desk).trim_end(), "Grok writes down what it does, but not what comes back.\n\none");
}

fn asks_in_conversation(request: &Request) -> bool {
    matches!(request, Request::ReadSubagent { member, .. } if member.conversation.as_deref() == Some("talk-1"))
}

/// Its agent tells only with a later event in which conversation it is.
#[test]
fn given_open_subagent_when_its_conversation_becomes_known_then_the_same_tab_reads_it() {
    // Given
    let mut value = busy();
    value["agents"][0]["kind"] = json!("grok");
    let mut desk = watching(value, &Record::default());
    let before = desk.daemon.count(asks_in_conversation);

    // When
    desk.learns(known("grok"));
    desk.pass(1_100);
    let after = desk.daemon.count(asks_in_conversation);
    desk.does(ShowAgents);
    desk.settle();
    desk.click(MouseButton::Left, SUBAGENT.0, SUBAGENT.1);
    desk.settle();

    // Then
    assert_eq!((before, after > 0), (0, true));
    assert_eq!(desk.tabs(), ["agents", "se_1", "se_2", "subagent a"]);
}

#[test]
fn given_two_subagents_beside_each_other_when_they_work_then_both_are_read_and_hidden_ones_are_not() {
    // Given
    let record = Record::of([story(1, vec![said("one")])]);
    let mut desk = window(known("claude"));
    tells(&desk, &record);
    let workspace = WorkspaceId::new("ws_2");
    desk.store.update(&mut desk.cx, |store, cx| {
        let layout = store.ui.layouts.get_mut(&workspace).unwrap();
        layout.open(Content::Subagent(member("a")));
        layout.split(Edge::Right, Content::Subagent(member("c")));
        layout.open(Content::Subagent(member("b")));
        layout.open(Content::Subagent(member("c")));
        cx.notify();
    });

    // When
    desk.settle();
    desk.pass(1_100);

    // Then
    assert_eq!(["a", "b", "c"].map(|id| was_read(&desk, id)), [true, false, true]);
}

/// Nothing else is open afterwards than these, beside each other.
fn shows(desk: &mut Desk, left: &str, right: Option<&str>) {
    let workspace = WorkspaceId::new("ws_2");
    desk.store.update(&mut desk.cx, |store, cx| {
        let mut layout = Layout::default();
        layout.open(Content::Subagent(member(left)));
        if let Some(right) = right {
            layout.split(Edge::Right, Content::Subagent(member(right)));
        }
        store.ui.layouts.insert(workspace, layout);
        cx.notify();
    });
    desk.settle();
}

fn view_of(desk: &Desk, id: &str) -> Option<EntityId> {
    desk.shell().read_with(&desk.cx, |shell, _| shell.watching_of(id).map(Entity::entity_id))
}

#[test]
fn given_subagent_seen_longest_ago_of_those_kept_when_it_is_shown_alone_then_it_goes_on_where_it_was() {
    // Given
    let record = Record::of([story(1, vec![said("one")])]);
    let mut desk = window(known("claude"));
    tells(&desk, &record);
    shows(&mut desk, "a", Some("b"));
    shows(&mut desk, "c", Some("b"));
    shows(&mut desk, "d", Some("b"));
    shows(&mut desk, "e", Some("b"));
    shows(&mut desk, "f", Some("b"));
    let before = view_of(&desk, "a");

    // When
    shows(&mut desk, "a", None);

    // Then
    assert!(before.is_some());
    assert_eq!(view_of(&desk, "a"), before);
    assert_eq!(view_of(&desk, "c"), None);
}

#[test]
fn given_two_subagents_beside_each_other_when_one_is_shown_alone_then_the_hidden_one_is_not_read() {
    // Given
    let record = Record::of([story(1, vec![said("one")])]);
    let mut desk = window(known("claude"));
    tells(&desk, &record);
    let workspace = WorkspaceId::new("ws_2");
    desk.does(Zoom);

    // When
    desk.store.update(&mut desk.cx, |store, cx| {
        let layout = store.ui.layouts.get_mut(&workspace).unwrap();
        layout.open(Content::Subagent(member("a")));
        layout.split(Edge::Right, Content::Subagent(member("c")));
        cx.notify();
    });
    desk.settle();
    desk.pass(1_100);

    // Then
    assert_eq!(["a", "c"].map(|id| was_read(&desk, id)), [false, true]);
}

/// There is no record, only what its agent has noted.
fn only_failed(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::ReadSubagent { asks_end, .. } => {
            Some(Ok(Reply::Story(Story { ending: asks_end.then_some(Ending::Failed), ..Story::default() })))
        }
        _ => None,
    }
}

/// Its agent can know how it ended when nothing else is left.
#[test]
fn given_subagent_without_a_record_when_its_agent_has_noted_the_end_then_the_tab_says_how() {
    // Given
    let mut value = known("claude");
    value["agents"][0]["crew"][0]["ended_at"] = value["agents"][0]["crew"][0]["started_at"].clone();
    let mut desk = window(value);
    desk.answers(only_failed);

    // When
    desk.click(MouseButton::Left, SUBAGENT.0, SUBAGENT.1);
    desk.settle();
    desk.pass(5_100);

    // Then
    assert_eq!(end(&desk, "a"), Some("It has failed."));
}

/// How far it was read when somebody asked for the end.
fn asks_end_from(request: &Request) -> Option<u64> {
    match request {
        Request::ReadSubagent { asks_end: true, from, .. } => Some(from.map_or(0, |from| from.at)),
        _ => None,
    }
}

/// The end is looked for in the conversation of the agent, which can be long.
#[test]
fn given_long_record_of_one_that_has_ended_when_reading_it_then_the_end_is_asked_for_only_after_the_last_piece() {
    // Given
    let mut value = known("claude");
    value["agents"][0]["crew"][0]["ended_at"] = value["agents"][0]["crew"][0]["started_at"].clone();
    let piece = |at: u64| Story { has_more: at < 4, ..story(at, vec![said("one")]) };
    let record = Record::of((1..=4).map(piece));

    // When
    let mut desk = watching(value, &record);
    desk.pass_until_up_to("the end is asked for", 2_500, |desk| {
        desk.daemon.asked(|request| asks_end_from(request).is_some())
    });

    // Then
    assert!(!desk.daemon.asked(|request| asks_end_from(request).is_some_and(|at| at < 4)));
}

#[test]
fn given_tab_of_a_subagent_when_another_one_is_in_front_then_it_is_not_read_until_it_is_shown_again() {
    // Given
    let record = Record::of([story(1, vec![said("one")])]);
    let mut desk = watching(known("claude"), &record);
    desk.does(ShowAgents);
    desk.settle();
    let before = times_read(&desk);

    // When
    desk.pass(3_000);
    let hidden = times_read(&desk);
    record.adds(story(2, vec![said("two")]));
    desk.click(MouseButton::Left, SUBAGENT.0, SUBAGENT.1);
    desk.settle();

    // Then
    assert_eq!(hidden, before);
    assert_eq!(copied(&mut desk).trim_end(), "one\n\ntwo");
}

#[test]
fn given_record_that_cannot_be_read_when_showing_it_then_the_reason_is_in_the_tab_until_it_can_be() {
    // Given
    let mut desk = window(known("claude"));
    desk.answers(|request| {
        let failure = Failure::new(FailureKind::Unavailable, "cannot read the record");
        matches!(request, Request::ReadSubagent { .. }).then_some(Err(failure))
    });
    desk.click(MouseButton::Left, SUBAGENT.0, SUBAGENT.1);
    desk.settle();
    let reason = |desk: &Desk| {
        let why = |shell: &Shell, cx: &App| shell.watching_of("a").unwrap().read(cx).trouble().map(str::to_owned);
        desk.shell().read_with(&desk.cx, why)
    };
    let before = reason(&desk);

    // When
    tells(&desk, &Record::of([story(1, vec![said("one")])]));
    desk.pass(5_100);

    // Then
    assert_eq!((before.as_deref(), reason(&desk)), (Some("cannot read the record"), None));
    assert_eq!(copied(&mut desk).trim_end(), "one");
}

/// Keys have their turn between the pieces, and the last one is there in the end.
#[test]
fn given_long_record_when_showing_it_then_the_pieces_do_not_wait_for_a_second_each() {
    // Given
    let piece = |at: u64| Story { has_more: at < 8, ..story(at, vec![said(&format!("{at} {}", "x".repeat(20_000)))]) };
    let record = Record::of((1..=8).map(piece));
    let mut desk = watching(known("claude"), &record);

    // When
    desk.pass_until_up_to("the last piece", 1_500, |desk| was_read_from(desk, 7));

    // Then
    assert!(copied(&mut desk).contains("8 xxx"));
}
