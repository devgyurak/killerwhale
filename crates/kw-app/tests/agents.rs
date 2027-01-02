//! Which running programs are recognized as agents, and where they belong.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use kw_app::agents::{AgentPorts, Agents, Place, TitleTry};
use kw_app::changes::Changes;
use kw_app::sessions::Move;
use kw_core::agent::{Activity, Agent, AgentKind, Crew, Need, Outcome, Parent, Signal};
use kw_core::id::{SessionId, WorkspaceId};
use kw_core::path::CanonicalPath;
use kw_core::project::Workspace;
use kw_core::removal::Known;
use rstest::rstest;
use serde_json::json;
use support::{Counter, FakeProcesses, LEADER, MemoryStore, SetClock};

struct Setup {
    agents: Agents,
    processes: Arc<FakeProcesses>,
    ports: AgentPorts,
    clock: Arc<SetClock>,
}

fn session() -> SessionId {
    SessionId::new("ses_1")
}

fn places() -> Vec<Place> {
    vec![Place {
        session: session(),
        leader: LEADER,
        title: String::new(),
        title_at: 0,
        title_front: None,
        foreground: None,
    }]
}

/// A monorepo at `/w/app` with a worktree at `/w/fix`.
fn owner(dir: &Path) -> Option<Option<WorkspaceId>> {
    let roots = [("/w/app", "ws_app"), ("/w/fix", "ws_fix")];
    let roots = roots.map(|(root, id)| (CanonicalPath::new(root).unwrap(), id));
    let dir = CanonicalPath::new(dir).ok()?;
    Some(roots.iter().find(|(root, _)| root.contains(&dir)).map(|(_, id)| WorkspaceId::new(*id)))
}

fn open(ports: &AgentPorts) -> Agents {
    Agents::open(ports.clone(), Arc::new(Changes::default()), &HashSet::from([session()])).unwrap()
}

/// One terminal whose shell runs in `/w/app`.
fn setup() -> Setup {
    let (processes, clock) = (Arc::new(FakeProcesses::default()), Arc::new(SetClock::default()));
    processes.run(LEADER, 1, LEADER, "-zsh", "/w/app");
    let ports = AgentPorts {
        store: Arc::new(MemoryStore::default()),
        clock: clock.clone(),
        ids: Arc::new(Counter::default()),
        processes: processes.clone(),
    };
    Setup { agents: open(&ports), processes, ports, clock }
}

impl Setup {
    fn scan(&self) {
        self.agents.scan(&places, &owner);
    }

    /// `meanwhile` happens when the owner of `/unsure` is looked up, which nobody can tell.
    fn scan_unsure(&self, meanwhile: impl Fn()) {
        self.agents.scan(&places, &|dir| {
            if dir != Path::new("/unsure") {
                return owner(dir);
            }
            meanwhile();
            None
        });
    }

    fn report(&self, pid: u32, event: &serde_json::Value) {
        self.agents.report(AgentKind::Claude, pid, event, &places, &owner);
    }

    fn only(&self) -> Agent {
        let all = self.agents.all();
        assert_eq!(all.len(), 1, "{all:?}");
        all[0].clone()
    }
}

#[rstest]
#[case::root("/w/app", "ws_app")]
#[case::direct_child("/w/app/packages", "ws_app")]
#[case::deep_child("/w/app/packages/web/src", "ws_app")]
#[case::subfolder_of_a_worktree("/w/fix/packages/web", "ws_fix")]
fn given_agent_started_in_any_folder_when_looking_then_it_belongs_to_the_workspace(
    #[case] folder: &str,
    #[case] expected: &str,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", folder);

    // When
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!(agent.workspace, Some(WorkspaceId::new(expected)));
    assert_eq!((agent.session, agent.cwd.to_str()), (Some(session()), Some(folder)));
}

#[test]
fn given_running_agent_when_it_moves_to_another_folder_then_it_stays_the_same_agent() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    let before = s.only();

    // When
    s.processes.move_to(200, "/w/fix/packages");
    s.report(200, &json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": "/w/fix/packages"}));
    s.scan();

    // Then
    let after = s.only();
    assert_eq!((after.id, after.workspace), (before.id, before.workspace));
    assert_eq!(after.status.activity, Activity::Working);
}

#[test]
fn given_agent_that_began_a_tool_when_it_is_silent_for_thirty_minutes_then_it_still_works() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.report(200, &json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "t1"}));

    // When
    s.clock.0.store(30 * 60 * 1000, Ordering::SeqCst);
    s.scan();

    // Then
    assert_eq!(s.only().status.activity, Activity::Working);
}

#[test]
fn given_agent_in_our_terminal_outside_every_workspace_when_a_project_is_added_then_it_joins_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/elsewhere/lib");
    s.scan();
    let before = s.only().workspace;

    // When
    s.agents.assign(|_| Some(Some(WorkspaceId::new("ws_new"))), |_| true, |_| false);

    // Then
    assert_eq!((before, s.only().workspace), (None, Some(WorkspaceId::new("ws_new"))));
}

/// The worktree around the folder is known, and git does not say whether the folder has one of its own.
#[rstest]
#[case::not_yet_answered(None, None)]
#[case::answered(Some(Some(WorkspaceId::new("ws_app"))), Some(WorkspaceId::new("ws_app")))]
fn given_agent_below_what_may_be_another_worktree_when_assigning_then_only_the_answer_of_git_counts(
    #[case] answer: Option<Option<WorkspaceId>>,
    #[case] expected: Option<WorkspaceId>,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/trees/new/packages");
    s.agents.scan(&places, &|_| answer.clone());

    // When
    s.agents.assign(owner, |_| true, |dir| dir.starts_with("/w/app/trees/new"));

    // Then
    assert_eq!(s.only().workspace, expected);
}

#[rstest]
#[case::went_along("/w/moved/packages", "/w/moved/packages")]
#[case::system_does_not_tell("", "/w/moved/packages")]
#[case::started_in_what_took_its_place("/w/fix/packages", "/w/fix/packages")]
fn given_running_agent_when_its_worktree_was_moved_then_it_follows_if_its_process_did(
    #[case] now: &str,
    #[case] expected: &str,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/fix/packages");
    s.scan();
    s.processes.move_to(200, now);
    let [from, to] = ["/w/fix", "/w/moved"].map(|path| CanonicalPath::new(path).unwrap());

    // When
    s.agents.follow(&[Move { workspace: WorkspaceId::new("ws_fix"), from, to }]);

    // Then
    assert_eq!(s.only().cwd.to_str(), Some(expected));
}

#[rstest]
#[case::to_a_workspace("/w/app/packages", "/w/app/packages")]
#[case::out_of_every_workspace("/elsewhere", "/w/fix/packages")]
fn given_agent_whose_folder_is_gone_when_assigning_then_its_process_tells_where_it_is(
    #[case] now: &str,
    #[case] expected: &str,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/fix/packages");
    s.scan();
    s.processes.move_to(200, now);

    // When
    s.agents.assign(owner, |dir| dir != Path::new("/w/fix/packages"), |_| false);

    // Then
    assert_eq!(s.only().cwd.to_str(), Some(expected));
}

/// git may take long to say where the agent is, and the agent does not wait for that.
#[test]
fn given_first_event_that_takes_long_when_the_next_one_comes_then_they_count_in_their_order() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    let (first, next) = (json!({"hook_event_name": "SessionStart"}), json!({"hook_event_name": "UserPromptSubmit"}));
    let (done, is_done) = std::sync::mpsc::channel();
    let is_done = std::sync::Mutex::new(is_done);

    // When
    std::thread::scope(|scope| {
        let send_next = std::sync::Once::new();
        let slow = |dir: &Path| {
            send_next.call_once(|| {
                let (s, next, done) = (&s, &next, done.clone());
                scope.spawn(move || {
                    s.report(200, next);
                    done.send(()).unwrap();
                });
                // Without an order it is done by then.
                let _ = is_done.lock().unwrap().recv_timeout(std::time::Duration::from_millis(500));
            });
            owner(dir)
        };
        s.agents.report(AgentKind::Claude, 200, &first, &places, &slow);
    });

    // Then
    assert_eq!(s.only().status.activity, Activity::Working);
}

#[test]
fn given_run_that_only_prints_an_answer_when_it_reports_then_it_is_no_agent() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude -p review", "/w/app/packages");

    // When
    s.scan();
    s.report(200, &json!({"hook_event_name": "SessionStart"}));

    // Then
    assert_eq!(s.agents.all(), []);
}

/// A script of the user that is called like the agent, and adds something to its command line.
#[rstest]
#[case::found_together(false, "claude -p review")]
#[case::script_found_first(true, "claude -p review")]
#[case::installed_with_node(false, "node /opt/bin/claude --print review")]
fn given_script_that_only_has_an_answer_printed_when_looking_then_it_is_no_agent_until_it_starts_one(
    #[case] is_slow: bool,
    #[case] once: &str,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    is_slow.then(|| s.scan());

    // When
    s.processes.run(201, 200, LEADER, once, "/w/fix/packages/web");
    s.processes.join(201, 200);
    s.report(201, &json!({"hook_event_name": "SessionStart"}));
    s.scan();
    let printing = s.agents.all();
    s.processes.end(201);
    s.processes.run(202, 200, LEADER, "claude", "/w/fix/packages/web");
    s.processes.join(202, 200);
    s.scan();

    // Then
    assert_eq!(printing, []);
    let agent = s.only();
    assert_eq!((agent.pid, agent.workspace), (Some(200), Some(WorkspaceId::new("ws_fix"))));
}

/// Asking git for the workspace of another agent holds the look up meanwhile.
#[rstest]
#[case::script_not_known(false)]
#[case::script_taken_for_an_agent(true)]
fn given_agent_that_reports_while_a_look_has_an_older_list_when_the_look_goes_on_then_the_agent_stays(
    #[case] is_known: bool,
) {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, LEADER, "codex", "/unsure");
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    is_known.then(|| s.scan_unsure(|| {}));
    s.processes.run(201, 200, LEADER, "claude -p prepare", "/w/app");
    s.processes.join(201, 200);
    (!is_known).then(|| s.scan_unsure(|| {}));

    // When
    s.scan_unsure(|| {
        s.processes.end(201);
        s.processes.end(202);
        s.processes.run(202, 200, LEADER, "claude", "/w/app/packages");
        s.processes.join(202, 200);
        s.report(202, &json!({"hook_event_name": "SessionStart", "session_id": "conversation-1"}));
    });

    // Then
    let agents = s.agents.all();
    let agent = agents.iter().find(|agent| agent.pid == Some(200)).unwrap();
    assert_eq!((agent.conversation.as_deref(), agent.ended_at), (Some("conversation-1"), None));
}

/// All in the process group of the script, as a shell that is not interactive starts them.
#[rstest]
#[case::reports_after_a_look(true)]
#[case::reports_first(false)]
fn given_script_that_starts_the_agent_through_a_program_nobody_knows_when_it_reports_then_it_is_the_agent(
    #[case] is_seen: bool,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "caffeinate -i claude", "/w/app");
    s.processes.run(202, 201, LEADER, "claude", "/w/fix/packages/web");
    [201, 202].into_iter().for_each(|pid| s.processes.join(pid, 200));
    is_seen.then(|| s.scan());

    // When
    s.report(202, &json!({"hook_event_name": "UserPromptSubmit", "session_id": "talk-1", "prompt": "Fix it"}));
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!((agent.pid, agent.workspace), (Some(200), Some(WorkspaceId::new("ws_fix"))));
    assert_eq!((agent.conversation.as_deref(), agent.status.activity), (Some("talk-1"), Activity::Working));
    assert_eq!(agent.crew, Crew::default());
}

/// Grok sends the events of a subagent from a session of its own.
#[test]
fn given_grok_with_nested_subagents_when_they_report_then_the_agent_keeps_its_conversation_and_each_its_parent() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "grok", "/w/app/packages/web");
    s.scan();
    let starts = |by: &str, id: &str| json!({"hookEventName": "subagent_start", "sessionId": by, "subagentId": id, "subagentType": "explore", "description": id});

    // When
    s.report(200, &json!({"hookEventName": "user_prompt_submit", "sessionId": "talk-1", "prompt": "Fix it"}));
    s.report(200, &starts("talk-1", "a1"));
    s.report(200, &json!({"hookEventName": "pre_tool_use", "sessionId": "a1", "subagentType": "explore", "toolName": "read_file"}));
    s.report(200, &starts("a1", "a2"));
    s.report(200, &json!({"hookEventName": "session_end", "sessionId": "a2", "subagentType": "explore"}));
    // The only event that does not say it is from a subagent.
    s.report(200, &json!({"hookEventName": "notification", "notificationType": "agent_error", "sessionId": "a1", "message": "not allowed"}));

    // Then
    let agent = s.only();
    let crew: Vec<_> = agent.crew.members().iter().map(|one| (one.id.as_str(), &one.parent, one.is_alive())).collect();
    assert_eq!(agent.conversation.as_deref(), Some("talk-1"));
    assert!(agent.ended_at.is_none() && agent.status.activity == Activity::Working, "{agent:?}");
    assert_eq!(crew, [("a1", &Parent::Agent, true), ("a2", &Parent::Subagent("a1".into()), false)]);
}

/// What a subagent does is written down beside the conversation in which it began.
#[test]
fn given_agent_that_begins_another_conversation_when_it_starts_subagents_then_each_keeps_its_own() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "grok", "/w/app/packages/web");
    s.scan();
    let starts = |by: &str, id: &str| json!({"hookEventName": "subagent_start", "sessionId": by, "subagentId": id, "subagentType": "explore"});
    let asks = |talk: &str| json!({"hookEventName": "user_prompt_submit", "sessionId": talk, "prompt": "Fix it"});
    s.report(200, &asks("talk-1"));
    s.report(200, &starts("talk-1", "a1"));

    // When
    s.report(200, &asks("talk-2"));
    s.report(200, &starts("talk-2", "a2"));

    // Then
    let agent = s.only();
    let began: Vec<_> = agent.crew.members().iter().map(|one| (one.id.as_str(), one.conversation.as_deref())).collect();
    assert_eq!(began, [("a1", Some("talk-1")), ("a2", Some("talk-2"))]);
}

/// The next event of the agent can be from another conversation.
#[test]
fn given_subagent_of_an_agent_whose_conversation_is_unknown_when_it_begins_then_it_gets_the_one_it_tells() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages/web");
    s.scan();

    // When
    s.report(
        200,
        &json!({"hook_event_name": "SubagentStart", "session_id": "talk-1", "agent_id": "a1", "agent_type": "Explore"}),
    );
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "session_id": "talk-2", "prompt": "Fix it"}));

    // Then
    assert_eq!(s.only().crew.members()[0].conversation.as_deref(), Some("talk-1"));
}

/// Events of a subagent of Codex do not tell the conversation of its agent, and the next one of the agent is about a tool.
#[test]
fn given_subagent_that_began_before_the_conversation_was_known_when_its_agent_uses_a_tool_then_it_gets_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app/packages/web");
    s.scan();
    let start =
        json!({"hook_event_name": "SubagentStart", "session_id": "a1", "agent_id": "a1", "agent_type": "Explore"});
    s.agents.report(AgentKind::Codex, 200, &start, &places, &owner);
    let before = s.only().crew.members()[0].conversation.clone();

    // When
    let tool = json!({"hook_event_name": "PostToolUse", "session_id": "talk-1", "tool_name": "Read"});
    s.agents.report(AgentKind::Codex, 200, &tool, &places, &owner);

    // Then
    assert_eq!((before, s.only().crew.members()[0].conversation.as_deref()), (None, Some("talk-1")));
}

/// Installed with npm it is a launcher and the program.
#[rstest]
#[case::reports_after_a_look(true)]
#[case::reports_first(false)]
fn given_script_that_starts_a_launcher_through_a_program_nobody_knows_when_it_reports_then_all_are_one_agent(
    #[case] is_seen: bool,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/codex", "/w/app");
    s.processes.run(201, 200, LEADER, "caffeinate -i codex", "/w/app");
    s.processes.run(202, 201, LEADER, "node /opt/bin/codex", "/w/fix/packages/web");
    s.processes.run(203, 202, LEADER, "/opt/lib/codex-aarch64-apple-darwin", "/w/fix/packages/web");
    (201..=203).for_each(|pid| s.processes.join(pid, 200));
    is_seen.then(|| s.scan());

    // When
    let event = json!({"hook_event_name": "UserPromptSubmit", "session_id": "talk-1", "prompt": "Fix it"});
    s.agents.report(AgentKind::Codex, 203, &event, &places, &owner);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!((agent.pid, agent.workspace), (Some(200), Some(WorkspaceId::new("ws_fix"))));
    assert_eq!((agent.conversation.as_deref(), agent.status.activity), (Some("talk-1"), Activity::Working));
    assert_eq!(agent.crew, Crew::default());
}

#[test]
fn given_agent_behind_a_program_nobody_knows_when_it_starts_others_then_only_those_are_below_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "caffeinate -i claude", "/w/app");
    s.processes.run(202, 201, LEADER, "claude", "/w/app/packages");
    s.processes.run(203, 202, LEADER, "claude -p title", "/w/app");
    (201..=203).for_each(|pid| s.processes.join(pid, 200));

    // When
    s.processes.run(204, 202, LEADER, "/bin/zsh -c codex", "/w/app");
    s.processes.run(205, 204, LEADER, "codex", "/w/app");
    s.scan();

    // Then
    let agent = s.only();
    let below: Vec<_> = agent.crew.members().iter().map(|one| (one.id.starts_with("pid:205@"), &one.parent)).collect();
    assert_eq!(below, [(true, &Parent::Agent)]);
}

#[test]
fn given_script_that_starts_the_agent_through_a_program_nobody_knows_when_looking_then_the_folder_of_the_agent_counts()
{
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "caffeinate -i claude", "/w/app");
    s.processes.run(202, 201, LEADER, "claude", "/w/fix/packages/web");
    [201, 202].into_iter().for_each(|pid| s.processes.join(pid, 200));

    // When
    s.scan();

    // Then
    assert_eq!(s.only().workspace, Some(WorkspaceId::new("ws_fix")));
}

/// An agent starts the commands for its tasks in process groups of their own.
#[rstest]
#[case::by_the_agent_in_another_group(201, "claude", 203)]
#[case::by_the_agent_and_only_prints(201, "claude -p title", 200)]
#[case::by_the_script_in_another_group(200, "claude", 203)]
#[case::by_the_script_and_only_prints(200, "claude -p title", 200)]
fn given_agent_below_a_script_when_another_is_started_through_a_shell_then_that_one_does_not_speak_for_it(
    #[case] parent: u32,
    #[case] command: &str,
    #[case] group: u32,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "claude", "/w/app/packages");
    s.processes.run(203, parent, LEADER, "/bin/zsh -c run", "/w/app");
    s.processes.run(204, 203, LEADER, command, "/w/fix/packages/web");
    s.processes.join(201, 200);
    [203, 204].into_iter().for_each(|pid| s.processes.join(pid, group));
    s.scan();

    // When
    s.report(204, &json!({"hook_event_name": "UserPromptSubmit", "session_id": "talk-2", "prompt": "Fix it"}));

    // Then
    let agent = s.only();
    assert_eq!((agent.conversation, agent.cwd.to_str()), (None, Some("/w/app/packages")));
}

/// Its name says nothing, but only an agent has our hook.
#[test]
fn given_agent_with_an_unknown_name_below_a_script_when_an_answer_is_printed_meanwhile_then_it_is_still_heard() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "/opt/agents/current", "/w/fix/packages/web");
    s.processes.run(202, 201, LEADER, "claude -p title", "/w/app");
    [201, 202].into_iter().for_each(|pid| s.processes.join(pid, 200));

    // When
    s.report(201, &json!({"hook_event_name": "UserPromptSubmit", "session_id": "talk-1", "prompt": "Fix it"}));
    s.scan();
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!((agent.conversation.as_deref(), agent.ended_at), (Some("talk-1"), None));
    assert_eq!((agent.status.activity, agent.workspace), (Activity::Working, Some(WorkspaceId::new("ws_fix"))));
}

/// While git hangs, each question takes a minute, and the next events of the agent wait.
#[rstest]
#[case::program("claude")]
#[case::installed_with_node("node /opt/bin/claude")]
#[case::script_of_a_shell("/bin/sh /home/me/bin/claude")]
fn given_agent_that_reports_first_when_its_workspace_is_looked_up_then_git_is_asked_only_once(#[case] command: &str) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, command, "/w/app/packages");
    let asked = std::cell::Cell::new(0);
    let counting = |dir: &Path| {
        asked.set(asked.get() + 1);
        owner(dir)
    };

    // When
    s.agents.report(AgentKind::Claude, 200, &json!({"hook_event_name": "SessionStart"}), &places, &counting);

    // Then
    assert_eq!((asked.get(), s.only().workspace), (1, Some(WorkspaceId::new("ws_app"))));
}

#[test]
fn given_agent_behind_a_program_nobody_knows_when_its_script_has_an_answer_printed_then_it_stays() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "caffeinate -i claude", "/w/app");
    s.processes.run(202, 201, LEADER, "claude", "/w/app");
    [201, 202].iter().for_each(|pid| s.processes.join(*pid, 200));
    s.scan();
    let before = s.only().id;

    // When
    s.processes.run(203, 200, LEADER, "claude -p title", "/w/app");
    s.processes.join(203, 200);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!((agent.id, agent.ended_at), (before, None));
}

#[test]
fn given_run_below_a_script_that_only_prints_when_it_reports_often_then_the_processes_are_listed_once() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "claude -p review", "/w/app");
    s.processes.join(201, 200);
    s.scan();
    let before = s.processes.lists();

    // When
    (0..5).for_each(|_| s.report(201, &json!({"hook_event_name": "PreToolUse", "tool_name": "Bash"})));

    // Then
    assert_eq!(s.processes.lists() - before, 1);
}

#[rstest]
#[case::agent_alone("claude", 200)]
#[case::below_a_script("/bin/sh /home/me/bin/claude", 201)]
fn given_agent_that_has_an_answer_printed_when_that_run_reports_then_the_agent_keeps_its_conversation(
    #[case] first: &str,
    #[case] parent: u32,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, first, "/w/app");
    s.processes.run(201, 200, LEADER, "claude", "/w/app");
    s.processes.run(202, parent, LEADER, "claude -p title", "/w/app");
    [201, 202].into_iter().for_each(|pid| s.processes.join(pid, 200));
    s.report(parent, &json!({"hook_event_name": "UserPromptSubmit", "session_id": "talk-1", "prompt": "Fix it"}));

    // When
    s.report(202, &json!({"hook_event_name": "Stop", "session_id": "talk-2"}));

    // Then
    let agent = s.only();
    assert_eq!((agent.conversation.as_deref(), agent.status.activity), (Some("talk-1"), Activity::Working));
}

#[test]
fn given_agent_below_a_script_when_it_has_an_answer_printed_then_it_stays() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "claude", "/w/fix/packages/web");
    s.processes.join(201, 200);
    s.scan();
    let before = s.only();

    // When
    s.processes.run(202, 201, LEADER, "/bin/zsh -c 'claude -p hi'", "/w/app");
    s.processes.run(203, 202, LEADER, "claude -p hi", "/w/app");
    s.scan();

    // Then
    let now = s.only();
    assert_eq!((now.id, now.workspace, now.ended_at), (before.id, Some(WorkspaceId::new("ws_fix")), None));
}

/// git never answers in a repository of somebody else.
#[test]
fn given_workspace_that_can_never_be_told_when_looking_again_and_again_then_it_is_asked_for_less_and_less() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    let asked = std::cell::Cell::new(0);
    let unsure = |_: &Path| {
        asked.set(asked.get() + 1);
        None
    };

    // When
    (0..100).for_each(|_| s.agents.scan(&places, &unsure));

    // Then
    assert!((10..40).contains(&asked.get()), "{}", asked.get());
}

/// Looking up the owner refreshes the workspaces when somebody has added a worktree, which assigns all agents anew.
#[test]
fn given_lookup_that_changes_the_workspaces_when_looking_then_the_agent_belongs_to_the_new_one() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    let first_look = std::sync::Once::new();

    // When
    s.agents.scan(&places, &|dir| {
        let is_outdated = !first_look.is_completed();
        first_look.call_once(|| s.agents.assign(owner, |_| true, |_| false));
        if_else(is_outdated, Some(None), owner(dir))
    });

    // Then
    assert_eq!(s.only().workspace, Some(WorkspaceId::new("ws_app")));
}

fn if_else<T>(condition: bool, yes: T, no: T) -> T {
    if condition { yes } else { no }
}

#[test]
fn given_agents_elsewhere_when_looking_then_those_somebody_uses_count_also_outside_every_workspace() {
    // Given
    let s = setup();
    s.processes.run(300, 1, 300, "claude", "/w/fix/packages/web");
    s.processes.run(301, 1, 301, "claude", "/somewhere/else");
    s.processes.run(302, 1, 302, "claude -p review", "/w/app");
    s.processes.without_terminal(302);

    // When
    s.scan();

    // Then
    let found: Vec<_> = s.agents.all().into_iter().map(|a| (a.pid, a.session, a.workspace)).collect();
    assert_eq!(found, [(Some(300), None, Some(WorkspaceId::new("ws_fix"))), (Some(301), None, None)]);
}

#[test]
fn given_agent_with_a_launcher_that_starts_another_agent_when_looking_then_it_is_one_agent() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "node /opt/bin/codex", "/w/app/packages");
    s.processes.run(201, 200, LEADER, "/opt/lib/codex-aarch64-apple-darwin", "/w/app/packages");
    s.processes.join(201, 200);
    s.processes.run(202, 201, LEADER, "/bin/zsh -c claude", "/w/app");
    s.processes.run(203, 202, LEADER, "claude", "/w/app");

    // When
    s.scan();
    s.report(203, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "inner"}));

    // Then
    let agent = s.only();
    assert_eq!((agent.kind, agent.pid, agent.task), (AgentKind::Codex, Some(200), None));
}

#[rstest]
#[case::together(true)]
#[case::one_after_the_other(false)]
fn given_script_that_starts_the_agent_in_another_worktree_when_looking_then_the_agent_belongs_there(
    #[case] is_quick: bool,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /opt/bin/codex", "/w/app");
    if_else(is_quick, None, Some(())).into_iter().for_each(|()| s.scan());

    // When
    s.processes.run(201, 200, LEADER, "/opt/lib/codex", "/w/fix/packages/web");
    s.processes.join(201, 200);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!((agent.pid, agent.cwd.to_str()), (Some(200), Some("/w/fix/packages/web")));
    assert_eq!(agent.workspace, Some(WorkspaceId::new("ws_fix")));
}

/// `claude` is a script of Node here, and starts another one for a question of its own.
#[rstest]
#[case::prints_an_answer("claude -p hi", false)]
#[case::after_the_agent_spoke("claude", true)]
fn given_agent_that_runs_as_a_script_when_it_starts_another_one_elsewhere_then_it_keeps_its_folder(
    #[case] other: &str,
    #[case] has_spoken: bool,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "node /opt/bin/claude", "/w/app/packages");
    s.scan();
    has_spoken.then(|| s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Fix it"})));

    // When
    s.processes.run(201, 200, LEADER, other, "/w/fix/packages/web");
    s.processes.join(201, 200);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!((agent.pid, agent.cwd.to_str()), (Some(200), Some("/w/app/packages")));
    assert_eq!(agent.workspace, Some(WorkspaceId::new("ws_app")));
}

#[test]
fn given_agent_taken_for_the_one_a_script_started_when_the_script_speaks_itself_then_it_is_the_agent() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "node /opt/bin/claude", "/w/app/packages");
    s.processes.run(201, 200, LEADER, "claude", "/w/fix/packages/web");
    s.processes.join(201, 200);
    s.scan();
    let before = s.only().workspace;

    // When
    s.processes.run(202, 200, LEADER, "/bin/sh -c kw hook claude", "/w/app/packages");
    s.report(202, &json!({"hook_event_name": "Stop"}));
    s.scan();

    // Then
    assert_eq!(before, Some(WorkspaceId::new("ws_fix")));
    assert_eq!(s.only().workspace, Some(WorkspaceId::new("ws_app")));
}

/// The script of the user starts an agent that is a script of Node, and that one starts another agent.
#[test]
fn given_agent_below_a_script_that_has_spoken_when_it_starts_another_one_elsewhere_then_it_keeps_its_folder() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "node /opt/bin/claude", "/w/app/packages");
    s.processes.join(201, 200);
    s.scan();
    s.report(201, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Fix it"}));

    // When
    s.processes.run(202, 201, LEADER, "claude", "/w/fix/packages/web");
    s.processes.join(202, 200);
    s.scan();
    let with_another = s.only();
    s.processes.end(202);
    s.processes.end(201);
    s.processes.run(203, 200, LEADER, "node /opt/bin/claude", "/w/fix/packages");
    s.processes.join(203, 200);
    s.scan();

    // Then
    assert_eq!((with_another.pid, with_another.cwd.to_str()), (Some(200), Some("/w/app/packages")));
    assert_eq!(s.only().cwd.to_str(), Some("/w/fix/packages"), "the script has started its agent again");
}

/// The agent has started another one, and the hook of that one comes first.
#[rstest]
#[case::agent_is_a_program(&["claude"], "claude", 201)]
#[case::agent_is_a_program_and_the_other_prints(&["claude"], "claude -p check", 201)]
#[case::script_started_the_agent(&["/bin/sh /home/me/bin/claude", "claude"], "claude", 202)]
#[case::agent_is_a_script_and_the_other_prints(&["node /opt/bin/claude"], "claude -p check", 201)]
fn given_agent_not_known_yet_when_one_it_has_started_speaks_first_then_the_agent_keeps_its_folder(
    #[case] agent: &[&str],
    #[case] other: &str,
    #[case] speaker: u32,
) {
    // Given
    let s = setup();
    let of_agent = agent.iter().zip([(200, LEADER), (201, 200)]);
    of_agent.for_each(|(program, (pid, parent))| s.processes.run(pid, parent, LEADER, program, "/w/app/packages"));
    s.processes.run(speaker, speaker - 1, LEADER, other, "/w/fix/packages/web");
    (201..=speaker).for_each(|pid| s.processes.join(pid, 200));

    // When
    s.report(speaker, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Check it"}));
    let at_first = s.only();
    s.scan();

    // Then
    assert_eq!((at_first.pid, at_first.cwd.to_str()), (Some(200), Some("/w/app/packages")));
    assert_eq!(s.only().cwd.to_str(), Some("/w/app/packages"));
}

/// Nobody can tell a script from an agent that is one, until it speaks.
#[test]
fn given_agent_that_is_a_script_taken_for_the_one_it_started_when_it_speaks_itself_then_it_has_its_folder_back() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "node /opt/bin/claude", "/w/app/packages");
    s.processes.run(201, 200, LEADER, "node /opt/bin/claude", "/w/fix/packages/web");
    s.processes.join(201, 200);
    let speaks = |pid| s.report(pid, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Fix it"}));
    speaks(201);
    let before = s.only();

    // When
    speaks(200);
    let after = s.only();
    speaks(201);

    // Then
    assert_eq!(before.cwd.to_str(), Some("/w/fix/packages/web"));
    assert_eq!(after.cwd.to_str(), Some("/w/app/packages"));
    assert_eq!(s.only().cwd.to_str(), Some("/w/app/packages"));
}

/// `cd /w/fix/packages/web && exec …` in the script or in a subshell of it, where the agent is a script as well.
#[rstest]
#[case::script(200)]
#[case::subshell(201)]
fn given_script_that_becomes_an_agent_that_is_a_script_when_looking_then_the_agent_belongs_there(#[case] pid: u32) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    (pid == 201).then(|| s.processes.run(201, 200, LEADER, "/bin/sh /home/me/bin/claude", "/w/app"));
    (pid == 201).then(|| s.processes.join(201, 200));
    s.scan();

    // When
    s.processes.move_to(pid, "/w/fix/packages/web");
    s.processes.become_program(pid, "node /opt/bin/claude");
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!((agent.pid, agent.cwd.to_str()), (Some(200), Some("/w/fix/packages/web")));
    assert_eq!(agent.workspace, Some(WorkspaceId::new("ws_fix")));
}

#[test]
fn given_script_whose_agent_ended_when_looking_then_it_is_where_the_script_is() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /opt/bin/codex", "/w/app");
    s.processes.run(201, 200, LEADER, "/opt/lib/codex", "/w/fix/packages/web");
    s.processes.join(201, 200);
    s.scan();
    let before = s.only().workspace;

    // When
    s.processes.end(201);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!(before, Some(WorkspaceId::new("ws_fix")));
    assert_eq!((agent.cwd.to_str(), agent.workspace), (Some("/w/app"), Some(WorkspaceId::new("ws_app"))));
}

/// `cd /w/fix/packages/web && exec codex`, after something that took a while.
#[test]
fn given_script_that_becomes_the_agent_in_another_folder_when_looking_then_the_agent_belongs_there() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /opt/bin/codex", "/w/app");
    s.scan();

    // When
    s.processes.move_to(200, "/w/fix/packages/web");
    s.processes.become_program(200, "/opt/lib/codex");
    s.scan();
    s.processes.move_to(200, "/w/app");
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!((agent.pid, agent.cwd.to_str()), (Some(200), Some("/w/fix/packages/web")));
    assert_eq!(agent.workspace, Some(WorkspaceId::new("ws_fix")));
}

#[test]
fn given_killerwhale_started_from_an_agent_when_looking_then_agents_in_its_terminals_count() {
    // Given
    let s = setup();
    s.processes.end(LEADER);
    s.processes.run(50, 1, 50, "claude", "/somewhere/else");
    s.processes.run(60, 50, 60, "killerwhale-daemon", "/");
    s.processes.run(LEADER, 60, LEADER, "-zsh", "/w/app");
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");

    // When
    s.scan();

    // Then
    let places: Vec<_> = s.agents.all().into_iter().map(|agent| (agent.pid, agent.session)).collect();
    assert_eq!(places, [(Some(50), None), (Some(200), Some(session()))]);
}

#[test]
fn given_hook_run_by_a_shell_of_the_agent_when_reported_then_its_agent_is_found_before_the_next_look() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages/web");
    s.processes.run(201, 200, LEADER, "/bin/sh -c kw hook claude", "/w/app");

    // When
    s.report(201, &json!({"hook_event_name": "UserPromptSubmit", "session_id": "c1", "prompt": "Fix it\nplease"}));

    // Then
    let agent = s.only();
    assert_eq!((agent.pid, agent.conversation.as_deref()), (Some(200), Some("c1")));
    assert_eq!((agent.task.as_deref(), agent.status.activity), (Some("Fix it"), Activity::Working));
}

#[test]
fn given_agent_started_by_an_unknown_program_when_its_hook_reports_then_it_is_recognized() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/opt/wrapper/run", "/w/fix/packages");

    // When
    s.report(200, &json!({"hook_event_name": "Stop", "session_id": "c1"}));
    s.scan();

    // Then
    let agent = s.only();
    assert!(agent.is_alive());
    assert_eq!((agent.kind, agent.workspace), (AgentKind::Claude, Some(WorkspaceId::new("ws_fix"))));
}

#[test]
fn given_agents_that_ended_when_looking_then_only_one_that_can_be_resumed_is_remembered() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.processes.run(300, 1, 300, "claude", "/w/fix");
    s.scan();
    s.clock.0.store(5, Ordering::SeqCst);

    // When
    s.processes.end(200);
    s.processes.end(300);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!((agent.session, agent.ended_at, agent.cut_off), (Some(session()), Some(5), false));
}

#[test]
fn given_daemon_that_died_when_opening_again_then_the_agent_can_continue_and_its_prompt_was_not_stored() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "session_id": "c1", "prompt": "secret"}));

    // When
    let agent = open(&s.ports).cut_off_in(&session()).unwrap();

    // Then
    assert_eq!((agent.conversation.as_deref(), agent.cwd.to_str()), (Some("c1"), Some("/w/app/packages")));
    assert_eq!((agent.is_alive(), agent.task), (false, None));
}

#[rstest]
#[case::told_nothing(None, Some("noted"))]
#[case::told_by_a_hook(Some("told"), Some("told"))]
fn given_agent_with_a_note_about_its_conversation_when_it_tells_by_itself_then_only_that_counts(
    #[case] told: Option<&str>,
    #[case] expected: Option<&str>,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages/web");
    s.scan();
    let event = |id| json!({"hook_event_name": "SessionStart", "session_id": id});
    told.into_iter().for_each(|id| s.report(200, &event(id)));

    // When
    s.agents.follow_silent(&|_, pid, _, _| (pid == 200).then(|| "noted".to_owned()));

    // Then
    assert_eq!(s.only().conversation.as_deref(), expected);
}

#[test]
fn given_agent_that_tells_nothing_when_it_goes_on_in_another_conversation_then_the_one_it_left_is_told() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages/web");
    s.scan();

    // When
    s.agents.follow_silent(&|_, _, _, _| Some("first".to_owned()));
    s.agents.follow_silent(&|_, _, _, _| Some("second".to_owned()));

    // Then
    let left: Vec<_> = s.agents.take_left().into_iter().map(|(_, conversation)| conversation).collect();
    assert_eq!((left, s.only().conversation.as_deref()), (vec!["first".to_owned()], Some("second")));
}

/// The first hook comes while the note is being read.
#[test]
fn given_agent_that_speaks_while_its_note_is_read_when_following_then_its_own_word_counts() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/fix/packages");
    s.scan();

    // When
    s.agents.follow_silent(&|_, _, _, _| {
        s.report(200, &json!({"hook_event_name": "SessionStart", "session_id": "told"}));
        Some("noted".to_owned())
    });

    // Then
    assert_eq!(s.only().conversation.as_deref(), Some("told"));
}

/// The daemon ends its terminals first, and may look at the processes while they go.
#[test]
fn given_daemon_that_is_ending_when_its_agents_go_then_they_can_continue() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.report(200, &json!({"hook_event_name": "SessionStart", "session_id": "c1"}));

    // When
    s.agents.leave();
    s.processes.end(200);
    s.scan();
    let agent = open(&s.ports).cut_off_in(&session());

    // Then
    assert_eq!(agent.and_then(|agent| agent.conversation).as_deref(), Some("c1"));
}

#[test]
fn given_agent_in_the_background_when_the_daemon_died_then_the_one_started_last_goes_on() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.report(200, &json!({"hook_event_name": "SessionStart", "session_id": "c1"}));
    s.clock.0.store(5, Ordering::SeqCst);
    s.processes.run(300, LEADER, LEADER, "codex", "/w/app");
    s.scan();
    s.report(300, &json!({"hook_event_name": "SessionStart", "session_id": "c2"}));

    // When
    let agent = open(&s.ports).cut_off_in(&session()).unwrap();

    // Then
    assert_eq!(agent.conversation.as_deref(), Some("c2"));
}

/// An agent whose daemon died, as the next daemon sees it.
fn outlived(s: &Setup) -> Agents {
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.report(200, &json!({"hook_event_name": "SessionStart", "session_id": "c1"}));
    open(&s.ports)
}

#[test]
fn given_agent_that_outlived_its_daemon_when_asking_then_it_is_named_until_it_ends() {
    // Given
    let s = setup();
    let agents = outlived(&s);

    // When
    let going_on = agents.outlived_in(&session());
    let processes = s.processes.clone();
    *s.clock.1.lock().unwrap() = Some(Box::new(move || processes.end(200)));
    let ended_meanwhile = agents.outlived_in(&session());

    // Then
    assert_eq!((going_on, ended_meanwhile), (Some((AgentKind::Claude, 200)), None));
}

#[test]
fn given_agent_that_outlived_its_daemon_and_whose_terminal_is_closed_when_asking_for_its_conversation_then_it_is_named()
{
    // Given
    let s = setup();
    let agents = outlived(&s);
    agents.forget(&session());

    // When
    let own = agents.outlived_with(AgentKind::Claude, "c1");
    let others = [agents.outlived_with(AgentKind::Claude, "c2"), agents.outlived_with(AgentKind::Codex, "c1")];
    s.processes.end(200);
    let ended = agents.outlived_with(AgentKind::Claude, "c1");

    // Then
    assert_eq!((own, others, ended), (Some((AgentKind::Claude, 200)), [None, None], None));
}

#[test]
fn given_number_of_an_ended_agent_that_another_program_has_when_asking_then_nothing_is_left() {
    // Given
    let s = setup();
    let agents = outlived(&s);
    s.processes.become_program(200, "vim notes");

    // When
    let left = agents.outlived_in(&session());

    // Then
    assert_eq!(left, None);
}

#[test]
fn given_number_of_an_ended_agent_that_another_agent_has_when_asking_then_nothing_is_left() {
    // Given
    let s = setup();
    let agents = outlived(&s);
    s.processes.end(200);
    s.processes.run(200, 1, 200, "claude", "/elsewhere");

    // When
    let left = agents.outlived_in(&session());

    // Then
    assert_eq!(left, None);
}

/// None when nobody can tell.
fn living(s: &Setup, id: &WorkspaceId) -> Option<usize> {
    if let Known::Yes(agents) = s.agents.living_in(id) { Some(agents.len()) } else { None }
}

#[test]
fn given_processes_that_cannot_be_listed_when_counting_then_the_answer_is_unknown() {
    // Given
    let s = setup();
    s.processes.run(300, 1, 300, "claude", "/w/fix");
    s.scan();
    let (fix, app) = (WorkspaceId::new("ws_fix"), WorkspaceId::new("ws_app"));
    let known = [&fix, &app].map(|id| living(&s, id));

    // When
    s.processes.fail();
    s.scan();

    // Then
    assert_eq!(known, [Some(1), Some(0)]);
    assert_eq!(living(&s, &app), None);
    assert!(s.only().is_alive());
}

#[test]
fn given_status_reported_through_the_terminal_when_its_agent_is_found_later_then_it_applies() {
    // Given
    let s = setup();
    s.agents.heard(&session(), Signal::NeedsYou(Need::Question));
    s.processes.run(200, LEADER, LEADER, "opencode", "/w/app");

    // When
    s.scan();
    let before = s.only().status.activity;
    s.agents.heard(&session(), Signal::Finished { outcome: Outcome::Completed, background: false });

    // Then
    assert_eq!(before, Activity::NeedsYou(Need::Question));
    assert_eq!(s.only().status.activity, Activity::Done(Outcome::Completed));
    assert!(s.only().wants_attention());
}

#[rstest]
#[case(AgentKind::Claude, "claude")]
#[case(AgentKind::Codex, "codex -- serve")]
#[case(AgentKind::Grok, "grok")]
#[case(AgentKind::Pi, "node /opt/bin/pi")]
#[case(AgentKind::Gemini, "node /usr/lib/node_modules/@google/gemini-cli/dist/index.js")]
#[case(AgentKind::Opencode, "opencode")]
#[case(AgentKind::Grok, "/x/cursor-agent/versions/1/node /x/cursor-agent/versions/1/index.js")]
#[case(AgentKind::Copilot, "copilot")]
fn given_each_agent_in_a_subfolder_without_hooks_when_looking_then_it_belongs_to_the_worktree(
    #[case] kind: AgentKind,
    #[case] command: &str,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, command, "/w/fix/packages/web");

    // When
    s.scan();

    // Then
    assert_eq!((s.only().kind, s.only().workspace), (kind, Some(WorkspaceId::new("ws_fix"))));
}

#[rstest]
#[case::next_look(Setup::scan)]
#[case::hook_before_the_next_look(|s: &Setup| s.report(300, &json!({"hook_event_name": "Stop", "session_id": "c2"})))]
fn given_new_agent_with_the_number_of_an_old_one_when_noticed_then_it_is_another_agent_in_its_own_place(
    #[case] notice: fn(&Setup),
) {
    // Given
    let s = setup();
    s.processes.run(300, 1, 300, "claude", "/w/app");
    s.scan();
    let old = s.only();
    s.processes.end(300);
    s.processes.run(300, 1, 300, "claude", "/w/fix/packages");

    // When
    notice(&s);

    // Then
    let new = s.only();
    assert_ne!(new.id, old.id);
    assert_eq!(new.workspace, Some(WorkspaceId::new("ws_fix")));
}

#[test]
fn given_folder_or_workspace_that_cannot_be_told_when_looking_again_then_the_agent_is_found_and_placed() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "");
    s.scan();
    let without_folder = s.agents.all().len();
    s.processes.move_to(200, "/w/fix/packages");
    s.agents.scan(&places, &|_| None);
    let without_owner = s.only().workspace;

    // When
    s.scan();

    // Then
    assert_eq!((without_folder, without_owner), (0, None));
    assert_eq!(s.only().workspace, Some(WorkspaceId::new("ws_fix")));
}

#[test]
fn given_agent_elsewhere_when_its_project_is_removed_and_added_again_then_it_is_listed_all_the_time() {
    // Given
    let s = setup();
    s.processes.run(300, 1, 300, "claude", "/w/fix/packages");
    s.scan();

    // When
    s.agents.assign(|_| Some(None), |_| true, |_| false);
    s.scan();
    let removed = s.only().workspace;
    s.agents.assign(owner, |_| true, |_| false);

    // Then
    assert_eq!((removed, s.only().workspace), (None, Some(WorkspaceId::new("ws_fix"))));
}

#[test]
fn given_terminal_record_deleted_while_its_agent_lives_on_when_looking_then_the_agent_is_found_again() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.scan();

    // When
    s.agents.forget(&session());
    s.agents.scan(&Vec::new, &owner);

    // Then
    assert_eq!((s.only().session, s.only().workspace), (None, Some(WorkspaceId::new("ws_app"))));
}

#[test]
fn given_hook_run_by_hand_in_a_shell_when_reported_then_the_shell_is_no_agent_until_one_replaces_it() {
    // Given
    let s = setup();
    s.report(LEADER, &json!({"hook_event_name": "Stop"}));
    let by_hand = s.agents.all().len();

    // When
    s.processes.become_program(LEADER, "claude");
    s.scan();

    // Then
    assert_eq!((by_hand, s.only().pid), (0, Some(LEADER)));
}

#[rstest]
#[case::the_terminal_started_after_the_look_began(true)]
#[case::the_agent_was_found_before_its_terminal_was_known(false)]
fn given_terminal_that_becomes_known_late_when_looking_then_the_agent_is_in_it(
    #[case] is_known_at_the_first_look: bool,
) {
    // Given
    let s = setup();
    let looks = std::cell::Cell::new(0);
    let late = || {
        looks.set(looks.get() + 1);
        // The processes must have been listed before the terminals are asked for.
        let is_known = s.processes.lists() >= looks.get() && (is_known_at_the_first_look || looks.get() > 1);
        places().into_iter().filter(|_| is_known).collect()
    };
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");

    // When
    s.agents.scan(&late, &owner);
    let first = s.only();
    s.agents.scan(&late, &owner);

    // Then
    assert_eq!(first.session.is_some(), is_known_at_the_first_look);
    assert_eq!((s.only().id, s.only().session), (first.id, Some(session())));
}

#[test]
fn given_agent_started_by_another_one_when_that_ends_then_it_counts_by_itself() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/fix/packages");
    s.processes.run(201, 200, LEADER, "claude", "/w/fix/packages");
    s.scan();
    s.report(201, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "inner"}));

    // When
    s.processes.end(200);
    s.processes.orphan(201);
    s.scan();

    // Then
    let all = s.agents.all();
    let alive: Vec<_> = all.iter().filter(|agent| agent.is_alive()).map(|agent| (agent.kind, agent.pid)).collect();
    assert_eq!(alive, [(AgentKind::Claude, Some(201))]);
}

#[test]
fn given_nobody_has_looked_yet_when_asking_who_works_in_a_workspace_then_it_is_unknown() {
    // Given
    let s = setup();
    let workspace = WorkspaceId::new("ws_app");

    // When
    let before = s.agents.living_in(&workspace);
    s.scan();
    let after = s.agents.living_in(&workspace);

    // Then
    assert_eq!((before, after), (Known::Unknown, Known::Yes(Vec::new())));
}

#[test]
fn given_agent_that_starts_one_of_its_own_kind_for_a_task_when_looking_then_that_is_its_subagent() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.processes.run(201, 200, LEADER, "claude -p check", "/w/app");

    // When
    s.scan();

    // Then
    let agent = s.only();
    let nested: Vec<_> = agent.crew.members().iter().map(|member| member.id.as_str().to_owned()).collect();
    assert_eq!(agent.pid, Some(200));
    assert_eq!(nested.len(), 1);
    assert!(nested[0].starts_with("pid:201@"), "{nested:?}");
}

#[test]
fn given_agent_that_starts_another_one_in_a_subfolder_of_another_project_when_looking_then_that_belongs_there() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.processes.run(201, 200, LEADER, "codex exec check", "/w/fix/packages/web");
    s.processes.run(202, 200, LEADER, "codex exec check", "/elsewhere/lib");
    s.processes.run(203, 200, LEADER, "codex exec check", "");

    // When
    s.scan();

    // Then
    let node = &kw_core::graph::forest(&[s.only()], &kw_core::orchestration::Overview::default())[0];
    let owners: Vec<_> = node.children.iter().map(|child| child.workspace.as_ref().map(ToString::to_string)).collect();
    assert_eq!(owners, [Some("ws_fix".to_owned()), None, Some("ws_app".to_owned())]);
}

/// git may need a minute to say that it cannot tell, and the next events of the agent wait for this one.
#[test]
fn given_run_that_is_not_shown_when_it_starts_an_agent_then_nobody_asks_for_that_ones_workspace() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude -p check", "/w/app");
    s.processes.run(201, 200, LEADER, "codex exec test", "/w/fix/packages");
    let asked = std::cell::Cell::new(0);

    // When
    (0..20).for_each(|_| {
        s.agents.scan(&places, &|_| {
            asked.set(asked.get() + 1);
            None
        });
    });

    // Then
    assert_eq!((s.agents.all(), asked.get()), (vec![], 0));
}

/// The workspaces known so far answer in between, and git does not.
#[test]
fn given_subagent_placed_by_what_is_known_when_git_cannot_tell_then_it_keeps_its_workspace() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.processes.run(201, 200, LEADER, "codex exec test", "/w/fix/packages");
    s.agents.scan(&places, &|_| None);
    s.agents.assign(owner, |_| true, |_| false);
    let own = |agent: Agent| agent.crew.members()[0].workspace.clone();
    let before = own(s.only());

    // When
    let seen: Vec<_> = (0..12)
        .map(|_| {
            s.agents.scan(&places, &|_| None);
            own(s.only())
        })
        .collect();

    // Then
    assert_eq!(before, Some(WorkspaceId::new("ws_fix")));
    assert_eq!(seen, vec![before; 12]);
}

#[test]
fn given_owner_that_cannot_be_told_when_an_agent_reports_first_then_it_is_asked_only_once() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    let asked = std::cell::Cell::new(0);
    let cannot_tell = |_: &Path| {
        asked.set(asked.get() + 1);
        // Meanwhile the owners are applied again, as after every look.
        s.agents.assign(|_| None, |_| true, |_| true);
        None
    };

    // When
    s.agents.report(AgentKind::Claude, 200, &json!({"hook_event_name": "Stop"}), &places, &cannot_tell);

    // Then
    let agent = s.only();
    assert_eq!((asked.get(), agent.workspace, agent.status.activity), (1, None, Activity::Done(Outcome::Completed)));
}

#[test]
fn given_started_agent_whose_owner_cannot_be_told_yet_when_looking_again_then_it_belongs_to_nobody_until_then() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app/packages");
    s.processes.run(201, 200, LEADER, "codex exec check", "/w/fix/packages/web");
    let shown = || {
        let node = &kw_core::graph::forest(&[s.only()], &kw_core::orchestration::Overview::default())[0];
        node.children[0].workspace.as_ref().map(ToString::to_string)
    };

    // When
    s.agents.scan(&places, &|dir| owner(dir).filter(|_| dir.starts_with("/w/app")));
    let first = shown();
    // git has not answered, and the folder is below one that is known.
    s.agents.assign(|_| Some(Some(WorkspaceId::new("ws_app"))), |_| true, |dir| dir.starts_with("/w/fix"));
    let guessed = shown();
    s.scan();

    // Then
    assert_eq!((first, guessed, shown()), (None, None, Some("ws_fix".to_owned())));
}

#[rstest]
#[case::notice_of_the_agent("<task-notification>x</task-notification>", true)]
#[case::message_of_another_session("Another Claude session sent a message: rebase", true)]
#[case::element_we_do_not_know("<Button> is too small", true)]
#[case::the_user("go on", false)]
fn given_agent_that_asks_when_a_prompt_arrives_then_only_one_of_the_user_ends_the_question(
    #[case] prompt: &str,
    #[case] is_open: bool,
    #[values(json!(null), json!("a1"))] subagent: serde_json::Value,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.report(200, &json!({"hook_event_name": "PermissionRequest", "agent_id": subagent, "tool_name": "Bash"}));

    // When
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "prompt": prompt}));

    // Then
    assert_eq!(matches!(s.only().status.activity, Activity::NeedsYou(_)), is_open);
}

#[test]
fn given_agent_that_is_the_terminal_leader_when_a_title_arrives_before_discovery_then_it_is_shown() {
    // Given
    let s = setup();
    s.processes.run(200, 1, 200, "claude", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let place = || {
        vec![Place {
            session: session(),
            leader: 200,
            title: "⠂ Fix login".into(),
            title_at: 100_000,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };

    // When
    s.agents.scan(&place, &owner);

    // Then
    let agent = s.only();
    assert!(agent.title_owner);
    assert_eq!((agent.status.source, agent.status.activity), (kw_core::agent::Source::Title, Activity::Working));
}

#[test]
fn given_shell_that_execs_an_agent_when_an_old_title_is_seen_then_it_is_not_the_agents() {
    // Given
    let s = setup();
    s.processes.run(200, 1, 200, "-zsh", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let title = |text: &str| {
        vec![Place {
            session: session(),
            leader: 200,
            title: text.into(),
            title_at: 100_000,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&|| title(""), &owner);
    s.processes.become_program(200, "claude");
    s.clock.0.store(200_000, Ordering::SeqCst);

    // When
    s.agents.scan(&|| title("shop (main)"), &owner);

    // Then
    assert_eq!((s.only().title_owner, s.only().status.activity), (false, Activity::Unknown));
}

#[test]
fn given_shell_that_execs_an_agent_when_its_title_arrives_before_the_next_look_then_it_owns_it() {
    // Given
    let s = setup();
    s.processes.run(200, 1, 200, "-zsh", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.agents.scan(
        &|| {
            vec![Place {
                session: session(),
                leader: 200,
                title: String::new(),
                title_at: 100_000,
                title_front: Some(200),
                foreground: Some(200),
            }]
        },
        &owner,
    );
    s.processes.become_program(200, "claude");

    // When
    s.clock.0.store(150_000, Ordering::SeqCst);
    s.agents.scan(
        &|| {
            vec![Place {
                session: session(),
                leader: 200,
                title: "⠂ Fix login".into(),
                title_at: 150_000,
                title_front: Some(200),
                foreground: Some(200),
            }]
        },
        &owner,
    );

    // Then
    let agent = s.only();
    assert!(agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Working);
}

#[test]
fn given_program_report_from_its_group_when_agent_is_in_front_then_it_applies() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.agents.heard_at(&session(), Signal::NeedsYou(Need::Permission), Some(999));
    s.processes.join(200, 999);

    // When
    s.agents.titled(&session(), "shop (main)", Some(999), Some(LEADER), 1_000);

    // Then
    assert_eq!(s.only().status.activity, Activity::NeedsYou(Need::Permission));
}

#[test]
fn given_program_report_from_another_group_when_the_agent_returns_then_it_is_not_applied() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.agents.heard_at(&session(), Signal::NeedsYou(Need::Permission), Some(999));

    // When
    s.agents.titled(&session(), "shop (main)", Some(200), Some(LEADER), 1_000);

    // Then
    assert_eq!(s.only().status.activity, Activity::Unknown);
}

#[rstest]
#[case::it_tells_nothing_about_the_agent("cc", 150_000, (false, Activity::Unknown))]
#[case::it_names_the_folder_of_the_agent("app", 150_000, (true, Activity::Idle))]
#[case::it_named_the_folder_while_the_shell_was_there("app", 100_000, (false, Activity::Unknown))]
fn given_shell_that_execs_an_agent_when_an_unmarked_title_was_there_before_the_look_then_only_its_folder_counts(
    #[case] seen: &str,
    #[case] seen_at: u64,
    #[case] expected: (bool, Activity),
) {
    // Given
    let s = setup();
    s.processes.run(200, 1, 200, "-zsh", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let title = |text: &str, at: u64| {
        vec![Place {
            session: session(),
            leader: 200,
            title: text.into(),
            title_at: at,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&|| title("zsh", 100_000), &owner);
    s.processes.become_program(200, "codex");
    s.clock.0.store(200_000, Ordering::SeqCst);

    // When
    s.agents.scan(&|| title(seen, seen_at), &owner);

    // Then
    assert_eq!((s.only().title_owner, s.only().status.activity), expected);
}

fn workspace(id: &str, path: &str) -> Workspace {
    serde_json::from_value(json!({
        "id": id, "project": "pr_1", "path": path, "name": "fix", "branch": "fix", "head": null, "is_main": false,
        "locked": false, "present": true, "ignores_case": true, "created_by_us": true, "base_ref": null,
        "port_base": 41000, "pinned": false, "note": "", "created_at": 0,
    }))
    .unwrap()
}

#[rstest]
#[case::at_the_root("/w/app", "app", (true, Activity::Idle))]
#[case::below_the_root_with_its_own_folder("/w/app/packages/web", "web", (true, Activity::Idle))]
#[case::below_the_root_with_the_root("/w/app/packages/web", "app", (true, Activity::Idle))]
// It tells that the agent rests, but names nothing, as for one that was never seen as a shell.
#[case::folder_named_like_a_command("/w/app/packages/wait", "wait", (false, Activity::Idle))]
#[case::command_that_is_no_folder("/w/app/packages/web", "wait", (false, Activity::Unknown))]
#[case::below_a_worktree_with_its_root("/w/fix/packages/web", "fix", (true, Activity::Idle))]
#[case::below_a_worktree_with_another_root("/w/fix/packages/web", "app", (false, Activity::Unknown))]
fn given_shell_that_execs_an_agent_when_the_title_names_a_folder_up_to_the_workspace_then_it_is_the_agents(
    #[case] dir: &str,
    #[case] seen: &str,
    #[case] expected: (bool, Activity),
) {
    // Given
    let s = setup();
    s.agents.remember_workspaces(&[workspace("ws_app", "/w/app"), workspace("ws_fix", "/w/fix")]);
    s.processes.run(200, 1, 200, "-zsh", dir);
    s.clock.0.store(100_000, Ordering::SeqCst);
    let title = |text: &str, at: u64| {
        vec![Place {
            session: session(),
            leader: 200,
            title: text.into(),
            title_at: at,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&|| title("zsh", 100_000), &owner);
    s.processes.become_program(200, "codex");
    s.clock.0.store(200_000, Ordering::SeqCst);

    // When
    s.agents.scan(&|| title(seen, 150_000), &owner);

    // Then
    assert_eq!((s.only().title_owner, s.only().status.activity), expected);
}

#[rstest]
#[case::the_folder_after_the_sign("π - app", (true, Activity::Idle))]
#[case::the_work_after_the_sign("π - Fix login", (true, Activity::Idle))]
#[case::another_word("pilot", (false, Activity::Unknown))]
fn given_shell_that_execs_pi_when_its_title_was_there_before_the_look_then_its_sign_counts(
    #[case] seen: &str,
    #[case] expected: (bool, Activity),
) {
    // Given
    let s = setup();
    s.processes.run(200, 1, 200, "-zsh", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let title = |text: &str, at: u64| {
        vec![Place {
            session: session(),
            leader: 200,
            title: text.into(),
            title_at: at,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&|| title("zsh", 100_000), &owner);
    s.processes.become_program(200, "pi");
    s.clock.0.store(200_000, Ordering::SeqCst);

    // When
    s.agents.scan(&|| title(seen, 150_000), &owner);

    // Then
    assert_eq!((s.only().title_owner, s.only().status.activity), expected);
}

#[rstest]
#[case::name_of_the_shell("zsh", (false, Activity::Unknown))]
#[case::prompt_with_a_folder("~/c/shop", (false, Activity::Unknown))]
#[case::folder_of_the_agent("app", (true, Activity::Idle))]
#[case::work("Fix login", (true, Activity::Idle))]
fn given_agent_nobody_saw_as_a_shell_when_found_with_a_title_then_that_of_a_shell_tells_nothing(
    #[case] title: &str,
    #[case] expected: (bool, Activity),
) {
    // Given
    let s = setup();
    s.processes.run(200, 1, 200, "codex", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let place = vec![Place {
        session: session(),
        leader: 200,
        title: title.into(),
        title_at: 1_500,
        title_front: Some(200),
        foreground: Some(200),
    }];

    // When
    s.agents.scan(&|| place.clone(), &owner);

    // Then
    assert_eq!((s.only().title_owner, s.only().status.activity), expected);
}

/// The place of the only terminal, with this title and this group in front.
fn place_with(title: &str, title_at: u64, title_front: u32, foreground: u32) -> Vec<Place> {
    vec![Place {
        session: session(),
        leader: LEADER,
        title: title.into(),
        title_at,
        title_front: Some(title_front),
        foreground: Some(foreground),
    }]
}

#[rstest]
#[case::in_the_terminal_of_the_relay(400, "bash", 400, Some(session()))]
#[case::in_a_terminal_of_another_app(500, "alacritty", 600, None)]
#[case::behind_a_second_relay(500, "script -q /dev/null codex", 600, Some(session()))]
fn given_program_behind_a_relay_when_it_starts_an_agent_then_only_terminals_of_relays_count(
    #[case] parent: u32,
    #[case] program: &str,
    #[case] agent_session: u32,
    #[case] expected: Option<SessionId>,
) {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, LEADER, "script -q /dev/null zsh", "/w/app");
    s.processes.run(400, 300, 400, "zsh", "/w/app");
    s.processes.run(500, 400, 400, program, "/w/app");
    s.processes.run(600, parent, agent_session, "codex", "/w/app");

    // When
    s.agents.scan(&|| place_with("", 0, 300, 300), &owner);

    // Then
    assert_eq!(s.only().session, expected);
}

#[test]
fn given_held_title_when_another_agent_was_in_front_meanwhile_then_it_is_dropped() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.processes.run(201, LEADER, LEADER, "codex", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.agents.scan(&|| place_with("", 0, LEADER, LEADER), &owner);
    s.agents.titled(&session(), "Fix login", Some(200), Some(LEADER), 200_000);
    s.clock.0.store(200_050, Ordering::SeqCst);
    s.agents.scan(&|| place_with("Fix login", 200_000, 200, 201), &owner);

    // When
    s.clock.0.store(201_000, Ordering::SeqCst);
    s.agents.scan(&|| place_with("Fix login", 200_000, 200, 200), &owner);

    // Then
    let owners = s.agents.all().iter().filter(|agent| agent.title_owner).count();
    assert_eq!(owners, 0);
}

#[rstest]
#[case::with_nothing("", Some(200))]
#[case::with_blanks("  ", Some(200))]
#[case::while_the_group_in_front_is_unknown("", None)]
fn given_agent_that_works_by_its_title_when_the_title_is_cleared_then_silence_ends_its_work(
    #[case] cleared: &str,
    #[case] front: Option<u32>,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.processes.join(200, 200);
    s.scan();
    s.agents.titled(&session(), "⠹ Fix login", Some(200), Some(LEADER), 1_000);
    let before = (s.only().title_owner, s.only().status.activity);

    // When
    s.agents.titled(&session(), cleared, front, Some(LEADER), 2_000);
    s.clock.0.store(2_000_000, Ordering::SeqCst);
    s.scan();

    // Then
    let after = (s.only().title_owner, s.only().status.activity);
    assert_eq!((before, after), ((true, Activity::Working), (false, Activity::Unknown)));
}

#[test]
fn given_shell_that_execs_an_agent_when_a_new_unmarked_title_appears_after_looking_then_it_is_the_agents() {
    // Given
    let s = setup();
    s.processes.run(200, 1, 200, "-zsh", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let title = |text: &str, at: u64| {
        vec![Place {
            session: session(),
            leader: 200,
            title: text.into(),
            title_at: at,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&|| title("zsh", 100_000), &owner);
    s.processes.become_program(200, "codex");
    s.clock.0.store(200_000, Ordering::SeqCst);
    s.agents.scan(&|| title("zsh", 100_000), &owner);

    // When
    s.clock.0.store(201_000, Ordering::SeqCst);
    s.agents.titled(&session(), "Fix login", Some(200), Some(LEADER), 200_900);

    // Then
    assert_eq!((s.only().title_owner, s.only().status.activity), (true, Activity::Idle));
}

#[test]
fn given_shell_that_execs_an_agent_when_the_same_shell_title_remains_then_it_is_not_the_agents() {
    // Given
    let s = setup();
    s.processes.run(200, 1, 200, "-zsh", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let title = |text: &str, at: u64| {
        vec![Place {
            session: session(),
            leader: 200,
            title: text.into(),
            title_at: at,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&|| title("shop (main)", 100_000), &owner);
    s.processes.become_program(200, "codex");
    s.clock.0.store(200_000, Ordering::SeqCst);

    // When
    s.agents.scan(&|| title("shop (main)", 150_000), &owner);

    // Then
    assert_eq!((s.only().title_owner, s.only().status.activity), (false, Activity::Unknown));
}

#[test]
fn given_agent_title_with_a_mark_written_shortly_after_start_when_discovered_then_it_sets_the_status() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.clock.0.store(1_060, Ordering::SeqCst);

    // When
    s.agents.scan(
        &|| {
            vec![Place {
                session: session(),
                leader: LEADER,
                title: "⠋ Working | web".into(),
                title_at: 1_060,
                title_front: Some(200),
                foreground: Some(200),
            }]
        },
        &owner,
    );

    // Then
    let agent = s.only();
    assert_eq!((agent.title_owner, agent.status.activity), (true, Activity::Working));
}

#[test]
fn given_unmarked_title_written_shortly_after_start_when_later_looks_see_it_then_it_is_claimed() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.clock.0.store(1_060, Ordering::SeqCst);
    let title = || {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: "app".into(),
            title_at: 1_060,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&title, &owner);
    let first = s.only();

    // When
    s.clock.0.store(1_200, Ordering::SeqCst);
    s.agents.scan(&title, &owner);
    s.agents.claim_title(&session(), "app", 1_060, Some(200));

    // Then
    let later = s.only();
    assert_eq!(
        ((first.title_owner, first.status.activity), (later.title_owner, later.status.activity)),
        ((false, Activity::Unknown), (true, Activity::Idle))
    );
}

#[test]
fn given_title_changed_during_a_slow_look_when_the_snapshot_is_claimed_then_it_is_not_replayed() {
    // Given
    let s = setup();
    s.processes.run(200, 1, 200, "claude", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let old = || {
        vec![Place {
            session: session(),
            leader: 200,
            title: "⠂ Fix login".into(),
            title_at: 100_000,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&old, &owner);
    s.clock.0.store(101_000, Ordering::SeqCst);
    s.agents.titled(&session(), "✳ Fix login", Some(200), Some(LEADER), 101_000);

    // When
    s.clock.0.store(102_000, Ordering::SeqCst);
    s.agents.scan(&old, &owner);
    let claimed = s.agents.claim_title(&session(), "⠂ Fix login", 100_000, Some(200));

    // Then
    let agent = s.only();
    assert_eq!((claimed, agent.title_owner, agent.status.activity), (false, true, Activity::Done(Outcome::Completed)));
}

#[test]
fn given_codex_folder_named_like_its_program_when_its_title_rests_then_it_is_done() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let work = || {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: "⠋ codex".into(),
            title_at: 100_000,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&work, &owner);
    let working = s.only().status.activity;

    // When
    s.clock.0.store(100_200, Ordering::SeqCst);
    s.agents.titled(&session(), "codex", Some(200), Some(LEADER), 100_200);

    // Then
    assert_eq!((working, s.only().status.activity), (Activity::Working, Activity::Done(Outcome::Completed)));
}

#[test]
fn given_codex_permission_title_when_the_folder_title_returns_then_it_is_done() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let ask = || {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: "Action Required | codex".into(),
            title_at: 100_000,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&ask, &owner);
    let asking = s.only().status.activity;

    // When
    s.clock.0.store(100_200, Ordering::SeqCst);
    s.agents.titled(&session(), "codex", Some(200), Some(LEADER), 100_200);

    // Then
    assert_eq!(
        (asking, s.only().status.activity),
        (Activity::NeedsYou(Need::Permission), Activity::Done(Outcome::Completed))
    );
}

#[test]
fn given_program_report_when_a_child_group_is_in_front_then_the_agent_receives_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.processes.run(201, 200, LEADER, "vim", "/w/app");
    s.scan();

    // When
    s.agents.heard_at(&session(), Signal::NeedsYou(Need::Permission), Some(201));

    // Then
    assert_eq!(s.only().status.activity, Activity::NeedsYou(Need::Permission));
}

#[test]
fn given_program_report_when_the_front_group_leader_is_gone_then_the_only_agent_receives_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.processes.run(201, 200, LEADER, "sleep", "/w/app");
    s.processes.join(201, 999);
    s.scan();

    // When
    s.agents.heard_at(&session(), Signal::NeedsYou(Need::Permission), Some(999));

    // Then
    assert_eq!(s.only().status.activity, Activity::NeedsYou(Need::Permission));
}

#[rstest]
#[case::child_of_the_agent(200, true)]
#[case::child_of_the_shell(LEADER, false)]
fn given_front_group_whose_leader_is_gone_when_a_title_with_the_mark_arrives_then_only_the_parent_owns_it(
    #[case] parent: u32,
    #[case] expected: bool,
) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.processes.run(201, parent, LEADER, "sleep", "/w/app");
    s.processes.join(201, 999);
    s.scan();
    s.clock.0.store(200_000, Ordering::SeqCst);

    // When
    s.agents.titled(&session(), "✳ Fix login", Some(999), Some(LEADER), 200_000);

    // Then
    assert_eq!(s.only().title_owner, expected);
}

#[test]
fn given_unrelated_pipeline_with_a_dead_leader_when_reporting_then_the_suspended_agent_is_not_chosen() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.processes.run(201, LEADER, 999, "less", "/w/app");
    s.scan();

    // When
    s.agents.heard_at(&session(), Signal::NeedsYou(Need::Permission), Some(999));

    // Then
    assert_eq!(s.only().status.activity, Activity::Unknown);
}

#[test]
fn given_child_group_title_without_activity_mark_when_read_then_the_agent_keeps_its_own_title() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.processes.run(201, 200, 201, "vim", "/w/app");
    s.processes.join(201, 300);
    s.scan();
    s.clock.0.store(200_000, Ordering::SeqCst);

    // When
    s.agents.titled(&session(), "notes.txt - VIM", Some(300), Some(LEADER), 200_000);

    // Then
    let agent = s.only();
    assert!(!agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Unknown);
}

#[test]
fn given_child_in_the_claude_group_when_an_unmarked_title_appears_then_it_does_not_own_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.clock.0.store(200_000, Ordering::SeqCst);

    // When
    s.agents.titled(&session(), "notes.txt - VIM", Some(200), Some(LEADER), 200_000);

    // Then
    let agent = s.only();
    assert!(!agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Unknown);
}

#[rstest]
#[case::check_same_group("✓ Tests passed", 200)]
#[case::check_child_group("✓ Tests passed", 300)]
#[case::warning_same_group("⚠ prod-db", 200)]
#[case::warning_child_group("⚠ prod-db", 300)]
fn given_generic_title_glyph_when_it_arrives_for_claude_then_it_is_not_owned(#[case] title: &str, #[case] front: u32) {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.processes.run(201, 200, LEADER, "npm run dev", "/w/app");
    s.processes.join(201, 300);
    s.scan();
    s.clock.0.store(200_000, Ordering::SeqCst);

    // When
    s.agents.titled(&session(), title, Some(front), Some(LEADER), 200_000);

    // Then
    let agent = s.only();
    assert!(!agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Unknown);
}

#[test]
fn given_script_with_job_control_below_the_agent_when_its_child_group_writes_a_title_then_the_agent_owns_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "/bin/sh /home/me/bin/claude", "/w/app");
    s.processes.run(201, 200, LEADER, "/opt/bin/claude", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.scan();
    assert_eq!(s.only().pid, Some(200));

    // When
    s.agents.titled(&session(), "✳ Fix login", Some(201), Some(LEADER), 100_000);

    // Then
    let agent = s.only();
    assert!(agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Idle);
}

#[test]
fn given_agent_under_an_inner_pty_when_its_group_reports_then_the_agent_receives_it() {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, LEADER, "script -q /dev/null sh", "/w/app");
    s.processes.run(400, 300, 400, "codex", "/w/app");
    let places = || {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: String::new(),
            title_at: 0,
            title_front: Some(300),
            foreground: Some(300),
        }]
    };
    s.agents.scan(&places, &owner);
    let agent = s.only();
    assert_eq!(agent.session, Some(session()));

    // When
    let target = s.agents.id_at(&session(), Some(300));
    s.agents.heard_at(&session(), Signal::NeedsYou(Need::Question), Some(300));

    // Then
    assert_eq!(target, Some(agent.id));
    assert_eq!(s.only().status.activity, Activity::NeedsYou(Need::Question));
}

#[test]
fn given_agent_in_another_app_terminal_when_looking_then_it_is_not_attached_to_our_session() {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, 300, "alacritty", "/w/app");
    s.processes.run(400, 300, 400, "codex", "/w/app");
    let places = || {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: String::new(),
            title_at: 0,
            title_front: Some(LEADER),
            foreground: Some(LEADER),
        }]
    };

    // When
    s.agents.scan(&places, &owner);

    // Then
    assert_eq!(s.only().session, None);
}

#[rstest]
#[case::interpreter_relay("expect /usr/bin/unbuffer claude")]
#[case::versioned_interpreter_relay("tclsh8.6 /usr/bin/unbuffer claude")]
#[case::python_version_relay("python3.12 /usr/bin/asciinema rec")]
#[case::leader_relay("script -q /dev/null claude")]
fn given_agent_under_an_interpreter_or_leader_relay_when_looking_then_it_is_attached(#[case] command: &str) {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, 300, command, "/w/app");
    s.processes.run(400, 300, 400, "claude", "/w/app");
    let places = || {
        vec![Place {
            session: session(),
            leader: 300,
            title: String::new(),
            title_at: 0,
            title_front: Some(300),
            foreground: Some(300),
        }]
    };

    // When
    s.agents.scan(&places, &owner);

    // Then
    assert_eq!(s.only().session, Some(session()));
}

#[test]
fn given_child_group_in_front_when_the_agent_title_is_marked_then_it_still_owns_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.processes.run(201, 200, LEADER, "vim", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let front = |title: &str, front: u32| {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: title.into(),
            title_at: 100_000,
            title_front: Some(front),
            foreground: Some(front),
        }]
    };
    s.agents.scan(&|| front("", 201), &owner);

    // When
    s.agents.titled(&session(), "⠹ Working | app", Some(201), Some(LEADER), 100_000);

    // Then
    let agent = s.only();
    assert!(agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Working);
}

#[test]
fn given_child_group_in_front_when_the_title_is_unmarked_then_it_is_dropped_after_returning() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.processes.run(201, 200, LEADER, "vim", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let place = |title: &str, title_at: u64, front: u32| {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: title.into(),
            title_at,
            title_front: Some(201),
            foreground: Some(front),
        }]
    };
    s.agents.scan(&|| place("", 0, 201), &owner);
    s.agents.titled(&session(), "app", Some(201), Some(LEADER), 100_100);
    let held = s.only().title_owner;

    // When
    s.processes.end(201);
    s.clock.0.store(100_300, Ordering::SeqCst);
    s.agents.scan(&|| place("app", 100_100, 200), &owner);

    // Then
    assert!(!held);
    assert!(!s.only().title_owner);
}

#[test]
fn given_living_child_in_front_when_the_agent_returns_then_the_child_title_is_not_claimed() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.processes.run(201, 200, LEADER, "npm", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let place = |title: &str, title_at: u64, front: u32| {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: title.into(),
            title_at,
            title_front: Some(201),
            foreground: Some(front),
        }]
    };
    s.agents.scan(&|| place("", 0, 201), &owner);
    s.agents.titled(&session(), "npm run dev", Some(201), Some(LEADER), 100_100);
    let held = s.only().title_owner;

    // When
    s.clock.0.store(100_300, Ordering::SeqCst);
    s.agents.scan(&|| place("npm run dev", 100_100, 200), &owner);

    // Then
    assert!(!held);
    assert!(!s.only().title_owner);
}

#[test]
fn given_relayed_agent_suspended_in_inner_terminal_when_routing_then_it_is_not_in_front() {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, LEADER, "script -q /dev/null sh", "/w/app");
    s.processes.run(400, 300, 400, "codex", "/w/app");
    let places = || {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: String::new(),
            title_at: 0,
            title_front: Some(300),
            foreground: Some(300),
        }]
    };
    s.agents.scan(&places, &owner);
    let id = s.only().id;

    // When
    s.processes.use_terminal(400, 399);
    let suspended = s.agents.id_at(&session(), Some(300));
    s.processes.use_terminal(400, 400);
    let running = s.agents.id_at(&session(), Some(300));

    // Then
    assert_eq!(suspended, None);
    assert_eq!(running, Some(id));
}

#[test]
fn given_relayed_agent_when_another_look_finds_no_relay_in_front_then_a_title_read_before_still_counts() {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, LEADER, "script -q /dev/null sh", "/w/app");
    s.processes.run(400, 300, 400, "codex", "/w/app");
    s.agents.scan(&|| place_with("", 0, 300, 300), &owner);
    s.agents.prefetch_terminals(&session(), &[Some(300)]);

    // When
    s.agents.prefetch_terminals(&session(), &[Some(LEADER)]);
    s.agents.titled(&session(), "⠹ Fix it", Some(300), Some(LEADER), 1_000);

    // Then
    assert_eq!((s.only().title_owner, s.only().status.activity), (true, Activity::Working));
}

#[test]
fn given_shell_behind_a_relay_that_execs_an_agent_when_its_old_title_is_seen_then_it_is_not_the_agents() {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, LEADER, "script -q /dev/null zsh", "/w/app");
    s.processes.run(400, 300, 400, "-zsh", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.agents.scan(&|| place_with("shop (main)", 100_000, 300, 300), &owner);

    // When
    s.processes.become_program(400, "codex");
    s.clock.0.store(200_000, Ordering::SeqCst);
    s.agents.scan(&|| place_with("shop (main)", 100_000, 300, 300), &owner);

    // Then
    let agent = s.only();
    assert_eq!((agent.session, agent.title_owner, agent.status.activity), (Some(session()), false, Activity::Unknown));
}

#[test]
fn given_agent_that_returns_during_a_look_when_its_title_was_read_in_the_change_then_a_later_look_gives_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.agents.scan(&|| place_with("", 0, LEADER, LEADER), &owner);
    let suspended = s.only().in_front;

    // When
    s.clock.0.store(200_000, Ordering::SeqCst);
    let returning = || {
        let trying = TitleTry::After { before: None };
        assert!(s.agents.titled_after(&session(), "Fix login", 200, trying, 200_000, 200_000));
        place_with("", 0, 200, 200)
    };
    s.agents.scan(&returning, &owner);
    s.clock.0.store(201_000, Ordering::SeqCst);
    s.agents.scan(&|| place_with("Fix login", 200_000, 200, 200), &owner);

    // Then
    let agent = s.only();
    assert_eq!((suspended, agent.title_owner, agent.status.activity), (false, true, Activity::Idle));
}

#[test]
fn given_other_app_started_by_interpreter_script_when_looking_then_agent_is_not_attached() {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, 300, "bash ./bin/script -q /dev/null sh", "/w/app");
    s.processes.run(400, 300, 400, "codex", "/w/app");
    let places = || {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: String::new(),
            title_at: 0,
            title_front: Some(300),
            foreground: Some(300),
        }]
    };

    // When
    s.agents.scan(&places, &owner);

    // Then
    assert_eq!(s.only().session, None);
}

#[test]
fn given_older_agent_in_front_when_the_terminal_names_no_group_then_keys_reach_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.clock.0.store(200_000, Ordering::SeqCst);
    s.processes.run(300, LEADER, LEADER, "codex", "/w/app");
    s.agents.scan(&|| place_with("", 0, 200, 200), &owner);

    // When
    let reached = s.agents.id_at(&session(), None);

    // Then
    let found = reached.and_then(|id| s.agents.get(&id).ok()).map(|agent| (agent.kind, agent.in_front));
    assert_eq!((s.agents.all().len(), found), (2, Some((AgentKind::Claude, true))));
}

#[test]
fn given_in_front_agent_when_the_foreground_group_leader_is_unreadable_then_keys_still_reach_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.agents.scan(
        &|| {
            vec![Place {
                session: session(),
                leader: LEADER,
                title: String::new(),
                title_at: 0,
                title_front: None,
                foreground: Some(200),
            }]
        },
        &owner,
    );
    let id = s.only().id;

    // When
    let target = s.agents.id_at(&session(), Some(999));

    // Then
    assert_eq!(target, Some(id));
}

#[test]
fn given_marked_title_older_than_the_process_start_when_in_front_then_it_still_owns_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.agents.scan(
        &|| {
            vec![Place {
                session: session(),
                leader: LEADER,
                title: String::new(),
                title_at: 0,
                title_front: None,
                foreground: Some(200),
            }]
        },
        &owner,
    );

    // When
    s.agents.titled(&session(), "⠂ Fix login", Some(200), Some(LEADER), 500);

    // Then
    let agent = s.only();
    assert!(agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Working);
}

#[test]
fn given_relayed_agent_working_title_when_an_unmarked_resting_title_arrives_then_it_ends() {
    // Given
    let s = setup();
    s.processes.run(300, LEADER, LEADER, "script -q /dev/null sh", "/w/app");
    s.processes.run(400, 300, 400, "codex", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let place = |title: &str, title_at: u64| {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: title.into(),
            title_at,
            title_front: Some(300),
            foreground: Some(300),
        }]
    };
    s.agents.scan(&|| place("⠹ app", 100_000), &owner);
    let working = s.only().status.activity;

    // When
    s.clock.0.store(100_200, Ordering::SeqCst);
    s.agents.titled(&session(), "app", Some(300), Some(LEADER), 100_200);
    let agent = s.only();

    // Then
    assert_eq!(working, Activity::Working);
    assert!(agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Done(Outcome::Completed));
}

/// An agent whose hooks told about work. Its title did, too, and ended with `last`.
fn hooked_and_titled(last: &str) -> Setup {
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.agents.scan(&|| place_with("", 0, 200, 200), &owner);
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "session_id": "talk-1", "prompt": "Fix it"}));
    s.clock.0.store(101_000, Ordering::SeqCst);
    s.agents.titled(&session(), "⠹ Fix it", Some(200), Some(LEADER), 101_000);
    s.agents.titled(&session(), last, Some(200), Some(LEADER), 101_000);
    s
}

#[rstest]
#[case::still_works("⠹ Fix it", 30 * 60 * 1000, Activity::Unknown)]
#[case::rests_already("✳ Fix it", 10_000, Activity::Done(Outcome::Interrupted))]
fn given_agent_with_hooks_when_a_title_of_nobody_follows_its_own_then_only_the_sign_of_work_is_gone(
    #[case] last: &str,
    #[case] silence: u64,
    #[case] expected: Activity,
) {
    // Given
    let s = hooked_and_titled(last);
    let before = s.only().status.activity;

    // When
    s.agents.titled_unknown(&session());
    s.clock.0.store(101_000 + silence, Ordering::SeqCst);
    s.agents.scan(&|| place_with("", 0, 200, 200), &owner);

    // Then
    assert_eq!((before, s.only().status.activity), (Activity::Working, expected));
}

#[test]
fn given_title_of_nobody_after_work_when_the_agent_rests_in_its_next_title_then_the_turn_ends() {
    // Given
    let s = hooked_and_titled("⠹ Fix it");
    s.agents.titled_unknown(&session());

    // When
    s.clock.0.store(102_000, Ordering::SeqCst);
    s.agents.titled(&session(), "✳ Fix it", Some(200), Some(LEADER), 102_000);
    let before = s.only().status.activity;
    s.clock.0.store(112_000, Ordering::SeqCst);
    s.agents.scan(&|| place_with("", 0, 200, 200), &owner);

    // Then
    assert_eq!((before, s.only().status.activity), (Activity::Working, Activity::Done(Outcome::Interrupted)));
}

#[test]
fn given_number_of_an_agent_that_another_program_has_now_when_a_key_is_typed_then_the_agent_is_not_reached() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.agents.scan(&|| place_with("", 0, 200, 200), &owner);
    let before = s.agents.id_at(&session(), Some(200)).is_some();

    // When
    s.processes.end(200);
    s.processes.run(200, LEADER, LEADER, "vim", "/w/app");

    // Then
    assert_eq!((before, s.agents.id_at(&session(), Some(200))), (true, None));
}

#[test]
fn given_working_title_when_an_unknown_title_drops_it_then_silence_makes_it_unknown() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.agents.scan(
        &|| {
            vec![Place {
                session: session(),
                leader: LEADER,
                title: "⠹ app".into(),
                title_at: 100_000,
                title_front: Some(200),
                foreground: Some(200),
            }]
        },
        &owner,
    );
    let working = s.only().status.activity;

    // When
    s.agents.titled_unknown(&session());
    s.clock.0.store(100_000 + 30 * 60 * 1000, Ordering::SeqCst);
    s.agents.scan(
        &|| {
            vec![Place {
                session: session(),
                leader: LEADER,
                title: "app".into(),
                title_at: 200_000,
                title_front: Some(999),
                foreground: Some(999),
            }]
        },
        &owner,
    );

    // Then
    assert_eq!((working, s.only().status.activity), (Activity::Working, Activity::Unknown));
}

#[test]
fn given_in_front_agent_when_a_report_comes_from_an_unreadable_group_without_members_then_it_receives_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.agents.scan(
        &|| {
            vec![Place {
                session: session(),
                leader: LEADER,
                title: String::new(),
                title_at: 0,
                title_front: None,
                foreground: Some(200),
            }]
        },
        &owner,
    );

    // When
    s.agents.heard_at(&session(), Signal::NeedsYou(Need::Permission), Some(999));

    // Then
    assert_eq!(s.only().status.activity, Activity::NeedsYou(Need::Permission));
}

#[test]
fn given_marked_title_when_same_unmarked_resting_title_arrives_then_it_keeps_ownership() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "codex", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    let place = |title: &str, at: u64| {
        vec![Place {
            session: session(),
            leader: LEADER,
            title: title.into(),
            title_at: at,
            title_front: Some(200),
            foreground: Some(200),
        }]
    };
    s.agents.scan(&|| place("⠋ codex exec crash", 100_000), &owner);
    let working = s.only().status.activity;

    // When
    s.clock.0.store(100_200, Ordering::SeqCst);
    s.agents.titled(&session(), "codex exec crash", Some(200), Some(LEADER), 100_200);
    let agent = s.only();

    // Then
    assert_eq!(working, Activity::Working);
    assert!(agent.title_owner);
    assert_eq!(agent.status.activity, Activity::Done(Outcome::Completed));
}

#[test]
fn given_unknown_foreground_when_title_arrives_then_the_last_agent_in_front_gets_it() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.processes.run(201, LEADER, LEADER, "claude", "/w/app");
    s.clock.0.store(100_000, Ordering::SeqCst);
    s.agents.scan(
        &|| {
            vec![Place {
                session: session(),
                leader: LEADER,
                title: String::new(),
                title_at: 0,
                title_front: None,
                foreground: Some(200),
            }]
        },
        &owner,
    );

    // When
    s.agents.titled(&session(), "⠂ Fix login", None, Some(LEADER), 100_000);
    let agents = s.agents.all();
    let older = agents.iter().find(|agent| agent.pid == Some(200)).unwrap();
    let newer = agents.iter().find(|agent| agent.pid == Some(201)).unwrap();

    // Then
    assert_eq!(older.status.activity, Activity::Working);
    assert_ne!(newer.status.activity, Activity::Working);
}

#[test]
fn given_grok_shell_wait_when_the_task_completes_then_the_next_stop_ends_the_agent() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "grok", "/w/app");
    s.scan();
    s.report(
        200,
        &json!({"hookEventName": "stop", "sessionId": "c1", "backgroundTasks": [
            {"id": "b1", "type": "shell", "status": "running"}
        ]}),
    );
    let waiting = s.only().status.activity;

    // When
    s.report(200, &json!({"hookEventName": "notification", "notificationType": "task_complete", "sessionId": "c1", "message": "b1 done"}));
    let after_task = s.only().status.activity;
    s.report(200, &json!({"hookEventName": "stop", "sessionId": "c1", "backgroundTasks": []}));

    // Then
    assert_eq!(
        (waiting, after_task, s.only().status.activity),
        (Activity::Background, Activity::Background, Activity::Done(Outcome::Completed))
    );
}

#[test]
fn given_grok_shell_started_then_cancelled_when_it_completes_then_the_agent_is_interrupted() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "grok", "/w/app");
    s.scan();
    s.report(200, &json!({"hookEventName": "user_prompt_submit", "sessionId": "c1", "prompt": "Run it"}));
    s.report(
        200,
        &json!({"hookEventName": "post_tool_use", "sessionId": "c1",
            "toolResult": {"type": "BackgroundTaskStarted", "task_id": "b2"}}),
    );

    // When
    s.report(200, &json!({"hookEventName": "stop_cancelled", "sessionId": "c1"}));
    let waiting = (s.only().status.activity, s.only().status.is_turn_over());
    s.report(200, &json!({"hookEventName": "notification", "notificationType": "task_complete", "sessionId": "c1", "message": "b2 done"}));

    // Then
    assert_eq!(waiting, (Activity::Background, true));
    assert_eq!(s.only().status.activity, Activity::Done(Outcome::Interrupted));
}

#[test]
fn given_grok_failed_turn_with_a_started_shell_when_it_completes_then_the_doubt_clears() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "grok", "/w/app");
    s.scan();
    s.report(200, &json!({"hookEventName": "user_prompt_submit", "sessionId": "c1", "prompt": "Run it"}));
    s.report(
        200,
        &json!({"hookEventName": "post_tool_use", "sessionId": "c1",
            "toolResult": {"type": "BackgroundTaskStarted", "task_id": "b2"}}),
    );

    // When
    s.report(200, &json!({"hookEventName": "stop_failure", "sessionId": "c1"}));
    let doubt = s.only().status.might_have_background();
    s.report(
        200,
        &json!({"hookEventName": "notification", "notificationType": "task_complete", "sessionId": "c1", "message": "b2 done"}),
    );

    // Then
    assert!(doubt);
    assert!(!s.only().status.might_have_background());
}

#[test]
fn given_claude_background_notification_when_escaped_then_it_is_not_left_with_doubt() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Run it"}));
    s.report(200, &json!({"hook_event_name": "PostToolUse", "tool_response": {"backgroundTaskId": "b1"}}));
    s.clock.0.store(100, Ordering::SeqCst);
    s.report(
        200,
        &json!({"hook_event_name": "UserPromptSubmit", "prompt": "<task-notification><task-id>b1</task-id><status>completed</status><summary>done</summary></task-notification>"}),
    );

    // When
    s.clock.0.store(200, Ordering::SeqCst);
    s.agents.interrupted(&session());
    s.clock.0.store(200 + 10_000, Ordering::SeqCst);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!(agent.status.activity, Activity::Done(Outcome::Interrupted));
    assert!(!agent.status.might_have_background());
}

#[test]
fn given_claude_two_started_tasks_when_one_notification_ends_then_the_other_keeps_doubt() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Run it"}));
    s.report(200, &json!({"hook_event_name": "PostToolUse", "tool_response": {"backgroundTaskId": "b1"}}));
    s.report(200, &json!({"hook_event_name": "PostToolUse", "tool_response": {"backgroundTaskId": "b2"}}));
    s.clock.0.store(100, Ordering::SeqCst);
    s.report(
        200,
        &json!({"hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>b1</task-id><status>completed</status><summary>done</summary></task-notification>"}),
    );

    // When
    s.clock.0.store(200, Ordering::SeqCst);
    s.agents.interrupted(&session());
    s.clock.0.store(200 + 10_000, Ordering::SeqCst);
    s.scan();
    s.clock.0.store(200 + 20_000, Ordering::SeqCst);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!(agent.status.activity, Activity::Done(Outcome::Interrupted));
    assert!(agent.status.might_have_background());
}

#[test]
fn given_claude_empty_stop_when_notification_and_escape_follow_then_it_is_not_left_with_doubt() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Run it"}));
    s.report(200, &json!({"hook_event_name": "PostToolUse", "tool_response": {"backgroundTaskId": "b1"}}));
    s.report(200, &json!({"hook_event_name": "Stop", "background_tasks": []}));
    s.clock.0.store(100, Ordering::SeqCst);
    s.report(
        200,
        &json!({"hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>b1</task-id><status>completed</status><summary>done</summary></task-notification>"}),
    );

    // When
    s.clock.0.store(200, Ordering::SeqCst);
    s.agents.interrupted(&session());
    s.clock.0.store(200 + 10_000, Ordering::SeqCst);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!(agent.status.activity, Activity::Done(Outcome::Interrupted));
    assert!(!agent.status.might_have_background());
}

#[test]
fn given_claude_listed_stop_when_next_prompt_ends_empty_then_it_waits_for_the_notification() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Run it"}));
    s.report(
        200,
        &json!({"hook_event_name": "Stop", "background_tasks": [{"id": "b1", "type": "shell", "status": "running"}]}),
    );

    // When
    s.clock.0.store(100, Ordering::SeqCst);
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Again"}));
    s.report(200, &json!({"hook_event_name": "Stop", "background_tasks": []}));
    let waiting = s.only().status.activity;

    // Then
    assert_eq!(waiting, Activity::Background);
    s.clock.0.store(200, Ordering::SeqCst);
    s.report(
        200,
        &json!({"hook_event_name": "UserPromptSubmit",
            "prompt": "<task-notification><task-id>b1</task-id><status>completed</status><summary>done</summary></task-notification>"}),
    );
    s.clock.0.store(300, Ordering::SeqCst);
    s.agents.interrupted(&session());
    s.clock.0.store(10_500, Ordering::SeqCst);
    s.scan();
    let agent = s.only();
    assert_eq!(agent.status.activity, Activity::Done(Outcome::Interrupted));
    assert!(!agent.status.might_have_background());
}

#[test]
fn given_claude_listed_stop_when_task_stops_and_new_turn_is_escaped_then_there_is_no_doubt() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "claude", "/w/app");
    s.scan();
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Run it"}));
    s.report(
        200,
        &json!({"hook_event_name": "Stop", "background_tasks": [{"id": "b1", "type": "shell", "status": "running"}]}),
    );

    // When
    s.clock.0.store(100, Ordering::SeqCst);
    s.report(200, &json!({"hook_event_name": "UserPromptSubmit", "prompt": "Again"}));
    s.report(
        200,
        &json!({"hook_event_name": "PostToolUse", "tool_name": "TaskStop", "tool_response": {"task_id": "b1"}}),
    );
    s.clock.0.store(200, Ordering::SeqCst);
    s.agents.interrupted(&session());
    s.clock.0.store(10_500, Ordering::SeqCst);
    s.scan();

    // Then
    let agent = s.only();
    assert_eq!(agent.status.activity, Activity::Done(Outcome::Interrupted));
    assert!(!agent.status.might_have_background());
}

#[test]
fn given_grok_live_subagent_and_unlisted_failure_when_shell_completes_then_doubt_stays() {
    // Given
    let s = setup();
    s.processes.run(200, LEADER, LEADER, "grok", "/w/app");
    s.scan();
    s.report(200, &json!({"hookEventName": "user_prompt_submit", "sessionId": "talk-1", "prompt": "Run it"}));
    s.report(
        200,
        &json!({"hookEventName": "subagent_start", "sessionId": "talk-1", "subagentId": "a1", "subagentType": "explore", "description": "help"}),
    );
    s.report(
        200,
        &json!({"hookEventName": "post_tool_use", "sessionId": "talk-1", "toolResult": {"type": "BackgroundTaskStarted", "task_id": "b1"}}),
    );
    s.report(200, &json!({"hookEventName": "stop_failure", "sessionId": "talk-1"}));
    let alive = s.only().crew.alive_subagents();

    // When
    s.report(200, &json!({"hookEventName": "notification", "notificationType": "task_complete", "sessionId": "talk-1", "message": "b1 done"}));

    // Then
    let agent = s.only();
    assert!(alive > 0, "alive={alive} agent={agent:?}");
    assert!(agent.status.might_have_background());
}
