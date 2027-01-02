//! What is typed when a prompt is sent to an agent, and when nothing may be.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kw_app::agents::AgentPorts;
use kw_app::api::Failure;
use kw_app::changes::Changes;
use kw_app::ports::TerminalNotice;
use kw_app::prompts::{Manner, Prompts, Where};
use kw_app::sessions::{NewTerminal, SessionPorts, Sessions, Target};
use kw_core::agent::{Activity, AgentKind, Signal};
use kw_core::id::{AgentId, WorkspaceId};
use kw_core::session::GridSize;
use rstest::rstest;
use serde_json::json;
use support::{Counter, FakeProcesses, FakeTerminals, LEADER, MemoryScreens, MemoryStore, MovedFolders, SetClock};

/// Another agent in the same terminal.
const LATER: u32 = 47;
const TYPED: &str = "\x1b[200~fix `it`\x1b[201~";
const AGENT: u32 = 200;

struct Setup {
    sessions: Arc<Sessions>,
    terminals: Arc<FakeTerminals>,
    processes: Arc<FakeProcesses>,
    clock: Arc<SetClock>,
    agent: AgentId,
}

fn app_owner(dir: &Path) -> Option<WorkspaceId> {
    if dir.starts_with("/w/app") {
        Some(WorkspaceId::new("ws_app"))
    } else if dir.starts_with("/w/other") {
        Some(WorkspaceId::new("ws_other"))
    } else {
        None
    }
}

fn in_worktree(workspace: &WorkspaceId, owner: fn(&Path) -> Option<WorkspaceId>) -> Option<Where> {
    Some(Where::new(workspace.clone(), owner))
}

fn report(sessions: &Sessions, event: &str) {
    let event = json!({"hook_event_name": event, "session_id": "c1"});
    sessions.agents().report(AgentKind::Claude, AGENT, &event, &|| sessions.places(), &|_| Some(None));
}

fn wait_for_background(sessions: &Sessions) {
    let event = json!({
        "hook_event_name": "Stop",
        "session_id": "c1",
        "background_tasks": [{"id": "bg", "status": "running"}],
    });
    sessions.agents().report(AgentKind::Claude, AGENT, &event, &|| sessions.places(), &|_| Some(None));
}

/// Ends the program in the only terminal and starts it again.
fn restart(sessions: &Arc<Sessions>, terminals: &FakeTerminals) {
    let id = sessions.all()[0].id.clone();
    terminals.sinks.lock().unwrap()[0](TerminalNotice::Exited { code: Some(0), screen: None });
    sessions.restart(&id, "/w/app".into(), None, None, None).unwrap();
}

/// An agent in front in a terminal. `event` is what its hook said last.
fn setup(command: &str, event: Option<&str>) -> Setup {
    let (store, clock) = (Arc::new(MemoryStore::default()), Arc::new(SetClock::default()));
    let (terminals, processes) = (Arc::new(FakeTerminals::default()), Arc::new(FakeProcesses::default()));
    let ids = Arc::new(Counter::default());
    let ports = SessionPorts {
        store: store.clone(),
        screens: Arc::new(MemoryScreens::default()),
        terminals: terminals.clone(),
        clock: clock.clone(),
        ids: ids.clone(),
        processes: processes.clone(),
        files: Arc::new(MovedFolders::default()),
    };
    let agents = AgentPorts { store, clock: clock.clone(), ids, processes: processes.clone() };
    let sessions = Arc::new(Sessions::open(ports, agents, Arc::new(Changes::default()), Vec::new()).unwrap());
    let new = NewTerminal {
        id: None,
        workspace: None,
        dir: "/w/app".into(),
        command: Vec::new(),
        first: None,
        name: None,
        size: GridSize::DEFAULT,
    };
    sessions.create(new).unwrap();
    processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    processes.run(AGENT, LEADER, LEADER, command, "/w/app/packages");
    terminals.front.store(AGENT, Ordering::SeqCst);
    sessions.agents().scan(&|| sessions.places(), &|_| Some(Some(WorkspaceId::new("ws_app"))));
    event.into_iter().for_each(|event| report(&sessions, event));
    let agent = sessions.agents().all()[0].id.clone();
    Setup { sessions, terminals, processes, clock, agent }
}

impl Setup {
    fn send(&self, unsure: bool) -> Result<(), String> {
        Prompts::default()
            .send(&self.sessions, &self.agent, "fix `it`", if unsure { Manner::Unsure } else { Manner::Careful })
            .map_err(|e| Failure::from(e).message)
    }

    fn typed(&self) -> String {
        String::from_utf8(self.terminals.typed.lock().unwrap().clone()).unwrap()
    }

    fn after_typing(&self, run: impl FnOnce() + Send + 'static) {
        *self.clock.1.lock().unwrap() = Some(Box::new(run));
    }
}

#[test]
fn given_agent_in_front_when_prompting_then_the_text_is_pasted_and_submitted_once() {
    // Given
    let s = setup("claude", Some("SessionStart"));

    // When
    let sent = s.send(false);

    // Then
    assert_eq!((sent, s.typed()), (Ok(()), format!("{TYPED}\r")));
}

#[rstest]
#[case::suspended("SessionStart", LEADER, "not in front")]
#[case::child_group_in_front("SessionStart", AGENT + 1, "not in front")]
#[case::asks_for_permission("PermissionRequest", AGENT, "waiting for an answer")]
fn given_agent_that_would_not_read_it_when_prompting_then_nothing_is_typed(
    #[case] event: &str,
    #[case] front: u32,
    #[case] reason: &str,
) {
    // Given
    let s = setup("claude", Some(event));
    s.terminals.front.store(front, Ordering::SeqCst);
    s.processes.use_terminal(AGENT, front);

    // When
    let refused = s.send(true).unwrap_err();

    // Then
    assert!(refused.contains(reason), "{refused}");
    assert_eq!(s.typed(), "");
}

#[test]
fn given_agent_that_told_nothing_when_prompting_then_only_an_explicit_wish_types() {
    // Given
    let s = setup("claude", None);

    // When
    let refused = s.send(false).unwrap_err();
    let typed = s.typed();
    let sent = s.send(true);

    // Then
    assert!(refused.contains("has not told what it is doing"), "{refused}");
    assert_eq!((typed.as_str(), sent, s.typed()), ("", Ok(()), format!("{TYPED}\r")));
}

#[test]
fn given_question_that_opens_after_the_paste_when_prompting_then_it_is_not_answered() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let sessions = s.sessions.clone();
    s.after_typing(move || report(&sessions, "PermissionRequest"));

    // When
    let refused = s.send(false).unwrap_err();

    // Then
    assert!(refused.starts_with("the text was typed but not submitted"), "{refused}");
    assert_eq!(s.typed(), TYPED);
}

#[test]
fn given_program_that_took_the_number_of_the_agent_when_prompting_then_nothing_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.processes.end(AGENT);
    s.processes.run(AGENT, LEADER, LEADER, "vim", "/w/app");

    // When
    let refused = s.send(false);

    // Then
    assert!(refused.is_err());
    assert_eq!(s.typed(), "");
}

#[rstest]
#[case::it_starts_to_work("UserPromptSubmit", "\r")]
#[case::it_says_nothing("no event", "\r\r")]
fn given_agent_that_can_lose_an_enter_when_prompting_then_it_is_repeated_only_while_nothing_happens(
    #[case] event: &'static str,
    #[case] expected: &str,
) {
    // Given
    let s = setup("codex", Some("SessionStart"));
    let (sessions, typed) = (s.sessions.clone(), s.terminals.typed.clone());
    let watcher = std::thread::spawn(move || {
        support::eventually(|| typed.lock().unwrap().ends_with(b"\r"));
        report(&sessions, event);
    });

    // When
    let sent = s.send(false);
    watcher.join().unwrap();

    // Then
    assert_eq!((sent, s.typed()), (Ok(()), format!("{TYPED}{expected}")));
}

#[test]
fn given_agent_that_can_lose_an_enter_when_the_second_one_finds_the_terminal_full_then_it_is_tried_again() {
    // Given
    let s = setup("codex", Some("SessionStart"));
    let (refused, typed) = (s.terminals.refuse_input.clone(), s.terminals.typed.clone());
    let watcher = std::thread::spawn(move || {
        support::eventually(|| typed.lock().unwrap().ends_with(b"\r"));
        refused.store(2, Ordering::SeqCst);
    });

    // When
    let sent = s.send(false);
    watcher.join().unwrap();

    // Then
    assert_eq!((sent, s.typed()), (Ok(()), format!("{TYPED}\r\r")));
}

#[test]
fn given_agent_that_can_lose_an_enter_when_somebody_types_meanwhile_then_it_is_not_repeated() {
    // Given
    let s = setup("codex", Some("SessionStart"));
    let (sessions, typed) = (s.sessions.clone(), s.terminals.typed.clone());
    let somebody = std::thread::spawn(move || {
        support::eventually(|| typed.lock().unwrap().ends_with(b"\r"));
        sessions.input(&sessions.all()[0].id).unwrap().write_whole(b"rm").unwrap();
    });

    // When
    let sent = s.send(false);
    somebody.join().unwrap();

    // Then
    assert_eq!((sent, s.typed()), (Ok(()), format!("{TYPED}\rrm")));
}

#[test]
fn given_text_somebody_typed_after_the_paste_when_prompting_then_it_is_not_submitted() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let sessions = s.sessions.clone();
    s.after_typing(move || sessions.input(&sessions.all()[0].id).unwrap().write_whole(b" and rm -r").unwrap());

    // When
    let refused = s.send(false).unwrap_err();

    // Then
    assert!(refused.starts_with("the text was typed but not submitted"), "{refused}");
    assert_eq!(s.typed(), format!("{TYPED} and rm -r"));
}

#[rstest]
#[case::before_it_is_typed(0, "")]
#[case::before_it_is_submitted(1, TYPED)]
fn given_prompt_that_is_not_wanted_any_more_when_sending_it_then_it_is_not_submitted(
    #[case] wanted: usize,
    #[case] expected: &str,
) {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let asked = AtomicUsize::new(0);
    let is_wanted = || (asked.fetch_add(1, Ordering::SeqCst) < wanted).then_some(());

    // When
    let sent = Prompts::default().send_while(&s.sessions, &s.agent, "fix `it`", Manner::Careful, is_wanted);

    // Then
    assert!(sent.is_err());
    assert_eq!(s.typed(), expected);
}

#[rstest]
#[case::before_it_is_typed(0, "")]
#[case::before_it_is_submitted(1, TYPED)]
#[case::before_it_is_submitted_again(2, "\u{1b}[200~fix `it`\u{1b}[201~\r")]
fn given_agent_that_asks_something_while_its_screen_is_looked_at_when_sending_a_prompt_then_no_key_answers_it(
    #[case] looks: usize,
    #[case] expected: &str,
) {
    // Given
    let s = setup("codex", Some("SessionStart"));
    let looked = AtomicUsize::new(0);
    let asks = || (looked.fetch_add(1, Ordering::SeqCst) == looks).then(|| report(&s.sessions, "PermissionRequest"));
    let look = || asks().or(Some(()));

    // When
    let _ = Prompts::default().send_while(&s.sessions, &s.agent, "fix `it`", Manner::Careful, look);

    // Then
    assert_eq!(s.typed(), expected);
}

/// Its program is looked at after the screen and right before a key.
#[rstest]
#[case::submitted(1, TYPED, true)]
#[case::submitted_again(2, "\u{1b}[200~fix `it`\u{1b}[201~\r", false)]
fn given_agent_that_asks_something_after_its_screen_was_looked_at_when_it_is_about_to_be_then_no_key_answers_it(
    #[case] looks: usize,
    #[case] expected: &str,
    #[case] is_told: bool,
) {
    // Given
    let s = setup("codex", Some("SessionStart"));
    let looked = AtomicUsize::new(0);
    let asks = || {
        let sessions = s.sessions.clone();
        *s.terminals.while_looking.lock().unwrap() = Some(Box::new(move || report(&sessions, "PermissionRequest")));
    };
    let look = || (looked.fetch_add(1, Ordering::SeqCst) == looks).then(asks).or(Some(()));

    // When
    let sent = Prompts::default().send_while(&s.sessions, &s.agent, "fix `it`", Manner::Careful, look);

    // Then
    let why = sent.err().map(|unsent| unsent.failure.message).unwrap_or_default();
    assert_eq!((why.contains("is waiting for an answer"), s.typed()), (is_told, expected.to_owned()));
}

#[rstest]
#[case::shows_a_list("claude", 1, false, TYPED.to_owned())]
#[case::shows_nothing_of_the_kind("claude", 1, true, format!("{TYPED}\r"))]
#[case::shows_a_list_before_the_second_enter("codex", 2, false, format!("{TYPED}\r"))]
#[case::shows_nothing_before_the_second_enter("codex", 2, true, format!("{TYPED}\r\r"))]
fn given_screen_that_has_changed_since_it_was_looked_at_when_submitting_then_it_is_looked_at_again(
    #[case] program: &str,
    #[case] changes_after: usize,
    #[case] allows: bool,
    #[case] expected: String,
) {
    // Given
    let s = setup(program, Some("SessionStart"));
    let looked = AtomicUsize::new(0);
    let writes = || {
        let output = s.terminals.output.clone();
        *s.terminals.while_looking.lock().unwrap() = Some(Box::new(move || output.store(1, Ordering::SeqCst)));
    };
    let look = || {
        let nth = looked.fetch_add(1, Ordering::SeqCst);
        (nth == changes_after).then(writes);
        (nth <= changes_after || allows).then_some(())
    };

    // When
    let _ = Prompts::default().send_while(&s.sessions, &s.agent, "fix `it`", Manner::Seen, look);

    // Then
    assert_eq!((looked.load(Ordering::SeqCst), s.typed()), (changes_after + 2, expected));
}

/// The one in the background was started last.
#[test]
fn given_another_agent_that_asks_in_the_background_of_the_terminal_when_prompting_the_one_in_front_then_it_is_submitted()
 {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.clock.0.fetch_add(60_000, Ordering::SeqCst);
    s.processes.run(LATER, LEADER, LEADER, "claude", "/w/app");
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| Some(None));
    let event = json!({"hook_event_name": "PermissionRequest", "session_id": "c2"});
    s.sessions.agents().report(AgentKind::Claude, LATER, &event, &|| s.sessions.places(), &|_| Some(None));
    let asking: Vec<_> = s.sessions.agents().all().iter().map(|agent| agent.is_asking()).collect();

    // When
    let sent = s.send(false);

    // Then
    assert_eq!(asking.iter().filter(|is_asking| **is_asking).count(), 1);
    assert_eq!((sent, s.typed()), (Ok(()), format!("{TYPED}\r")));
}

#[rstest]
#[case::still_wanted(usize::MAX, true, format!("{TYPED}\r"))]
#[case::not_wanted_any_more(2, false, TYPED.to_owned())]
fn given_program_that_has_not_read_the_text_yet_when_submitting_it_then_the_user_can_still_say_no(
    #[case] wanted: usize,
    #[case] is_sent: bool,
    #[case] expected: String,
) {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let refused = s.terminals.refuse_input.clone();
    s.after_typing(move || refused.store(2, Ordering::SeqCst));
    let asked = AtomicUsize::new(0);
    let is_wanted = || (asked.fetch_add(1, Ordering::SeqCst) < wanted).then_some(());

    // When
    let sent = Prompts::default().send_while(&s.sessions, &s.agent, "fix `it`", Manner::Careful, is_wanted);

    // Then
    assert_eq!((sent.is_ok(), &s.typed()[..expected.len()]), (is_sent, expected.as_str()));
    assert_eq!(s.typed().contains('\r'), is_sent);
}

/// Looks at what was typed when it is let go.
struct Permit<'a>(&'a Setup, &'a Mutex<Vec<String>>);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.1.lock().unwrap().push(self.0.typed());
    }
}

#[test]
fn given_user_who_may_say_no_when_sending_a_prompt_then_what_allows_it_is_held_until_each_part_was_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let seen = Mutex::new(Vec::new());

    // When
    let sent =
        Prompts::default().send_while(&s.sessions, &s.agent, "fix `it`", Manner::Careful, || Some(Permit(&s, &seen)));

    // Then
    assert!(sent.is_ok());
    let submitted = format!("{TYPED}\r");
    assert_eq!(seen.lock().unwrap()[..2], [TYPED.to_owned(), submitted]);
}

/// The new program may be anything, also a shell.
#[test]
fn given_terminal_restarted_after_the_paste_when_prompting_then_enter_does_not_reach_the_new_program() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let (sessions, terminals) = (s.sessions.clone(), s.terminals.clone());
    // Nobody can restart it while something is being typed, so this happens at the next look at it.
    let while_looking = s.terminals.while_looking.clone();
    s.after_typing(move || *while_looking.lock().unwrap() = Some(Box::new(move || restart(&sessions, &terminals))));

    // When
    let refused = s.send(false).unwrap_err();

    // Then
    assert!(refused.starts_with("the text was typed but not submitted"), "{refused}");
    assert_eq!(s.typed(), TYPED);
}

#[test]
fn given_question_when_the_user_presses_escape_and_nothing_follows_then_a_prompt_is_accepted_again() {
    // Given
    let s = setup("claude", Some("PermissionRequest"));
    s.sessions.input(&s.sessions.all()[0].id).unwrap().write_all(b"\x1b", || true).unwrap();
    s.clock.0.store(5_000, Ordering::SeqCst);

    // When
    s.sessions.agents().scan(&|| s.sessions.places(), &|_| Some(None));
    let activity = s.sessions.agents().get(&s.agent).unwrap().status.activity;
    let sent = s.send(false);

    // Then
    assert!(matches!(activity, Activity::Done(_)), "{activity:?}");
    assert_eq!(sent, Ok(()));
}

#[rstest]
#[case::looks_the_same_when_it_asks("claude", "✳ Fix login", true)]
#[case::looks_the_same_when_it_works("pi", "app", true)]
#[case::says_when_it_asks("codex", "app", false)]
fn given_agent_known_by_its_title_when_prompting_then_it_counts_only_if_a_question_would_show(
    #[case] command: &str,
    #[case] title: &str,
    #[case] is_refused: bool,
) {
    // Given
    let s = setup(command, None);
    s.clock.0.store(5_000, Ordering::SeqCst);
    s.sessions.agents().titled(
        &s.sessions.all()[0].id,
        title,
        Some(AGENT),
        Some(LEADER),
        s.clock.0.load(Ordering::SeqCst),
    );

    // When
    let sent = s.send(false);

    // Then
    assert_eq!(sent.is_err_and(|e| e.contains("may be asking something")), is_refused);
}

#[rstest]
#[case::plain("/model")]
#[case::behind_a_letter_that_is_not_pasted("\0/model")]
fn given_command_of_the_agent_when_prompting_then_enter_is_not_repeated(#[case] text: &str) {
    // Given
    let s = setup("codex", Some("SessionStart"));

    // When
    let sent = Prompts::default().send(&s.sessions, &s.agent, text, Manner::Careful);

    // Then
    assert!(sent.is_ok());
    assert_eq!(s.typed(), "\x1b[200~/model\x1b[201~\r");
}

#[test]
fn given_report_that_anything_could_have_printed_when_prompting_then_an_explicit_wish_is_needed() {
    // Given
    let s = setup("claude", None);
    s.sessions.agents().heard(&s.sessions.all()[0].id, Signal::Working);

    // When
    let refused = s.send(false);

    // Then
    assert!(refused.unwrap_err().contains("may be asking something"));
    assert_eq!(s.typed(), "");
}

#[rstest]
#[case::spinner("\u{2802} Fix login", false)]
#[case::rest_which_a_question_looks_like("✳ Fix login", true)]
fn given_agent_whose_hooks_are_silent_for_long_when_prompting_then_only_a_working_title_is_enough(
    #[case] title: &str,
    #[case] is_refused: bool,
) {
    // Given
    let s = setup("claude", Some("UserPromptSubmit"));
    s.clock.0.store(125_000, Ordering::SeqCst);
    s.sessions.agents().titled(
        &s.sessions.all()[0].id,
        title,
        Some(AGENT),
        Some(LEADER),
        s.clock.0.load(Ordering::SeqCst),
    );

    // When
    let sent = s.send(false);

    // Then
    assert_eq!(sent.is_err_and(|e| e.contains("may be asking something")), is_refused);
}
#[test]
fn given_agent_waiting_for_background_work_when_prompted_as_working_then_it_does_not_start_a_new_turn() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    wait_for_background(&s.sessions);

    // When
    let refused = Prompts::default().check(&s.sessions, &s.agent, Manner::Working).unwrap_err();

    // Then
    assert!(refused.message.contains("does not work"), "{}", refused.message);
    assert_eq!(s.typed(), "");
}

#[test]
fn given_background_work_known_by_a_resting_title_when_prompted_then_it_is_not_taken_for_a_question() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    wait_for_background(&s.sessions);
    s.clock.0.store(125_000, Ordering::SeqCst);
    s.sessions.agents().titled(
        &s.sessions.all()[0].id,
        "✳ Fix login",
        Some(AGENT),
        Some(LEADER),
        s.clock.0.load(Ordering::SeqCst),
    );

    // When
    let sent = s.send(false);

    // Then
    assert_eq!(sent, Ok(()));
    assert_eq!(s.typed(), format!("{TYPED}\r"));
}

#[test]
fn given_agent_without_readable_start_time_when_prompting_on_a_free_line_then_the_prompt_is_typed_and_submitted() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.processes.hide_started(AGENT);

    // When
    let sent = Prompts::default()
        .send_while(&s.sessions, &s.agent, "fix `it`", Manner::Seen, || Some(()))
        .map_err(|e| Failure::from(e).message);

    // Then
    assert_eq!((sent, s.typed()), (Ok(()), format!("{TYPED}\r")));
}

#[test]
fn given_recorded_start_time_missing_when_sending_a_review_note_then_nothing_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.processes.hide_started(AGENT);
    let workspace = WorkspaceId::new("ws_app");

    // When
    let refused = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message)
        .unwrap_err();

    // Then
    assert!(refused.contains("cannot tell where it works yet"), "{refused}");
    assert_eq!(s.typed(), "");
}

#[test]
fn given_agent_in_the_worktree_with_an_empty_line_when_sending_a_review_note_then_it_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let workspace = WorkspaceId::new("ws_app");

    // When
    let sent = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message);

    // Then
    assert_eq!((sent, s.typed()), (Ok(()), format!("{TYPED}\r")));
}

#[test]
fn given_text_on_the_agents_line_when_sending_a_review_note_then_neither_text_is_touched() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let session = s.sessions.all()[0].id.clone();
    s.sessions.input(&session).unwrap().write_whole(b"mine").unwrap();
    let before = s.typed();
    let workspace = WorkspaceId::new("ws_app");

    // When
    let refused = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message)
        .unwrap_err();

    // Then
    assert!(refused.contains("typing there"), "{refused}");
    assert_eq!(s.typed(), before);
}

#[test]
fn given_agent_moved_to_another_worktree_when_sending_a_review_note_then_nothing_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let other = WorkspaceId::new("ws_other");

    // When
    let refused = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&other, app_owner), false)
        .map_err(|e| Failure::from(e).message)
        .unwrap_err();

    // Then
    assert!(refused.contains("another worktree"), "{refused}");
    assert_eq!(s.typed(), "");
}

#[test]
fn given_unknown_agent_when_sending_an_unsure_review_note_then_it_is_typed_on_an_empty_line() {
    // Given
    let s = setup("claude", None);
    let workspace = WorkspaceId::new("ws_app");

    // When
    let refused = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message)
        .unwrap_err();
    let sent = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), true)
        .map_err(|e| Failure::from(e).message);

    // Then
    assert!(refused.contains("has not told what it is doing"), "{refused}");
    assert_eq!((sent, s.typed()), (Ok(()), format!("{TYPED}\r")));
}

#[test]
fn given_process_in_another_folder_than_the_recorded_worktree_when_sending_a_review_note_then_nothing_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.processes.move_to(AGENT, "/w/other/packages");
    let workspace = WorkspaceId::new("ws_app");

    // When
    let refused = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message)
        .unwrap_err();

    // Then
    assert!(refused.contains("another worktree"), "{refused}");
    assert_eq!(s.typed(), "");
}

#[test]
fn given_process_whose_folder_cannot_be_verified_when_sending_a_review_note_then_nothing_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.processes.move_to(AGENT, "");
    let workspace = WorkspaceId::new("ws_app");

    // When
    let refused = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message)
        .unwrap_err();

    // Then
    assert!(refused.contains("cannot tell where it works"), "{refused}");
    assert_eq!(s.typed(), "");
}

#[test]
fn given_process_moved_before_paste_when_pasting_a_review_note_then_nothing_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    let session = s.sessions.all()[0].id.clone();
    let input = s.sessions.input(&session).unwrap();
    let workspace = WorkspaceId::new("ws_app");
    let front = input.foreground().unwrap();
    let target = Target {
        agent: &s.agent,
        front,
        worktree: in_worktree(&workspace, app_owner),
        checks_asking: true,
        needs_paste: false,
    };
    s.processes.move_to(AGENT, "/w/other/packages");

    // When
    let pasted = input.paste_untouched(&target, input.typing_count(), b"review").unwrap();

    // Then
    assert!(!pasted);
    assert_eq!(s.typed(), "");
}

#[test]
fn given_agent_that_may_be_asking_before_paste_when_pasting_a_review_note_then_nothing_is_typed() {
    // Given
    let s = setup("claude", None);
    let session = s.sessions.all()[0].id.clone();
    let input = s.sessions.input(&session).unwrap();
    let workspace = WorkspaceId::new("ws_app");
    let front = input.foreground().unwrap();
    let target = Target {
        agent: &s.agent,
        front,
        worktree: in_worktree(&workspace, app_owner),
        checks_asking: true,
        needs_paste: false,
    };

    // When
    let pasted = input.paste_untouched(&target, input.typing_count(), b"review").unwrap();

    // Then
    assert!(!pasted);
    assert_eq!(s.typed(), "");
}

#[test]
fn given_process_in_folder_with_similar_name_when_sending_a_review_note_then_nothing_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.processes.move_to(AGENT, "/w/app-old");
    let workspace = WorkspaceId::new("ws_app");

    // When
    let refused = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message)
        .unwrap_err();

    // Then
    assert!(refused.contains("no verifiable worktree"), "{refused}");
    assert_eq!(s.typed(), "");
}

fn owner_of_review(nested: bool, dir: &Path) -> Option<WorkspaceId> {
    if !dir.starts_with("/w/app") {
        return None;
    }
    if nested { Some(WorkspaceId::new("ws_other")) } else { Some(WorkspaceId::new("ws_app")) }
}

/// Records when the permit is dropped.
struct PermitFlag(Arc<AtomicBool>);

impl Drop for PermitFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Takes the queued guarded write a review note is waiting on.
fn held_guarded(s: &Setup) -> support::HeldGuarded {
    use std::collections::VecDeque;
    support::eventually(|| !s.terminals.guarded.lock().unwrap().is_empty());
    let mut queue: std::sync::MutexGuard<'_, VecDeque<support::HeldGuarded>> = s.terminals.guarded.lock().unwrap();
    queue.pop_front().unwrap()
}

#[test]
fn given_owner_changed_after_review_paste_was_queued_when_writer_checks_then_nothing_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let nested = Arc::new(AtomicBool::new(false));
    let owner = nested.clone();
    let place = Some(Where::new(WorkspaceId::new("ws_app"), move |dir: &Path| {
        owner_of_review(owner.load(Ordering::SeqCst), dir)
    }));
    let (sessions, agent) = (s.sessions.clone(), s.agent.clone());
    let sending =
        std::thread::spawn(move || Prompts::default().send_review(&sessions, &agent, "fix `it`", place, false));
    let held = held_guarded(&s);

    // When
    nested.store(true, Ordering::SeqCst);
    held.settle();
    let failure = Failure::from(sending.join().unwrap().unwrap_err());

    // Then
    assert!(failure.message.contains("typing there"), "{}", failure.message);
    assert_eq!(s.typed(), "");
}

/// The program does not read, so the note waits in the queue of its terminal.
#[test]
fn given_review_note_that_waits_to_be_written_when_it_is_taken_back_then_it_is_never_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let place = in_worktree(&WorkspaceId::new("ws_app"), app_owner);
    let is_unwanted = Arc::new(AtomicBool::new(false));
    let (sessions, agent, stop) = (s.sessions.clone(), s.agent.clone(), is_unwanted.clone());
    let sending = std::thread::spawn(move || {
        let stop = || stop.load(Ordering::SeqCst);
        Prompts::default().send_review_when(&sessions, &agent, "fix `it`", place, false, stop)
    });
    let held = held_guarded(&s);

    // When
    is_unwanted.store(true, Ordering::SeqCst);
    let since = Instant::now();
    let unsent = sending.join().unwrap().unwrap_err();
    let took = since.elapsed();
    held.settle();

    // Then
    assert!(took < Duration::from_secs(5), "it waited for as long as the program may take to read: {took:?}");
    assert!(!unsent.is_typed());
    assert_eq!(s.typed(), "");
    assert!(!s.sessions.input_unknown(&s.sessions.all()[0].id));
}

#[test]
fn given_guarded_paste_that_times_out_before_writing_when_sending_review_note_then_line_stays_clear() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let workspace = WorkspaceId::new("ws_app");
    let place = in_worktree(&workspace, app_owner);
    let (sessions, agent) = (s.sessions.clone(), s.agent.clone());
    let sending =
        std::thread::spawn(move || Prompts::default().send_review(&sessions, &agent, "fix `it`", place, false));
    let held = held_guarded(&s);

    // When
    held.settle_full();
    let failure = Failure::from(sending.join().unwrap().unwrap_err());
    let session = s.sessions.all()[0].id.clone();

    // Then
    assert!(failure.message.contains("typing there"), "{}", failure.message);
    assert!(!failure.message.contains("typed but not submitted"), "{}", failure.message);
    assert!(!s.sessions.input_unknown(&session));
    assert_eq!(s.typed(), "");
}

#[test]
fn given_partial_paste_when_sending_review_note_then_it_says_text_may_have_arrived_and_refuses_sends() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let workspace = WorkspaceId::new("ws_app");
    let place = in_worktree(&workspace, app_owner);
    let (sessions, agent) = (s.sessions.clone(), s.agent.clone());
    let sending =
        std::thread::spawn(move || Prompts::default().send_review(&sessions, &agent, "fix `it`", place, false));
    let held = held_guarded(&s);

    // When
    held.settle_partly(6);
    let failure = Failure::from(sending.join().unwrap().unwrap_err());
    let session = s.sessions.all()[0].id.clone();
    let before = s.typed();
    let refused = s.send(false).unwrap_err();

    // Then
    assert!(failure.message.contains("typed but not submitted"), "{}", failure.message);
    assert!(failure.message.contains("only part of the text may have reached"), "{}", failure.message);
    assert!(s.sessions.input_unknown(&session));
    assert_eq!(s.typed(), "\x1b[200~");
    assert!(refused.contains("partial paste"), "{refused}");
    assert_eq!(s.typed(), before);
}

#[rstest]
#[case::raw(b"\x03")]
#[case::kitty(b"\x1b[99;5u")]
#[case::kitty_plain(b"\x1b[99;5:1u")]
#[case::enter(b"\r")]
#[case::kitty_enter(b"\x1b[13u")]
#[case::ctrl_u(b"\x15")]
#[case::kitty_ctrl_u(b"\x1b[117;5u")]
#[case::kitty_ctrl_u_plain(b"\x1b[117;5:1u")]
fn given_partial_paste_when_user_interrupts_then_another_review_note_can_be_sent(#[case] interrupt: &[u8]) {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let workspace = WorkspaceId::new("ws_app");
    let place = in_worktree(&workspace, app_owner);
    let (sessions, agent) = (s.sessions.clone(), s.agent.clone());
    let sending =
        std::thread::spawn(move || Prompts::default().send_review(&sessions, &agent, "fix `it`", place, false));
    let held = held_guarded(&s);
    held.settle_partly(3);
    let _ = sending.join().unwrap();
    let session = s.sessions.all()[0].id.clone();
    let input = s.sessions.input(&session).unwrap();

    // When
    input.write_whole(interrupt).unwrap();
    s.terminals.defer_guarded.store(false, Ordering::SeqCst);
    let sent = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message);

    // Then
    assert!(!s.sessions.input_unknown(&session));
    assert!(!s.sessions.has_draft(&session));
    assert_eq!(sent, Ok(()));
    let expected = format!("\x1b[2{}{TYPED}\r", String::from_utf8_lossy(interrupt));
    assert_eq!(s.typed(), expected);
}

/// Nobody knows how much of it arrived, so nobody can count how much was deleted.
#[test]
fn given_partial_paste_when_the_user_deletes_letters_then_the_line_stays_unknown() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let place = in_worktree(&WorkspaceId::new("ws_app"), app_owner);
    let (sessions, agent) = (s.sessions.clone(), s.agent.clone());
    let sending =
        std::thread::spawn(move || Prompts::default().send_review(&sessions, &agent, "fix `it`", place, false));
    let held = held_guarded(&s);
    held.settle_partly(6);
    let _ = sending.join().unwrap();
    let session = s.sessions.all()[0].id.clone();
    let input = s.sessions.input(&session).unwrap();

    // When
    input.write_whole(&[0x7f; 40]).unwrap();

    // Then
    assert!(s.sessions.input_unknown(&session));
}

#[test]
fn given_ctrl_c_during_review_paste_when_it_ends_partial_then_the_line_is_not_unknown() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let workspace = WorkspaceId::new("ws_app");
    let place = in_worktree(&workspace, app_owner);
    let (sessions, agent) = (s.sessions.clone(), s.agent.clone());
    let sending =
        std::thread::spawn(move || Prompts::default().send_review(&sessions, &agent, "fix `it`", place, false));
    let held = held_guarded(&s);
    let session = s.sessions.all()[0].id.clone();
    let input = s.sessions.input(&session).unwrap();

    // When
    input.write_whole(b"\x03").unwrap();
    held.settle_partly(6);
    let _ = sending.join().unwrap();
    s.terminals.defer_guarded.store(false, Ordering::SeqCst);
    let sent = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message);

    // Then
    assert!(!s.sessions.input_unknown(&session));
    assert!(!s.sessions.has_draft(&session));
    assert_eq!(sent, Ok(()));
}

#[test]
fn given_user_types_while_review_paste_is_rejected_when_it_settles_then_their_text_stays_in_the_draft() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let workspace = WorkspaceId::new("ws_app");
    let place = in_worktree(&workspace, app_owner);
    let (sessions, agent) = (s.sessions.clone(), s.agent.clone());
    let sending =
        std::thread::spawn(move || Prompts::default().send_review(&sessions, &agent, "fix `it`", place, false));
    let held = held_guarded(&s);
    let session = s.sessions.all()[0].id.clone();
    let input = s.sessions.input(&session).unwrap();

    // When
    input.write_whole(b"mine").unwrap();
    s.processes.move_to(AGENT, "/w/other/packages");
    held.settle();
    let failure = Failure::from(sending.join().unwrap().unwrap_err());

    // Then
    assert!(failure.message.contains("typing there"), "{}", failure.message);
    assert_eq!(s.typed(), "mine");
    assert!(!s.sessions.input_unknown(&session));
    assert!(s.sessions.has_draft(&session));
    assert_eq!(held.bytes(), TYPED.as_bytes());
}

#[test]
fn given_prompt_without_worktree_check_when_paste_waits_then_its_permit_is_released_before_the_writer_answers() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let released = Arc::new(AtomicBool::new(false));
    let flag = released.clone();
    let (sessions, agent) = (s.sessions.clone(), s.agent.clone());
    let sending = std::thread::spawn(move || {
        Prompts::default()
            .send_while(&sessions, &agent, "fix `it`", Manner::Seen, move || Some(PermitFlag(flag.clone())))
            .map_err(|e| Failure::from(e).message)
    });
    let held = held_guarded(&s);

    // When
    let while_waiting = released.load(Ordering::SeqCst);
    held.settle();
    let sent = sending.join().unwrap();

    // Then
    assert!(while_waiting);
    assert_eq!(sent, Ok(()));
    assert_eq!(s.typed(), format!("{TYPED}\r"));
}

#[test]
fn given_user_types_while_review_paste_is_written_when_it_settles_then_the_note_is_not_submitted_and_reports_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.defer_guarded.store(true, Ordering::SeqCst);
    let workspace = WorkspaceId::new("ws_app");
    let place = in_worktree(&workspace, app_owner);
    let (sessions, agent) = (s.sessions.clone(), s.agent.clone());
    let sending =
        std::thread::spawn(move || Prompts::default().send_review(&sessions, &agent, "fix `it`", place, false));
    let held = held_guarded(&s);
    let session = s.sessions.all()[0].id.clone();
    let input = s.sessions.input(&session).unwrap();

    // When
    input.write_whole(b"mine").unwrap();
    held.settle();
    let failure = Failure::from(sending.join().unwrap().unwrap_err());

    // Then
    assert!(failure.message.contains("typed but not submitted"), "{}", failure.message);
    assert!(failure.message.contains("typing there, too"), "{}", failure.message);
    assert_eq!(s.typed(), format!("mine{TYPED}"));
    assert!(s.sessions.has_draft(&session));
}

#[test]
fn given_program_that_does_not_take_bracketed_paste_when_sending_a_review_note_then_nothing_is_typed() {
    // Given
    let s = setup("claude", Some("SessionStart"));
    s.terminals.no_paste.store(true, Ordering::SeqCst);
    let workspace = WorkspaceId::new("ws_app");

    // When
    let refused = Prompts::default()
        .send_review(&s.sessions, &s.agent, "fix `it`", in_worktree(&workspace, app_owner), false)
        .map_err(|e| Failure::from(e).message)
        .unwrap_err();

    // Then
    assert!(refused.contains("bracketed paste"), "{refused}");
    assert_eq!(s.typed(), "");
}
