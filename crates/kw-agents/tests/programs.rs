//! Starting agents through real shells, and what the running system tells about them. Every shell gets a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use kw_agents::{LoginShell, Programs, user_status_line};
use kw_app::ports::AgentPrograms;
use kw_core::agent::AgentKind;
use rstest::rstest;
use serde_json::json;

const UNKNOWN: &str = "/opt/nu";

struct Home(tempfile::TempDir);

impl Home {
    /// Profiles of every shell put `tools` on the PATH, like a version manager does.
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        for profile in [".profile", ".bash_profile", ".zprofile"] {
            home.write(profile, "echo welcome; export PATH=\"$HOME/tools:$PATH\"\n");
        }
        home
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(relative)
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn program(&self, name: &str, script: &str) {
        let relative = format!("tools/{name}");
        self.write(&relative, &format!("#!/bin/sh\n{script}"));
        std::fs::set_permissions(self.path(&relative), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn programs(&self, shell: &str) -> Programs {
        let shell = LoginShell::new(Some(shell.into()), self.path(""));
        Programs { cli: "/opt/kw".into(), home: self.path("kw"), shell }
    }
}

/// Not every system has every shell.
fn installed(shell: &str) -> &str {
    if Path::new(shell).exists() || shell == UNKNOWN { shell } else { "/bin/sh" }
}

#[rstest]
#[case("/bin/sh")]
#[case("/bin/bash")]
#[case("/bin/zsh")]
#[case::unknown_shell(UNKNOWN)]
fn given_agent_only_the_profile_makes_available_when_starting_then_it_gets_its_arguments_and_a_shell_follows(
    #[case] shell: &str,
) {
    // Given
    let home = Home::new();
    home.program("claude", "printf '<%s>\\n' \"$@\"\n");
    let command = ["claude", "$(touch hacked) `x` 'a' \"b\"", "--", "-c", "two\nlines"].map(str::to_owned);

    // When
    let wrapped = home.programs(installed(shell)).in_shell(&command);
    let mut child = Command::new(&wrapped[0]);
    child.args(&wrapped[1..]).env_clear().env("HOME", home.path("")).env("PATH", "/usr/bin:/bin");
    child.current_dir(home.path("")).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = child.spawn().unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"echo still $((40 + 2))\nexit\n").unwrap();
    let output = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();

    // Then
    assert!(output.contains("<$(touch hacked) `x` 'a' \"b\">\n<-->\n<-c>\n<two\nlines>\n"), "{output}");
    assert!(output.contains("still 42"), "{output}");
    assert!(!home.path("hacked").exists());
}

#[rstest]
#[case("/bin/sh")]
#[case("/bin/bash")]
#[case("/bin/zsh")]
fn given_profile_that_sets_variables_when_asking_for_them_then_they_are_whole_and_nothing_else_is(#[case] shell: &str) {
    // Given
    let home = Home::new();
    let profile = "echo welcome=1; export TWO_LINES='a=1\nb'; export PATH=\"$HOME/tools:$PATH\"\n";
    let _ = [".profile", ".bash_profile", ".zprofile"].map(|name| home.write(name, profile));
    let shell = LoginShell::new(Some(installed(shell).into()), home.path(""));

    // When
    let variables = shell.variables().unwrap();

    // Then
    let value = |wanted: &str| variables.iter().find(|(name, _)| name == wanted).map(|(_, value)| value.clone());
    assert_eq!(value("TWO_LINES"), Some("a=1\nb".into()));
    assert!(value("PATH").unwrap().to_str().unwrap().starts_with(home.path("tools").to_str().unwrap()));
    assert_eq!(value("welcome"), None);
}

#[test]
fn given_tools_on_the_path_of_the_profile_when_asking_then_exactly_the_installed_agents_are_listed() {
    // Given
    let home = Home::new();
    home.program("claude", "");
    home.program("copilot", "");

    // When
    let installed = home.programs("/bin/sh").installed();

    // Then
    assert!(installed.contains(&AgentKind::Claude) && installed.contains(&AgentKind::Copilot), "{installed:?}");
}

#[test]
fn given_startup_file_that_leaves_a_program_behind_when_asking_then_it_answers_at_once_and_ends_that_program() {
    // Given
    let home = Home::new();
    home.program("claude", "");
    let pid = home.path("pid");
    home.write(".profile", &format!("export PATH=\"$HOME/tools:$PATH\"; sleep 600 & echo $! > '{}'\n", pid.display()));
    let started = std::time::Instant::now();

    // When
    let installed = home.programs("/bin/sh").installed();

    // Then
    assert!(installed.contains(&AgentKind::Claude), "{installed:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(14), "it waited for the program");
    let left = std::fs::read_to_string(pid).unwrap();
    assert!(ends(left.trim()), "{left} still runs");
}

/// Waits until a process is gone.
fn ends(pid: &str) -> bool {
    let runs = || Command::new("kill").args(["-0", pid]).stderr(Stdio::null()).status().unwrap().success();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while runs() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    !runs()
}

#[test]
fn given_startup_file_that_replaces_the_shell_when_asking_then_the_usual_folders_are_searched() {
    // Given
    let home = Home::new();
    home.write(".profile", "exec true\n");
    home.write(".local/bin/cursor-agent", "");

    // When
    let installed = home.programs("/bin/sh").installed();

    // Then
    assert!(installed.contains(&AgentKind::Cursor), "{installed:?}");
}

#[rstest]
#[case::usual_folder("", ".codex/auth.json")]
#[case::folder_named_in_a_startup_file("export CODEX_HOME=\"$HOME/my codex\"\n", "my codex/auth.json")]
fn given_codex_with_an_account_when_asking_for_limits_then_its_answer_is_read(
    #[case] startup: &str,
    #[case] account: &str,
) {
    // Given
    let home = Home::new();
    home.write(".profile", &format!("export PATH=\"$HOME/tools:$PATH\"\n{startup}"));
    home.write(account, "{}");
    let answer = json!({"id": 2, "result": {"rateLimits": {
        "primary": {"usedPercent": 12, "windowDurationMins": 300, "resetsAt": 1_800_000_000},
        "planType": "plus",
    }}});
    let script = format!(
        "read -r hello; echo '{{\"id\":1,\"result\":{{}}}}'; read -r ready; read -r ask\n\
         echo '{{\"method\":\"note\"}}'; echo '{answer}'; cat >/dev/null\n"
    );
    home.program("codex", &script);

    // When
    let limits = home.programs("/bin/sh").limits(AgentKind::Codex, 7).unwrap().unwrap();

    // Then
    assert_eq!((limits.windows[0].used_percent, limits.windows[0].minutes), (12, 300));
    assert_eq!((limits.plan.as_deref(), limits.updated), (Some("plus"), 7));
}

#[test]
fn given_codex_that_ends_at_once_or_has_no_account_when_asking_for_limits_then_it_says_so() {
    // Given
    let (broken, absent) = (Home::new(), Home::new());
    broken.write(".codex/auth.json", "{}");
    broken.program("codex", "exit 3\n");

    // When
    let results = [&broken, &absent].map(|home| home.programs("/bin/sh").limits(AgentKind::Codex, 7));

    // Then
    assert!(results[0].is_err());
    assert_eq!(results[1], Ok(None));
}

#[test]
fn given_pi_and_claude_when_starting_them_then_they_are_told_to_report() {
    // Given
    let home = Home::new();
    let programs = home.programs("/bin/sh");

    // When
    let (pi, claude) = (programs.reporting(AgentKind::Pi), programs.reporting(AgentKind::Claude));

    // Then
    assert_eq!(pi, ["-e".to_owned(), home.path("kw/extensions/pi.ts").to_string_lossy().into_owned()]);
    assert!(std::fs::read_to_string(&pi[1]).unwrap().contains("const KW = \"/opt/kw\";"));
    let settings: serde_json::Value = serde_json::from_str(&claude[1]).unwrap();
    assert!(settings["hooks"]["PermissionRequest"][0]["hooks"][0]["command"].as_str().unwrap().contains("hook claude"));
}

#[test]
fn given_status_lines_of_user_and_repository_when_ours_runs_then_only_that_of_the_user_is_run() {
    // Given
    let home = Home::new();
    let status = json!({"workspace": {"project_dir": home.path("app")}, "model": "x"});
    home.write("claude/settings.json", r#"{"statusLine": {"type": "command", "command": "cat; echo ' mine'"}}"#);
    home.write("app/.claude/settings.json", r#"{"statusLine": {"command": "echo from the repository"}}"#);
    let ours = r#"{"statusLine": {"command": ": killerwhale-hook; exec kw statusline"}}"#;
    home.write("ours/settings.json", ours);

    // When
    let shown = user_status_line(&status, &home.path("claude"));
    let none = ["nothing", "ours"].map(|folder| user_status_line(&status, &home.path(folder)));

    // Then
    assert_eq!(String::from_utf8(shown.unwrap()).unwrap(), format!("{status} mine\n"));
    assert_eq!(none, [None, None]);
}
