//! Agents that work together, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::process::Command;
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
        let mut command = self.world.command(&self.world.path("app/packages/web"), args);
        command.env("KILLERWHALE_SESSION", &self.coordinator);
        command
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
