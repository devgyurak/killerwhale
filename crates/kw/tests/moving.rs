//! The data folder of killerwhale becomes that of Seiren, with the real program and daemons in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use rstest::rstest;
use serde_json::Value;
use support::{World, isolated};

const OLD: &str = ".killerwhale";
const NEW: &str = ".seiren";
/// Ends the daemon of the usual folder also when this test is killed.
const GUARD: &str = r#"read -r line; "$0" daemon stop --force; exit 0"#;

/// Keeps its conversation in a folder with the name of the one it runs in, as the real one does.
const CLAUDE: &str = r#"#!/bin/sh
case "$*" in *--settings*) ;; *) exit 1 ;; esac
printf '%s\n' "$@" >> "$HOME/claude.txt"
project="$HOME/.claude/projects/$(pwd -P | tr -c 'A-Za-z0-9\n' -)"
mkdir -p "$project"
echo '{"type":"user","message":{"content":"mend it"}}' > "$project/talk-1.jsonl"
printf '{"hook_event_name":"Stop","session_id":"talk-1"}' | "$SEIREN_CLI" hook claude >/dev/null
echo "waits in $(pwd -P)"
read -r line
"#;

/// A home in which nothing says where the data is, as that of a user.
struct Home {
    world: World,
    guard: Child,
    /// As HOME says it.
    written: PathBuf,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.guard.stdin.take().map(|mut input| input.write_all(b"done\n"));
        let _ = self.guard.wait();
    }
}

impl Home {
    /// Has the data of an older version: a project, a worktree with work in it, and a terminal in a subfolder of that.
    fn new() -> Self {
        Self::spelled(OLD)
    }

    fn spelled(name: &str) -> Self {
        let world = World::new();
        std::fs::DirBuilder::new().mode(0o700).create(world.path("").join(name)).unwrap();
        let mut guard = Command::new("/bin/sh");
        isolated(&mut guard, &world.path(""));
        guard.env_remove("SEIREN_HOME").args(["-c", GUARD, env!("CARGO_BIN_EXE_sr")]).process_group(0);
        let guard = guard.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let written = world.path("");
        let home = Self { world, guard, written };
        // An older version knows only this folder.
        let mut start = home.command("", &["daemon", "start"]);
        assert!(start.env("SEIREN_HOME", home.world.path("").join(OLD)).output().unwrap().status.success());
        home.kw("app", &["project", "add"]);
        home.kw("app", &["worktree", "create", "fix"]);
        let web = format!("{}/packages/web", home.tree());
        home.kw(&web, &["terminal", "create", "--", "sleep", "600"]);
        std::fs::write(home.world.path(&web).join("main.ts"), "two\n").unwrap();
        std::fs::write(home.world.path(&web).join("new.ts"), "new\n").unwrap();
        home
    }

    fn command(&self, dir: &str, args: &[&str]) -> Command {
        let mut command = self.world.command(&self.world.path(dir), args);
        command.env_remove("SEIREN_HOME").env("HOME", &self.written);
        command
    }

    fn kw(&self, dir: &str, args: &[&str]) -> String {
        let out = self.command(dir, args).output().unwrap();
        assert!(out.status.success(), "sr {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn state(&self) -> Value {
        serde_json::from_str(&self.kw("", &["--json", "status"])).unwrap()
    }

    /// Also has a project that somebody has put in the folder, with a terminal. Git tells where our worktrees are, but nobody
    /// does for that one. The daemon has ended, and the terminals are as it knew them.
    fn with_own_project(folder: &str) -> (Self, Vec<(String, String)>) {
        let home = Self::spelled(folder);
        home.git("", &["clone", "-q", "app", ".killerwhale/own"]);
        home.kw(".killerwhale/own", &["project", "add"]);
        home.kw(".killerwhale/own/packages/web", &["terminal", "create", "--", "sleep", "600"]);
        let before = home.owners();
        home.kw("", &["daemon", "stop", "--force"]);
        (home, before)
    }

    fn start_in_own_project(&self) {
        self.kw("", &["daemon", "start"]);
        self.kw(".seiren/own/packages/web", &["terminal", "create", "--", "sleep", "600"]);
    }

    fn assert_own_project_is_known(&self, before: &[(String, String)]) {
        let real = self.written.canonicalize().unwrap();
        let place = |path: &str| format!("{:?}", real.join(path).to_str().unwrap());
        let own = (place(".seiren/own/packages/web"), before[0].1.clone());
        let fix = (place(".seiren/worktrees/app/fix/packages/web"), before[1].1.clone());
        assert_eq!(self.owners(), [own.clone(), own, fix]);
    }

    /// Where each terminal is, and the workspace it belongs to.
    fn owners(&self) -> Vec<(String, String)> {
        let state = self.state();
        let all = state["sessions"].as_array().unwrap().iter();
        let mut owners: Vec<_> = all.map(|one| (one["cwd"].to_string(), one["workspace"].to_string())).collect();
        owners.sort();
        owners
    }

    fn workspace(&self) -> Value {
        let state = self.state();
        let all = state["workspaces"].as_array().unwrap();
        all.iter().find(|workspace| workspace["is_main"] == false).unwrap().clone()
    }

    /// The worktree, from the home.
    fn tree(&self) -> String {
        let path = self.workspace()["path"].as_str().unwrap().to_owned();
        Path::new(&path).strip_prefix(self.world.path("")).unwrap().to_str().unwrap().to_owned()
    }

    fn git(&self, dir: &str, args: &[&str]) -> String {
        let mut git = Command::new("git");
        isolated(&mut git, &self.world.path(""));
        let out = git.current_dir(self.world.path(dir)).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
    }

    fn is_folder(&self, name: &str) -> bool {
        self.world.path("").join(name).symlink_metadata().is_ok_and(|meta| meta.is_dir())
    }

    fn assert_whole(&self) {
        assert_eq!(std::fs::read_link(self.world.path("").join(OLD)).unwrap(), Path::new(NEW));
        assert!(!self.world.path(NEW).join("moving").exists(), "{}", self.log());
        let prunable = self.git("app", &["worktree", "prune", "-n", "-v", "--expire=now"]);
        assert_eq!(prunable, "");
        let list = self.git("app", &["worktree", "list", "--porcelain"]);
        assert!(!list.contains(OLD) && list.contains(".seiren/worktrees/app/fix\n"), "{list}");
        let status = self.git(".seiren/worktrees/app/fix", &["status", "--porcelain"]);
        assert_eq!(status, " M packages/web/main.ts\n?? packages/web/new.ts");
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.world.path(NEW).join("daemon.log")).unwrap_or_default()
    }
}

#[test]
fn given_data_of_killerwhale_when_starting_then_everything_is_in_the_new_folder_and_works_as_before() {
    // Given
    let home = Home::new();
    let before = home.workspace();
    home.kw("", &["daemon", "stop", "--force"]);

    // When
    let state = home.state();

    // Then
    home.assert_whole();
    let after = home.workspace();
    assert_eq!((&after["id"], &after["branch"], &after["present"]), (&before["id"], &before["branch"], &true.into()));
    let web = home.world.path(".seiren/worktrees/app/fix/packages/web");
    assert_eq!(state["sessions"][0]["cwd"], web.to_str().unwrap());
    assert_eq!(state["sessions"][0]["workspace"], before["id"]);
    // A program started in the subfolder still belongs to the worktree.
    home.kw(".seiren/worktrees/app/fix/packages/web", &["terminal", "create", "--", "sleep", "600"]);
    let owners: Vec<_> = home.state()["sessions"].as_array().unwrap().iter().map(|s| s["workspace"].clone()).collect();
    assert_eq!(owners, [before["id"].clone(), before["id"].clone()]);
}

/// The usual file system of macOS takes both names for the same folder, and says the one that the user has written.
#[cfg(target_os = "macos")]
#[rstest]
#[case::still_so(".Killerwhale")]
#[case::renamed_since(OLD)]
fn given_data_folder_in_other_letter_case_when_it_is_moved_then_what_was_in_it_is_known_in_the_new_place(
    #[case] by_now: &str,
) {
    // Given
    let home = Home::spelled(".Killerwhale");
    let before = home.workspace();
    home.kw("", &["daemon", "stop", "--force"]);
    std::fs::rename(home.world.path(".Killerwhale"), home.world.path("").join(by_now)).unwrap();

    // When
    let state = home.state();

    // Then
    home.assert_whole();
    assert_eq!(
        state["sessions"][0]["cwd"],
        home.world.path(".seiren/worktrees/app/fix/packages/web").to_str().unwrap()
    );
    home.kw(".seiren/worktrees/app/fix/packages/web", &["terminal", "create", "--", "sleep", "600"]);
    let owners: Vec<_> = home.state()["sessions"].as_array().unwrap().iter().map(|s| s["workspace"].clone()).collect();
    assert_eq!(owners, [before["id"].clone(), before["id"].clone()]);
}

/// The home gets another name, and HOME says that.
#[cfg(target_os = "macos")]
fn rename(home: &mut Home) {
    let name = home.written.file_name().unwrap().to_str().unwrap().to_uppercase();
    let now = home.written.with_file_name(name);
    std::fs::rename(&home.written, &now).unwrap();
    home.written = now;
}

/// HOME names a link to the home.
fn go_through_a_link(home: &mut Home) {
    home.written = home.world.path("me");
    std::os::unix::fs::symlink(".", &home.written).unwrap();
}

#[test]
fn given_project_in_the_folder_and_home_behind_a_link_when_it_is_moved_then_a_subfolder_still_belongs_to_it() {
    // Given
    let (mut home, before) = Home::with_own_project(OLD);
    go_through_a_link(&mut home);

    // When
    home.start_in_own_project();

    // Then
    home.assert_own_project_is_known(&before);
}

#[cfg(target_os = "macos")]
#[rstest]
#[case::home_renamed(OLD, rename)]
#[case::home_behind_a_link(".Killerwhale", go_through_a_link)]
fn given_project_in_the_folder_in_other_letter_case_when_it_is_moved_then_a_subfolder_still_belongs_to_it(
    #[case] folder: &str,
    #[case] change: fn(&mut Home),
) {
    // Given
    let (mut home, before) = Home::with_own_project(folder);
    change(&mut home);

    // When
    home.start_in_own_project();

    // Then
    home.assert_own_project_is_known(&before);
}

#[rstest]
#[case::home_behind_the_link(go_through_a_link)]
#[case::only_git_knows_the_link(|_: &mut Home| {})]
fn given_submodule_written_with_a_link_when_it_is_moved_then_git_needs_that_link_no_more(
    #[case] change: fn(&mut Home),
) {
    // Given
    let mut home = Home::new();
    let link = home.world.path("link");
    std::os::unix::fs::symlink(".", &link).unwrap();
    let tree = home.tree();
    let source = home.world.path("app/.git");
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", source.to_str().unwrap(), "lib"];
    home.git(&tree, &add);
    let written = link.join(&tree).join("lib");
    home.git(&format!("{tree}/lib"), &["config", "core.worktree", written.to_str().unwrap()]);
    home.kw("", &["daemon", "stop", "--force"]);
    change(&mut home);

    // When
    home.kw("", &["daemon", "start"]);

    // Then
    std::fs::remove_file(&link).unwrap();
    let lib = ".seiren/worktrees/app/fix/lib";
    assert_eq!(home.git(lib, &["rev-parse", "--show-toplevel"]), home.world.path(lib).to_str().unwrap());
}

#[test]
fn given_daemon_with_a_terminal_when_a_command_runs_then_nothing_is_moved_until_it_has_ended() {
    // Given
    let home = Home::new();

    // When
    home.kw("", &["daemon", "start"]);
    home.kw("", &["daemon", "settle"]);
    let while_it_runs = (home.is_folder(OLD), home.is_folder(NEW));
    home.kw("", &["daemon", "stop", "--force"]);
    home.kw("", &["daemon", "start"]);

    // Then
    assert_eq!(while_it_runs, (true, false));
    home.assert_whole();
}

#[test]
fn given_move_that_was_cut_off_after_the_new_name_when_starting_then_the_rest_is_done() {
    // Given
    let home = Home::new();
    home.kw("", &["daemon", "stop", "--force"]);
    std::fs::rename(home.world.path(OLD), home.world.path("").join(NEW)).unwrap();
    std::fs::write(home.world.path(NEW).join("moving"), "killerwhale\n").unwrap();

    // When
    home.kw("", &["daemon", "start"]);

    // Then
    home.assert_whole();
    assert_eq!(home.tree(), ".seiren/worktrees/app/fix");
}

#[test]
fn given_several_commands_that_start_at_once_when_the_folder_is_moved_then_they_share_one_daemon() {
    // Given
    let home = Home::new();
    home.kw("", &["daemon", "stop", "--force"]);

    // When
    let start = |_| home.command("", &["--json", "daemon", "start"]).stdout(Stdio::piped()).spawn().unwrap();
    let started: Vec<_> = (0..6).map(start).collect();
    let answers = started.into_iter().map(|one| one.wait_with_output().unwrap());
    let answers: Vec<_> = answers.map(|out| (out.status.success(), String::from_utf8(out.stdout).unwrap())).collect();

    // Then
    assert!(answers.iter().all(|answer| answer.0 && *answer == answers[0]), "{answers:?}");
    home.assert_whole();
}

#[test]
fn given_archived_worktree_when_the_folder_was_moved_then_it_can_be_brought_back() {
    // Given
    let home = Home::new();
    home.kw("app", &["worktree", "rm", "fix", "--lose", "running"]);
    let archive = home.state()["archives"][0]["id"].as_str().unwrap().to_owned();
    home.kw("", &["daemon", "stop", "--force"]);

    // When
    home.kw("app", &["worktree", "restore", &archive]);

    // Then
    home.assert_whole();
    assert_eq!(home.tree(), ".seiren/worktrees/app/fix");
}

#[test]
fn given_agent_in_a_worktree_when_the_folder_was_moved_then_its_conversation_goes_on_in_the_new_place() {
    // Given
    let home = Home::new();
    home.world.tool("claude", CLAUDE);
    let agent = home.kw(&home.tree(), &["agent", "start", "claude"]);
    let terminal = agent.split_whitespace().next().unwrap();
    let read = || home.kw("", &["terminal", "read", terminal]);
    home.world.until("the agent has answered", || read().contains("waits in"));
    home.kw("", &["daemon", "stop", "--force"]);

    // When
    home.kw("", &["terminal", "restart", terminal]);

    // Then
    home.world.until("the agent goes on", || {
        read().split_whitespace().collect::<String>().contains(".seiren/worktrees/app/fix")
    });
    let told = std::fs::read_to_string(home.world.path("claude.txt")).unwrap();
    let resumed = told.split("--resume\n").nth(1).unwrap().lines().next().unwrap();
    assert!(resumed.contains("--killerwhale-worktrees-app-fix/talk-1.jsonl"), "{told}");
    assert!(Path::new(resumed).is_file(), "{told}");
}

#[test]
fn given_project_that_starts_in_a_subfolder_when_an_agent_goes_on_in_a_worktree_then_its_talk_is_found_from_there() {
    // Given
    let home = Home::new();
    home.world.tool("claude", CLAUDE);
    home.kw("", &["project", "rm", "app"]);
    home.kw("app/packages/web", &["project", "add"]);
    let folder = |dir: &Path| dir.to_str().unwrap().replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let root = home.world.path(&home.tree());
    let (near, far) = (folder(&root), folder(Path::new("/w/before/packages/web")));
    let write = |project: &str| {
        let project = home.world.path(".claude").join("projects").join(project);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("talk-1.jsonl"), "{}\n").unwrap();
    };
    write(&near);
    write(&far);

    // When
    home.kw("", &["agent", "start", "claude", "--worktree", "fix", "--resume", "talk-1"]);

    // Then
    let file = home.world.path("claude.txt");
    home.world.until("the agent runs", || file.exists());
    let told = std::fs::read_to_string(file).unwrap();
    assert!(told.contains("/talk-1.jsonl\n"), "{told}");
}

#[test]
fn given_new_folder_in_use_when_an_older_version_makes_the_old_one_then_the_new_one_is_still_used() {
    // Given
    let home = Home::new();
    home.kw("", &["daemon", "stop", "--force"]);
    home.kw("", &["daemon", "start"]);
    home.kw("", &["daemon", "stop", "--force"]);
    let (old, new) = (home.world.path("").join(OLD), home.world.path(NEW));
    std::fs::remove_file(&old).unwrap();
    std::fs::remove_file(new.join("moved-from-killerwhale")).unwrap();
    home.kw("", &["daemon", "start"]);

    // When
    std::fs::create_dir(&old).unwrap();
    std::fs::copy(new.join("state.db"), old.join("state.db")).unwrap();
    std::fs::write(old.join("daemon.lock"), "").unwrap();

    // Then
    assert_eq!(home.tree(), ".seiren/worktrees/app/fix");
    assert!(!old.join("daemon.sock").exists());
}

#[test]
fn given_repository_on_a_disk_that_is_away_when_the_folder_moves_then_git_is_told_when_it_is_back() {
    // Given
    let home = Home::new();
    home.kw("", &["daemon", "stop", "--force"]);
    let (app, away) = (home.world.path("app"), home.world.path("").join("away"));
    let left = home.world.path("").join(NEW).join("worktrees-to-follow");
    std::fs::rename(&app, &away).unwrap();

    // When
    home.kw("", &["daemon", "start"]);
    let is_left_at_first = left.exists();
    home.kw("", &["daemon", "stop", "--force"]);
    std::fs::rename(&away, &app).unwrap();
    home.kw("", &["daemon", "start"]);

    // Then
    assert!(is_left_at_first && !left.exists(), "{}", home.log());
    home.assert_whole();
}

/// Runs without `SEIREN_HOME`, as the user does.
fn usual(world: &World, args: &[&str]) -> std::process::Output {
    world.command(&world.path(""), args).env_remove("SEIREN_HOME").output().unwrap()
}

#[rstest]
#[case::daemon(&["daemon", "start"])]
#[case::stop(&["daemon", "stop"])]
#[case::hooks(&["hooks", "install", "codex"])]
#[case::anything(&["status"])]
fn given_folder_of_another_program_when_running_a_command_then_nothing_is_written_there(#[case] args: &[&str]) {
    // Given
    let world = World::new();
    let folder = world.path("").join(NEW);
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("state.db"), "songs").unwrap();

    // When
    let out = usual(&world, args);

    // Then
    let told = String::from_utf8(out.stderr).unwrap();
    assert!(!out.status.success() && told.contains("belongs to another program"), "{told}");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    assert_eq!(std::fs::read_to_string(folder.join("state.db")).unwrap(), "songs");
}

#[test]
fn given_new_home_when_the_hooks_are_installed_before_the_first_daemon_then_it_starts() {
    // Given
    let world = World::new();
    std::fs::create_dir_all(world.path("").join(".codex")).unwrap();
    std::fs::write(world.path("").join(".codex/hooks.json"), "{}").unwrap();

    // When
    let hooks = usual(&world, &["hooks", "install", "codex"]);
    let start = usual(&world, &["daemon", "start"]);
    let stop = usual(&world, &["daemon", "stop", "--force"]);

    // Then
    assert!(hooks.status.success() && stop.status.success());
    assert!(start.status.success(), "{}", String::from_utf8_lossy(&start.stderr));
}

#[test]
fn given_new_home_when_stopping_without_a_daemon_then_nothing_is_created() {
    // Given
    let world = World::new();

    // When
    let stop = usual(&world, &["daemon", "stop"]);

    // Then
    assert!(stop.status.success());
    assert!(!world.path("").join(NEW).exists());
}
