//! Agents that work together, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::ScopedJoinHandle;

use serde_json::Value;
use support::{World, isolated};

/// Does what its brief says, and what its mail says.
const AGENT: &str = r#"#!/bin/sh
kw="$KILLERWHALE_CLI"
tell() { printf '{"hook_event_name":"%s","session_id":"talk-1","prompt":"p"}' "$1" | "$kw" hook claude >/dev/null; }
work() {
    case "$1" in
    *"TASK: build"*) "$kw" worker note "compiling"; "$kw" worker done "built in $(pwd)" ;;
    *"TASK: query"*) "$kw" worker done "used $("$kw" ask "which port?" --wait 60)" ;;
    *"TASK: ask"*) "$kw" ask "which port?" ;;
    *"TASK: give up"*) "$kw" worker done --failed "no compiler" ;;
    *"mail check"*)
        mail=$("$kw" mail check)
        echo "$mail"
        case "$mail" in *"answer from"*) "$kw" worker done "used $(echo "$mail" | tail -1)" ;; esac ;;
    esac
}
tell SessionStart
for prompt; do :; done
case "$prompt" in *"TASK:"*)
    tell UserPromptSubmit
    work "$prompt"
    tell Stop ;;
esac
while read -r line; do
    tell UserPromptSubmit
    work "$line"
    tell Stop
done
"#;

/// A project with agents, and a terminal that coordinates a run.
struct Team {
    world: World,
    coordinator: String,
}

impl Team {
    /// `coordinator`: the command that makes the terminal.
    fn new(coordinator: &[&str]) -> Self {
        let world = World::new();
        world.tool("claude", AGENT);
        world.kw("app", &["project", "add"]);
        let coordinator = world.id("app/packages/web", coordinator);
        let team = Self { world, coordinator };
        team.kw(&["run", "create", "ship it"]);
        team
    }

    fn command(&self, args: &[&str]) -> Command {
        self.command_in(&self.coordinator, args)
    }

    /// What somebody in another terminal would run.
    fn command_in(&self, terminal: &str, args: &[&str]) -> Command {
        let mut command = self.world.command(&self.world.path("app/packages/web"), args);
        command.env("KILLERWHALE_SESSION", terminal);
        command
    }

    fn terminal_of(&self, worker: &str) -> String {
        self.json(&["worker", "show", worker])["session"].as_str().unwrap().to_owned()
    }

    /// What the coordinator gets from a command that must succeed.
    fn kw(&self, args: &[&str]) -> String {
        let out = self.command(args).output().unwrap();
        assert!(out.status.success(), "kw {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn refusal(&self, args: &[&str]) -> String {
        let out = self.command(args).output().unwrap();
        assert!(!out.status.success(), "kw {args:?} succeeded");
        String::from_utf8(out.stderr).unwrap()
    }

    fn id(&self, args: &[&str]) -> String {
        self.kw(args).split_whitespace().next().unwrap().to_owned()
    }

    fn task(&self, title: &str) -> String {
        self.id(&["task", "add", "everything about it", "--title", title])
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.kw(&[&["--json"], args].concat())).unwrap()
    }

    /// A worker for a new task whose worktree is not done before the file is there that is returned.
    fn start_slowly(&self) -> (Child, PathBuf) {
        let task = self.task("wait");
        let (hook, go) = (self.world.path("app/.git/hooks/post-checkout"), self.world.path("go"));
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        // It ends with the test, too.
        let wait = format!("#!/bin/sh\nwhile [ -e \"$0\" ] && ! [ -e '{}' ]; do sleep 0.05; done\n", go.display());
        std::fs::write(&hook, wait).unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let start = ["worker", "start", &task, "--agent", "claude", "--new-worktree", "slow"];
        let starting = self.command(&start).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        self.world.until("the worker is starting", || self.states().1 == ["starting"]);
        (starting, go)
    }

    /// States of all tasks and workers, in the order they were made.
    fn states(&self) -> (Vec<String>, Vec<String>) {
        let run = self.json(&["run", "show"]);
        let states = |of: &str| {
            let all = run[of].as_array().unwrap();
            all.iter().map(|one| one["state"].as_str().unwrap().to_owned()).collect()
        };
        (states("tasks"), states("workers"))
    }
}

#[test]
fn given_task_when_a_worker_gets_it_in_a_new_worktree_then_its_report_arrives_and_the_task_is_completed() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("build");

    // When
    let worker = team.id(&["worker", "start", &task, "--agent", "claude", "--new-worktree", "build"]);
    let mail = team.kw(&["mail", "check", "--wait", "60"]);

    // Then
    let place = team.world.path("kw/worktrees/app/build");
    assert!(mail.contains(&format!("report from {worker}")) && mail.contains(&format!("built in {}", place.display())));
    assert_eq!(team.states(), (vec!["completed".to_owned()], vec!["succeeded".to_owned()]));
    let workspace = team.world.id("kw/worktrees/app/build/packages/web", &["worktree", "current"]);
    assert_eq!(team.json(&["worker", "show", &worker])["workspace"], workspace.as_str());
}

#[test]
fn given_question_of_a_worker_when_the_coordinator_answers_then_the_worker_goes_on_with_it() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("ask");
    team.kw(&["worker", "start", &task, "--agent", "claude"]);

    // When
    let question = team.kw(&["mail", "check", "--wait", "60"]);
    team.kw(&["mail", "answer", question.split_whitespace().next().unwrap(), "8080"]);
    let report = team.kw(&["mail", "check", "--wait", "60"]);

    // Then
    assert!(question.contains("which port?"), "{question}");
    assert!(report.contains("used 8080"), "{report}");
}

#[test]
fn given_agent_that_coordinates_when_a_worker_reports_then_it_is_woken_and_both_are_in_the_tree() {
    // Given
    let team = Team::new(&["agent", "start", "claude"]);
    let task = team.task("give up");

    // When
    let worker = team.id(&["worker", "start", &task, "--agent", "claude"]);

    // Then
    team.world.until_shown(&team.coordinator, "no compiler");
    assert_eq!(team.states(), (vec!["failed".to_owned()], vec!["failed".to_owned()]));
    let trees = team.json(&["agent", "tree", "--project", "app"]);
    let run = trees.as_array().unwrap().iter().find(|tree| tree["label"] == "ship it").unwrap();
    let nested = &run["children"][0]["children"][0];
    assert_eq!((run["children"][0]["kind"].as_str(), nested["id"].as_str()), (Some("agent"), Some(worker.as_str())));
}

#[test]
fn given_agent_that_runs_already_when_it_gets_a_task_then_it_does_it_in_its_terminal() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let terminal = team.world.id("app/packages", &["agent", "start", "claude"]);
    team.world.until_listed("idle");
    let task = team.task("build");

    // When
    let worker = team.id(&["worker", "start", &task, "--to", &terminal]);

    // Then
    let mail = team.kw(&["mail", "check", "--wait", "60"]);
    assert!(mail.contains(&format!("built in {}", team.world.path("app/packages").display())), "{mail}");
    assert_eq!(team.json(&["worker", "show", &worker])["session"], terminal.as_str());
}

#[test]
fn given_worker_that_does_nothing_when_stopping_it_then_its_terminal_ends_and_the_task_is_free() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("wait");
    let worker = team.id(&["worker", "start", &task, "--agent", "claude"]);
    let terminal = team.json(&["worker", "show", &worker])["session"].as_str().unwrap().to_owned();

    // When
    team.kw(&["worker", "stop", &worker]);
    team.world.until("the task is free", || team.states().0 == ["ready"]);
    let second = team.id(&["worker", "start", &task, "--agent", "claude"]);

    // Then
    let listed = team.world.kw("", &["terminal", "list"]);
    assert!(listed.lines().any(|line| line.contains(&terminal) && !line.contains("running")), "{listed}");
    assert_ne!(second, worker);
}

#[test]
fn given_two_who_start_the_same_task_when_both_ask_then_only_one_worker_exists() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("wait");
    let start = || team.command(&["worker", "start", &task, "--agent", "claude"]).output().unwrap().status.success();

    // When
    let started = std::thread::scope(|scope| {
        let both = [scope.spawn(start), scope.spawn(start)];
        both.map(ScopedJoinHandle::join).map(Result::unwrap)
    });

    // Then
    assert_eq!(started.iter().filter(|started| **started).count(), 1);
    assert_eq!(team.states().1.len(), 1);
}

#[test]
fn given_worker_that_cannot_start_when_starting_it_then_the_task_can_be_tried_again_and_no_terminal_is_left() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("build");
    let start = ["worker", "start", &task, "--agent", "claude", "--new-worktree", "x", "--base", "no-such-branch"];

    // When
    let refused = team.refusal(&start);

    // Then
    assert!(refused.contains("no-such-branch"), "{refused}");
    assert_eq!(team.states().0, ["failed"]);
    assert_eq!(team.json(&["terminal", "list"]).as_array().unwrap().len(), 1);
    team.kw(&["worker", "start", &task, "--agent", "claude", "--retry"]);
}

#[test]
fn given_nobody_writes_when_waiting_for_mail_then_it_ends_with_its_own_code() {
    // Given
    let team = Team::new(&["terminal", "create"]);

    // When
    let out = team.command(&["mail", "check", "--wait", "1"]).output().unwrap();

    // Then
    assert_eq!(out.status.code(), Some(75));
}

#[test]
fn given_command_outside_of_a_terminal_when_it_reports_then_it_is_refused() {
    // Given
    let world = World::new();
    let mut command = world.command(&world.path("app"), &["worker", "done", "all of it"]);
    isolated(&mut command, &world.path(""));

    // When
    let out = command.output().unwrap();

    // Then
    assert!(!out.status.success());
    assert!(String::from_utf8(out.stderr).unwrap().contains("this is no terminal of a worker"));
}

#[test]
fn given_worker_that_waits_for_the_answer_when_it_comes_then_the_command_prints_it() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("query");
    let worker = team.id(&["worker", "start", &task, "--agent", "claude"]);
    let question = team.kw(&["mail", "check", "--wait", "60"]);

    // When
    team.kw(&["mail", "answer", question.split_whitespace().next().unwrap(), "-8080"]);
    let report = team.kw(&["mail", "check", "--wait", "60"]);

    // Then
    assert!(report.contains(&format!("report from {worker}")) && report.contains("used -8080"), "{report}");
}

#[test]
fn given_question_for_the_user_when_agents_of_the_run_answer_it_then_they_are_refused_and_the_user_is_not() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let (task, other) = (team.task("build"), team.task("wait"));
    let worker = team.id(&["worker", "start", &other, "--agent", "claude"]);
    let ask = ["decision", "ask", &task, "- which one?", "--option", "a", "--option", "b"];
    let decision = team.id(&ask);
    let answer = ["decision", "answer", &decision, "a"];

    // When
    let blocked = team.states().0;
    let by_coordinator = team.refusal(&answer);
    let by_worker = team.command_in(&team.terminal_of(&worker), &answer).output().unwrap();
    team.world.kw("app", &answer);

    // Then
    assert!(by_coordinator.contains("this question is for the user"), "{by_coordinator}");
    assert!(!by_worker.status.success());
    assert_eq!(
        (blocked, team.states().0),
        (vec!["blocked".to_owned(), "running".to_owned()], vec!["ready".to_owned(), "running".to_owned()])
    );
}

#[test]
fn given_worker_when_it_touches_what_is_not_its_own_then_it_is_refused() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let (own, other) = (team.task("wait"), team.task("wait, too"));
    let worker = team.id(&["worker", "start", &own, "--agent", "claude"]);
    let neighbour = team.id(&["worker", "start", &other, "--agent", "claude"]);
    let run = team.json(&["run", "show"])["run"]["id"].as_str().unwrap().to_owned();
    let terminal = team.terminal_of(&worker);
    let tries: [&[&str]; 5] = [
        &["worker", "stop", &neighbour],
        &["worker", "abandon", &worker],
        &["task", "done", &other],
        &["run", "close", &run],
        &["run", "forget", &run],
    ];

    // When
    let refusals = tries.map(|args| team.command_in(&terminal, args).output().unwrap().stderr);
    let part = team.command_in(&terminal, &["task", "add", "- a part"]).output().unwrap();

    // Then
    let is_refused = |text: &Vec<u8>| String::from_utf8_lossy(text).contains("only for the tasks and workers below");
    assert_eq!(refusals.each_ref().map(is_refused), [true; 5], "{refusals:?}");
    assert!(part.status.success());
    let tasks = team.json(&["task", "list"]);
    assert_eq!(tasks[2]["parent"], own.as_str());
}

#[test]
fn given_run_when_another_terminal_takes_it_over_then_it_can_give_up_the_worker_and_end_the_run() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("wait");
    let worker = team.id(&["worker", "start", &task, "--agent", "claude"]);
    let run = team.json(&["run", "show"])["run"]["id"].as_str().unwrap().to_owned();
    let other = team.world.id("app", &["terminal", "create"]);
    let by_other = |args: &[&str]| team.command_in(&other, args).output().unwrap().status.success();

    // When
    let taken = by_other(&["run", "use", &run]);
    let early = by_other(&["run", "close", &run]);
    let given_up = by_other(&["worker", "abandon", &worker]);
    let closed = by_other(&["run", "close", &run]);
    let forgotten = by_other(&["run", "forget", &run]);

    // Then
    assert_eq!([taken, early, given_up, closed, forgotten], [true, false, true, true, true]);
    assert_eq!(team.json(&["run", "list"]).as_array().unwrap().len(), 0);
}

#[test]
fn given_worker_whose_worktree_is_being_made_when_something_else_changes_then_it_does_not_wait_for_git() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let (mut starting, go) = team.start_slowly();
    let notes = team.world.path("notes");
    std::fs::create_dir(&notes).unwrap();

    // When
    let mut adding = team.command(&["project", "add", "--folder", notes.to_str().unwrap()]).spawn().unwrap();

    // Then
    team.world.until("the project is added", || team.kw(&["project", "list"]).contains("notes"));
    assert_eq!(team.states().1, ["starting"]);
    std::fs::write(&go, "").unwrap();
    assert!(adding.wait().unwrap().success() && starting.wait().unwrap().success());
}

#[test]
fn given_worker_whose_worktree_is_being_made_when_it_is_stopped_then_no_agent_is_left_running() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let (mut starting, go) = team.start_slowly();

    // When
    let workers = team.json(&["worker", "list"]);
    team.kw(&["worker", "stop", workers[0]["id"].as_str().unwrap()]);
    std::fs::write(&go, "").unwrap();
    starting.wait().unwrap();

    // Then
    team.world
        .until("the worker is stopped", || team.states() == (vec!["ready".to_owned()], vec!["stopped".to_owned()]));
    let terminals = team.json(&["terminal", "list"]);
    let running: Vec<_> = terminals.as_array().unwrap().iter().filter(|t| t["state"] == "running").collect();
    assert_eq!(running.len(), 1, "{terminals}");
}

#[test]
fn given_workers_when_the_daemon_is_stopped_by_force_then_they_are_cut_off_and_not_lost() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("wait");
    team.kw(&["worker", "start", &task, "--agent", "claude"]);
    team.world.until("the worker has its task", || team.states().1 == ["working"]);

    // When
    team.kw(&["daemon", "stop", "--force"]);

    // Then
    assert_eq!(team.states(), (vec!["running".to_owned()], vec!["cut_off".to_owned()]));
}

#[test]
fn given_huge_time_when_waiting_for_mail_then_it_waits() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("give up");
    team.kw(&["worker", "start", &task, "--agent", "claude"]);

    // When
    let mail = team.kw(&["mail", "check", "--wait", "18446744073709551615"]);

    // Then
    assert!(mail.contains("no compiler"), "{mail}");
}

#[test]
fn given_mail_when_it_cannot_be_printed_then_it_stays_unread() {
    // Given
    let team = Team::new(&["terminal", "create"]);
    let task = team.task("give up");
    team.kw(&["worker", "start", &task, "--agent", "claude"]);
    team.world.until("the report is there", || team.states().1 == ["failed"]);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);

    // When
    let printed = team.command(&["mail", "check"]).stdout(writer).status().unwrap();

    // Then
    assert!(!printed.success());
    assert!(team.kw(&["mail", "check"]).contains("no compiler"));
}
