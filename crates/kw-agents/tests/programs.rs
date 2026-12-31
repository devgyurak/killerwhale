//! Starting agents through real shells, and what the running system tells about them. Every shell gets a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

use kw_agents::{LoginShell, Programs, Theirs, user_status_line};
use kw_app::ports::AgentPrograms;
use kw_core::agent::{AgentKind, HookState};
use rstest::rstest;
use serde_json::json;

const UNKNOWN: &str = "/opt/nu";

struct Home(tempfile::TempDir);

/// Linux starts no file that somebody has open to write, and a program that another test starts right now would have this one
/// open until it runs. So another process writes it.
fn write_program(path: &Path, script: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let write = "printf %s \"$1\" > \"$0\" && exec /bin/chmod 755 \"$0\"";
    let written = Command::new("/bin/sh").args(["-c", write]).arg(path).arg(script).status();
    assert!(written.unwrap().success());
}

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

    fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).unwrap()
    }

    fn program(&self, name: &str, script: &str) {
        let relative = format!("tools/{name}");
        write_program(&self.path(&relative), &format!("#!/bin/sh\n{script}"));
    }

    fn programs(&self, shell: &str) -> Programs {
        let shell = LoginShell::new(Some(shell.into()), self.path(""));
        let (home, usual) = (self.path("kw"), self.path(".seiren"));
        Programs { cli: "/opt/kw".into(), home, usual, shell, theirs: Theirs::default() }
    }
}

fn until<T>(mut look: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let found = look();
        if found.is_some() || Instant::now() > end {
            return found;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Not every system has every shell.
fn installed(shell: &str) -> &str {
    if Path::new(shell).exists() || shell == UNKNOWN { shell } else { "/bin/sh" }
}

#[test]
fn given_folder_of_an_agent_set_in_the_profile_when_installing_hooks_then_they_go_there_and_out_again() {
    // Given
    let home = Home::new();
    home.write(".profile", "export CODEX_HOME=\"$HOME/mine\"\n");
    home.write("mine/hooks.json", "{\"kept\": 1}");
    let programs = home.programs("/bin/sh");

    // When
    let installed = programs.set_hooks(AgentKind::Codex, true).unwrap();
    let with = home.read("mine/hooks.json");
    let removed = programs.set_hooks(AgentKind::Codex, false).unwrap();

    // Then
    assert!(installed.file.ends_with("/mine/hooks.json"), "{}", installed.file);
    assert_eq!(installed.state, Ok(HookState::Installed));
    assert!(with.contains("kw") && with.contains("\"kept\": 1"), "{with}");
    assert_eq!((removed.state, home.read("mine/hooks.json").as_str()), (Ok(HookState::Missing), "{\"kept\": 1}"));
    assert!(!home.path(".codex").exists());
}

#[test]
fn given_shell_that_fails_after_its_profile_when_installing_hooks_then_no_file_is_guessed() {
    // Given
    let home = Home::new();
    home.write(".profile", "export CODEX_HOME=\"$HOME/mine\"\nexit 3\n");
    let programs = home.programs("/bin/sh");

    // When
    let told = programs.set_hooks(AgentKind::Codex, true).unwrap();
    let listed = programs.hooks();

    // Then
    assert!(told.state.unwrap_err().contains("run `sr hooks install codex` in a terminal"));
    assert!(listed.iter().all(|hooks| hooks.state.is_err()));
    assert_eq!([".codex", "mine"].map(|folder| home.path(folder).exists()), [false, false]);
}

/// Codex and Gemini are installed. Grok runs.
#[rstest]
#[case::all_that_are_installed(".seiren", true, &["codex", "grok", "gemini"])]
#[case::one_that_runs(".seiren", false, &["grok"])]
#[case::in_a_data_folder_for_a_try("kw", true, &[])]
#[case::in_an_old_one_that_is_not_the_usual_any_more(".killerwhale", true, &[])]
fn given_agents_when_adding_hooks_unasked_then_they_get_them_only_for_the_usual_data_folder(
    #[case] data: &str,
    #[case] with_installed: bool,
    #[case] expected: &[&str],
) {
    // Given
    let home = Home::new();
    // Whoever runs the tests may have folders of their own for these.
    home.write(".profile", "unset XDG_CONFIG_HOME CODEX_HOME GROK_HOME\nexport PATH=\"$HOME/tools:/usr/bin:/bin\"\n");
    ["codex", "gemini"].iter().for_each(|name| home.program(name, "exit 1\n"));
    let programs = Programs { home: home.path(data), ..home.programs("/bin/sh") };

    // When
    let is_done = programs.add_hooks(&[AgentKind::Grok], with_installed);

    // Then
    let hooks = programs.hooks();
    let with: Vec<_> = hooks.iter().filter(|h| h.state == Ok(HookState::Installed)).map(|h| h.kind.id()).collect();
    assert_eq!((is_done, with.as_slice()), (true, expected));
}

#[test]
fn given_settings_in_a_form_we_do_not_touch_when_adding_hooks_unasked_then_the_others_get_them_and_it_is_done() {
    // Given
    let home = Home::new();
    home.write(".profile", "unset CODEX_HOME\n");
    home.write(".gemini/settings.json", "{ // mine\n}");
    let programs = Programs { home: home.path(".seiren"), ..home.programs("/bin/sh") };

    // When
    let is_done = programs.add_hooks(&[AgentKind::Gemini, AgentKind::Codex], false);

    // Then
    assert!(is_done && home.path(".codex/hooks.json").exists());
    assert_eq!(home.read(".gemini/settings.json"), "{ // mine\n}");
}

#[test]
fn given_shell_that_fails_after_its_profile_when_adding_hooks_unasked_then_no_file_is_guessed() {
    // Given
    let home = Home::new();
    home.write(".profile", "export CODEX_HOME=\"$HOME/mine\"\nexit 3\n");
    let programs = Programs { home: home.path(".seiren"), ..home.programs("/bin/sh") };

    // When
    let is_done = programs.add_hooks(&[AgentKind::Codex], false);

    // Then
    assert!(!is_done);
    assert_eq!([".codex", "mine"].map(|folder| home.path(folder).exists()), [false, false]);
}

#[test]
fn given_settings_that_cannot_take_hooks_when_installing_then_the_reason_is_told_and_nothing_changes() {
    // Given
    let home = Home::new();
    home.write(".profile", "export CODEX_HOME=\"$HOME/mine\"\n");
    home.write("mine/hooks.json", "not json");

    // When
    let told = home.programs("/bin/sh").set_hooks(AgentKind::Codex, true);

    // Then
    assert_eq!(told.map(|told| told.state.is_ok()), Some(false));
    assert_eq!(home.read("mine/hooks.json"), "not json");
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
    assert!(value("PATH").unwrap().to_str().unwrap().contains("/tools:"));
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
    home.write(".local/bin/opencode", "");

    // When
    let installed = home.programs("/bin/sh").installed();

    // Then
    assert!(installed.contains(&AgentKind::Opencode), "{installed:?}");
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
    let limits = home.programs("/bin/sh").limits(AgentKind::Codex, 7).unwrap();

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
    assert_eq!(results[1], Err("nobody has signed in".to_owned()));
}

/// Tells its usage like Grok 2, and writes down how it was called.
const GROK: &str = r#"echo "$*" >> "$HOME/calls"
case "$*" in
"usage --help") echo "Usage: grok usage [OPTIONS] [SESSION_ID]"; echo "  --json" ;;
"usage --json") echo '{"status":"ok","plan":"Super","period":"weekly","usedPercent":68.31,"resetsAt":"2026-12-08T01:56:22Z"}' ;;
esac
"#;

#[test]
fn given_grok_when_asking_for_limits_then_its_command_tells_them() {
    // Given
    let home = Home::new();
    home.program("grok", GROK);

    // When
    let limits = home.programs("/bin/sh").limits(AgentKind::Grok, 7).unwrap();

    // Then
    assert_eq!((limits.kind, limits.plan.as_deref()), (AgentKind::Grok, Some("Super")));
    let window = (limits.windows[0].minutes, limits.windows[0].used_percent, limits.windows[0].resets_at);
    assert_eq!(window, (10_080, 68, Some(1_796_694_982_000)));
}

#[test]
fn given_program_that_would_take_usage_for_a_prompt_when_asking_for_limits_then_it_only_shows_its_help() {
    // Given
    let home = Home::new();
    let script = "echo \"$*\" >> \"$HOME/calls\"\necho 'Usage: agent [options] [command] [prompt...]'; echo --json\n";
    home.program("grok", script);

    // When
    let limits = home.programs("/bin/sh").limits(AgentKind::Grok, 7);

    // Then
    assert_eq!(limits, Err("this version does not tell".to_owned()));
    assert_eq!(std::fs::read_to_string(home.path("calls")).unwrap(), "usage --help\n");
}

/// Answers the question about its usage like Claude Code, and writes down what it was started with and asked.
fn claude(response: &serde_json::Value) -> Home {
    let home = Home::new();
    let note = json!({"type": "system", "subtype": "ui_invalidate"});
    let answer = json!({"type": "control_response", "response": response});
    let script = format!(
        "printf '%s|' \"$@\" > \"$HOME/started\"; read -r ask; echo \"$ask\" > \"$HOME/asked\"\n\
         echo '{note}'; echo '{answer}'; cat >> \"$HOME/asked\"; echo done > \"$HOME/ended\"\n"
    );
    home.program("claude", &script);
    home
}

#[rstest]
#[case("/bin/sh")]
#[case("/bin/bash")]
#[case("/bin/zsh")]
fn given_claude_with_a_plan_when_asking_for_limits_then_it_tells_those_of_single_models_without_a_prompt(
    #[case] shell: &str,
) {
    // Given
    // Without `tools` on the PATH the one of whoever runs the tests would be asked.
    let rename = "export PATH=\"$HOME/tools:$PATH\"\nclaude() { echo function > \"$HOME/function\"; }\n";
    let home = claude(&json!({"subtype": "success", "request_id": "usage", "response": {
        "subscription_type": "max", "rate_limits_available": true, "rate_limits": {
            "five_hour": {"utilization": 12, "resets_at": null},
            "model_scoped": [{"display_name": "Fable", "utilization": 72, "resets_at": null}],
        },
    }}));

    [".zshrc", ".bash_profile", ".profile"].iter().for_each(|file| home.write(file, rename));

    // When
    let limits = home.programs(installed(shell)).limits(AgentKind::Claude, 7).unwrap();

    // Then
    let windows: Vec<_> = limits.windows.iter().map(|window| (window.label(), window.used_percent)).collect();
    assert_eq!(windows, [("5h".to_owned(), 12), ("Fable week".to_owned(), 72)]);
    // It had the time to end by itself, and no function of the user ran in its place.
    assert_eq!((home.read("ended").as_str(), home.path("function").exists()), ("done\n", false));
    let asked: serde_json::Value = serde_json::from_str(&home.read("asked")).unwrap();
    let request = json!({"subtype": "get_usage", "skip_behaviors": true});
    assert_eq!(asked, json!({"type": "control_request", "request_id": "usage", "request": request}));
    assert_eq!(
        home.read("started"),
        "-p|--safe-mode|--strict-mcp-config|--no-session-persistence|--tools||--input-format|stream-json|\
         --output-format|stream-json|--verbose|"
    );
}

#[rstest]
#[case::with_a_key(
    json!({"subtype": "success", "request_id": "usage", "response": {"rate_limits_available": false, "rate_limits": null}}),
    "nobody has signed in with a plan"
)]
#[case::that_could_not_find_out(
    json!({"subtype": "success", "request_id": "usage", "response": {"rate_limits_available": true, "rate_limits": null}}),
    "it does not know them now"
)]
#[case::that_does_not_know_the_question(
    json!({"subtype": "error", "request_id": "usage", "error": "Unsupported control request subtype: get_usage"}),
    "this version does not tell"
)]
fn given_claude_without_limits_when_asking_for_them_then_it_says_why(
    #[case] response: serde_json::Value,
    #[case] expected: &str,
) {
    // Given
    let home = claude(&response);

    // When
    let limits = home.programs("/bin/sh").limits(AgentKind::Claude, 7);

    // Then
    assert_eq!(limits, Err(expected.to_owned()));
}

#[test]
fn given_claude_that_does_not_know_an_option_when_asking_for_limits_then_nobody_waits_for_it() {
    // Given
    let home = Home::new();
    home.program("claude", "echo \"error: unknown option '--safe-mode'\" >&2; exit 1\n");

    // When
    let limits = home.programs("/bin/sh").limits(AgentKind::Claude, 7);

    // Then
    assert_eq!(limits, Err("it did not answer".to_owned()));
}

fn opencode(version: &str) -> Home {
    let home = Home::new();
    let answer = json!({"data": {"go": {
        "rolling": {"percent": 20, "limited": false, "resetsAt": 1_800_000_000_000_u64},
        "monthly": {"percent": 55.6, "limited": false, "resetsAt": 1_801_000_000_000_u64},
    }, "budgets": []}});
    home.program("opencode", &format!("case \"$1\" in --version) echo {version} ;; api) echo '{answer}' ;; esac\n"));
    home
}

#[test]
fn given_opencode_with_its_own_plan_when_asking_for_limits_then_only_a_new_version_tells() {
    // Given
    let (old, new) = (opencode("2.0.25"), opencode("2.6.7"));

    // When
    let results = [&old, &new].map(|home| home.programs("/bin/sh").limits(AgentKind::Opencode, 7));

    // Then
    assert_eq!(results[0], Err("it tells since version 2.2".to_owned()));
    let windows = &results[1].as_ref().unwrap().windows;
    let windows: Vec<_> = windows.iter().map(|window| (window.label(), window.used_percent)).collect();
    assert_eq!(windows, [("5h".to_owned(), 20), ("month".to_owned(), 56)]);
}

#[test]
fn given_copilot_when_asking_for_limits_then_it_gets_whole_messages_and_the_right_answer_is_read() {
    // Given
    let home = Home::new();
    let answer = json!({"jsonrpc": "2.0", "id": 2, "result": {"quotaSnapshots": {
        "chat": {"isUnlimitedEntitlement": true, "remainingPercentage": 0},
        "premium_interactions": {"isUnlimitedEntitlement": false, "remainingPercentage": 30.0, "resetDate": "2027-01-01"},
    }}})
    .to_string();
    let refusal = r#"{"id":1,"error":{"message":"unknown"}}"#;
    let asked = |id: u32, method: &str| json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {}}).to_string();
    let questions = [asked(1, "connect"), asked(2, "account.getQuota")];
    let questions = questions.map(|question| format!("Content-Length: {}\r\n\r\n{question}", question.len())).concat();
    let script = format!(
        "[ \"$*\" = '--headless --no-auto-update --stdio' ] || exit 1\n\
         head -c {} > \"$HOME/heard\"\n\
         printf 'Content-Length: {}\\r\\n\\r\\n%s' '{refusal}'\nprintf 'Content-Length: {}\\r\\n\\r\\n%s' '{answer}'\n\
         cat > /dev/null\n",
        questions.len(),
        refusal.len(),
        answer.len()
    );
    home.program("copilot", &script);

    // When
    let limits = home.programs("/bin/sh").limits(AgentKind::Copilot, 7).unwrap();

    // Then
    let windows: Vec<_> = limits.windows.iter().map(|window| (window.label(), window.used_percent)).collect();
    assert_eq!(windows, [("month".to_owned(), 70)]);
    assert_eq!(std::fs::read_to_string(home.path("heard")).unwrap(), questions);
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
    let ours = r#"{"statusLine": {"command": ": killerwhale-hook; exec sr statusline"}}"#;
    home.write("ours/settings.json", ours);

    // When
    let shown = user_status_line(&status, &home.path("claude"));
    let none = ["nothing", "ours"].map(|folder| user_status_line(&status, &home.path(folder)));

    // Then
    assert_eq!(String::from_utf8(shown.unwrap()).unwrap(), format!("{status} mine\n"));
    assert_eq!(none, [None, None]);
}

#[test]
fn given_note_about_a_conversation_where_only_the_profile_says_when_looking_then_it_is_found_without_waiting() {
    // Given
    let home = Home::new();
    home.write(
        ".profile",
        "export CLAUDE_CONFIG_DIR=\"$HOME/other\"\nuntil [ -e \"$HOME/go\" ]; do sleep 0.05; done\n",
    );
    home.write("other/projects/web/talk-1.jsonl", "{}\n");
    home.write("other/sessions/7.json", r#"{"pid": 7, "sessionId": "talk-1"}"#);
    let programs = home.programs("/bin/sh");
    let found = || programs.conversation(AgentKind::Claude, 7, UNIX_EPOCH, None);

    // When
    let at_once = found();
    home.write("go", "");
    let later = until(found);

    // Then
    assert_eq!((at_once, later.as_deref()), (None, Some("talk-1")));
}

#[test]
fn given_conversation_in_a_folder_only_the_profile_names_when_reading_it_often_then_the_shell_is_asked_once() {
    // Given
    let home = Home::new();
    home.write(".profile", "echo asked >> \"$HOME/asked.txt\"\nexport CLAUDE_CONFIG_DIR=\"$HOME/other\"\n");
    let programs = home.programs("/bin/sh");
    let state = |id: &str| programs.transcript_state(AgentKind::Claude, id);

    // When
    let missing = [state("talk-1"), state("talk-1")];
    home.write("other/projects/web/talk-1.jsonl", "{}\n");
    let short = state("talk-1");
    home.write("other/projects/web/talk-1/subagents/workflows/run/agent-1.jsonl", "{}\n");
    let long = state("talk-1");

    // Then
    assert_eq!((missing, home.read("asked.txt").as_str()), ([None, None], "asked\n"));
    assert!(short.is_some() && long.is_some() && short != long);
}

#[rstest]
#[case::held_there(".claude/projects/{old}/talk-1.jsonl", "w", None)]
#[case::folder_was_moved(".claude/projects/{old}/talk-1.jsonl", "moved", Some(".claude/projects/{old}/talk-1.jsonl"))]
#[case::nothing_written(".claude/projects/{old}/talk-2.jsonl", "moved", None)]
fn given_conversation_of_claude_when_it_goes_on_in_a_folder_then_it_is_named_so_that_it_is_found_from_there(
    #[case] written: &str,
    #[case] dir: &str,
    #[case] expected: Option<&str>,
) {
    // Given
    let home = Home::new();
    let old = home.path("w").to_str().unwrap().replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    home.write(&written.replace("{old}", &old), "{}\n");
    home.write("w/main.ts", "");
    home.write("moved/main.ts", "");

    // When
    let named = home.programs("/bin/sh").resuming(AgentKind::Claude, "talk-1", &home.path(dir));

    // Then
    let file = expected.map(|file| home.path(&file.replace("{old}", &old)).to_str().unwrap().to_owned());
    assert_eq!(named, file.unwrap_or("talk-1".into()));
}

#[test]
fn given_conversation_that_went_on_elsewhere_later_when_going_on_in_its_first_folder_then_the_newest_file_is_named() {
    // Given
    let home = Home::new();
    let first = home.path("w").to_str().unwrap().replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let (old, new) = (format!(".claude/projects/{first}/talk-1.jsonl"), ".claude/projects/-elsewhere/talk-1.jsonl");
    home.write("w/main.ts", "");
    home.write(&old, "{}\n");
    home.write(new, "{}\n{}\n");
    let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3_600);
    std::fs::File::options().write(true).open(home.path(&old)).unwrap().set_modified(an_hour_ago).unwrap();

    // When
    let named = home.programs("/bin/sh").resuming(AgentKind::Claude, "talk-1", &home.path("w"));

    // Then
    assert_eq!(named, home.path(new).to_str().unwrap());
}

#[test]
fn given_conversation_with_two_files_when_the_one_of_this_folder_is_the_newest_then_that_file_is_named() {
    // Given
    let home = Home::new();
    let own = home.path("w").to_str().unwrap().replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let (old, new) = (".claude/projects/-before/talk-1.jsonl", format!(".claude/projects/{own}/talk-1.jsonl"));
    home.write("w/main.ts", "");
    home.write(old, "{}\n");
    home.write(&new, "{}\n{}\n");
    let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3_600);
    std::fs::File::options().write(true).open(home.path(old)).unwrap().set_modified(an_hour_ago).unwrap();

    // When
    let named = home.programs("/bin/sh").resuming(AgentKind::Claude, "talk-1", &home.path("w"));

    // Then
    assert_eq!(named, home.path(&new).to_str().unwrap());
}

#[test]
fn given_login_shell_with_its_own_folder_for_claude_when_going_on_then_a_copy_in_the_usual_one_does_not_count() {
    // Given
    let home = Home::new();
    home.write(".profile", "export CLAUDE_CONFIG_DIR=\"$HOME/work\"\n");
    home.write("w/main.ts", "");
    home.write("work/projects/-before/talk-1.jsonl", "{}\n");
    home.write(".claude/projects/-before/talk-1.jsonl", "{}\n{}\n");

    // When
    let named = home.programs("/bin/sh").resuming(AgentKind::Claude, "talk-1", &home.path("w"));

    // Then
    assert_eq!(std::path::Path::new(&named), home.path("work/projects/-before/talk-1.jsonl"));
}

#[test]
fn given_conversation_that_went_on_in_another_folder_when_reading_it_then_the_newest_file_is_read() {
    // Given
    let home = Home::new();
    let line = |text: &str| format!(r#"{{"type":"user","message":{{"content":"{text}"}}}}"#) + "\n";
    let write = |folder: &str, text: &str, age: u64| {
        let file = format!(".claude/projects/{folder}/talk-1.jsonl");
        home.write(&file, &line(text));
        let written = std::time::SystemTime::now() - Duration::from_secs(age);
        std::fs::File::open(home.path(&file)).unwrap().set_modified(written).unwrap();
    };
    write("a", "old", 60);
    write("b", "new", 0);
    write("c", "older", 120);

    // When
    let mut records = Vec::new();
    let found =
        home.programs("/bin/sh").transcript(AgentKind::Claude, "talk-1", false, &mut |record| records.push(record));

    // Then
    let told = format!("{records:?}");
    assert!(found.unwrap() && told.contains("new") && !told.contains("old"), "{told}");
}

#[test]
fn given_subagents_that_worked_before_the_conversation_went_on_elsewhere_when_reading_it_then_they_count() {
    // Given
    let home = Home::new();
    let line = |text: &str| format!(r#"{{"type":"user","message":{{"content":"{text}"}}}}"#) + "\n";
    home.write(".claude/projects/a/talk-1/subagents/agent-1.jsonl", &line("by a subagent"));
    home.write(".claude/projects/a/talk-1.jsonl", &line("before"));
    home.write(".claude/projects/b/talk-1.jsonl", &line("after"));
    let old = std::fs::File::open(home.path(".claude/projects/a/talk-1.jsonl")).unwrap();
    old.set_modified(std::time::SystemTime::now() - Duration::from_secs(60)).unwrap();

    // When
    let mut records = Vec::new();
    let found =
        home.programs("/bin/sh").transcript(AgentKind::Claude, "talk-1", true, &mut |record| records.push(record));

    // Then
    let told = format!("{records:?}");
    assert!(found.unwrap() && told.contains("after") && told.contains("by a subagent"), "{told}");
}
