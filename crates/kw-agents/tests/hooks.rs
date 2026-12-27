//! Changes to the configuration files of the agents, in a temporary home.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use kw_agents::{Hooks, were_added};
use kw_core::agent::{AgentKind, HookState};
use rstest::rstest;
use serde_json::{Value, json};

const SETTINGS: &str = r#"{
  "model": "opus",
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "say done"
          }
        ]
      }
    ]
  },
  "alpha": true
}
"#;

/// Linux starts no file that somebody has open to write, and a program that another test starts right now would have this one
/// open until it runs. So another process writes it.
fn write_program(path: &Path, script: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let write = "printf %s \"$1\" > \"$0\" && exec /bin/chmod 755 \"$0\"";
    let written = Command::new("/bin/sh").args(["-c", write]).arg(path).arg(script).status();
    assert!(written.unwrap().success());
}

struct Setup {
    dir: tempfile::TempDir,
    hooks: Hooks,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let hooks = Hooks::of(|_| None, home, &home.join("it's here/kw"), &home.join("kw"));
    Setup { dir, hooks }
}

impl Setup {
    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    /// Something in the place of `kw`, where the hooks look for it.
    fn program(&self, script: &str) {
        write_program(&self.path("it's here/kw"), script);
    }

    fn write(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// Exit code and output of a hook command that gets an event.
fn run(command: &str) -> (Option<i32>, String) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", command])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // More than a pipe holds, so it only succeeds when somebody reads it.
    child.stdin.take().unwrap().write_all(&vec![b' '; 1 << 20]).unwrap();
    let output = child.wait_with_output().unwrap();
    (output.status.code(), String::from_utf8(output.stdout).unwrap())
}

#[rstest]
#[case::codex(AgentKind::Codex, "CODEX_HOME", "/mine/codex", "/mine/codex/hooks.json")]
#[case::usual(AgentKind::Codex, "CODEX_HOME", "", "/home/.codex/hooks.json")]
#[case::pi_with_a_home(AgentKind::Pi, "PI_CODING_AGENT_DIR", "~/pi", "/home/pi/extensions/killerwhale.ts")]
#[case::config(AgentKind::Opencode, "XDG_CONFIG_HOME", "/mine", "/mine/opencode/plugins/killerwhale/tui.js")]
#[case::own(AgentKind::Opencode, "OPENCODE_CONFIG_DIR", "/mine", "/mine/plugins/killerwhale/tui.js")]
fn given_folder_that_the_user_has_set_when_looking_for_the_file_then_it_is_there(
    #[case] kind: AgentKind,
    #[case] name: &str,
    #[case] folder: &str,
    #[case] expected: &str,
) {
    // Given
    let variable = |wanted: &str| (wanted == name).then(|| folder.into());

    // When
    let hooks = Hooks::of(variable, Path::new("/home"), Path::new("/kw"), Path::new("/data"));

    // Then
    assert_eq!(hooks.told(kind).map(|told| told.file), Some(expected.to_owned()));
}

#[test]
fn given_settings_of_the_user_when_installing_and_removing_then_everything_else_is_untouched() {
    // Given
    let s = setup();
    let path = s.write(".claude/settings.json", SETTINGS);

    // When
    s.hooks.set(AgentKind::Claude, true).unwrap();
    let installed = read(&path);
    s.hooks.set(AgentKind::Claude, false).unwrap();

    // Then
    let value: Value = serde_json::from_str(&installed).unwrap();
    assert_eq!(value["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
    assert_eq!(value["hooks"]["Stop"].as_array().unwrap().len(), 2);
    assert!(installed.find("\"model\"") < installed.find("\"alpha\""), "{installed}");
    assert_eq!(read(&path), SETTINGS);
}

#[rstest]
#[case(AgentKind::Claude)]
#[case(AgentKind::Codex)]
#[case(AgentKind::Grok)]
#[case(AgentKind::Pi)]
#[case(AgentKind::Gemini)]
#[case(AgentKind::Copilot)]
#[case(AgentKind::Opencode)]
fn given_agent_without_configuration_when_installing_twice_and_removing_then_no_file_is_left(#[case] kind: AgentKind) {
    // Given
    let s = setup();

    // When
    let path = s.hooks.set(kind, true).unwrap();
    let first = read(&path);
    s.hooks.set(kind, true).unwrap();
    let second = read(&path);
    let state = s.hooks.state(kind).unwrap();
    s.hooks.set(kind, false).unwrap();

    // Then
    assert_eq!((first, state), (second, HookState::Installed));
    assert!(!path.exists());
    assert_eq!(s.hooks.state(kind).unwrap(), HookState::Missing);
}

#[rstest]
#[case::comment("{ // mine\n}")]
#[case::other_shape(r#"{"hooks": ["mine"]}"#)]
#[case::other_event_shape(r#"{"hooks": {"Stop": "mine"}}"#)]
#[case::list("[]")]
fn given_file_in_an_unexpected_form_when_installing_then_it_is_not_changed(#[case] content: &str) {
    // Given
    let s = setup();
    let path = s.write(".claude/settings.json", content);

    // When
    let result = s.hooks.set(AgentKind::Claude, true);

    // Then
    assert!(result.is_err());
    assert_eq!(read(&path), content);
}

#[test]
fn given_settings_behind_a_link_when_installing_then_the_link_and_the_mode_stay() {
    // Given
    let s = setup();
    let real = s.write("dotfiles/claude.json", SETTINGS);
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
    std::fs::create_dir_all(s.path(".claude")).unwrap();
    let link = s.path(".claude/settings.json");
    symlink(&real, &link).unwrap();

    // When
    s.hooks.set(AgentKind::Claude, true).unwrap();

    // Then
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert!(read(&real).contains("killerwhale-hook"));
    assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o640);
    let kept = std::fs::read_dir(s.path("kw/backups")).unwrap().map(|entry| entry.unwrap().path());
    assert!(kept.into_iter().any(|file| read(&file) == SETTINGS));
}

/// As with `CLAUDE_CONFIG_DIR`, which some set to have several accounts.
#[test]
fn given_two_folders_of_an_agent_when_removing_from_both_then_each_gets_its_own_settings_back() {
    // Given
    let s = setup();
    let other = Hooks { claude: s.path("work"), ..s.hooks.clone() };
    let files = [s.write(".claude/settings.json", SETTINGS), s.write("work/settings.json", "{\"model\":   \"opus\"}")];
    let before = [read(&files[0]), read(&files[1])];
    s.hooks.set(AgentKind::Claude, true).unwrap();
    other.set(AgentKind::Claude, true).unwrap();

    // When
    s.hooks.set(AgentKind::Claude, false).unwrap();
    other.set(AgentKind::Claude, false).unwrap();

    // Then
    assert_eq!([read(&files[0]), read(&files[1])], before);
}

#[rstest]
#[case(AgentKind::Grok, "dotfiles/kw.json")]
#[case(AgentKind::Pi, "dotfiles/kw.ts")]
#[case(AgentKind::Copilot, "dotfiles/copilot.json")]
#[case(AgentKind::Opencode, "dotfiles/tui.js")]
fn given_own_file_behind_a_link_when_removing_then_the_link_stays_and_the_file_does_nothing(
    #[case] kind: AgentKind,
    #[case] place: &str,
) {
    // Given
    let s = setup();
    let link = s.hooks.set(kind, true).unwrap();
    let real = s.write(place, &read(&link));
    std::fs::remove_file(&link).unwrap();
    symlink(&real, &link).unwrap();

    // When
    s.hooks.set(kind, false).unwrap();
    let removed =
        (s.hooks.state(kind).unwrap(), read(&real).contains("spawn") || read(&real).contains("killerwhale-hook"));
    s.hooks.set(kind, true).unwrap();

    // Then
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert_eq!(removed, (HookState::Missing, false));
    assert_eq!(s.hooks.state(kind).unwrap(), HookState::Installed);
}

#[test]
fn given_codex_when_installing_then_hooks_have_its_time_limits_and_no_matcher() {
    // Given
    let s = setup();

    // When
    let path = s.hooks.set(AgentKind::Codex, true).unwrap();

    // Then
    let value: Value = serde_json::from_str(&read(&path)).unwrap();
    let timeout = |event: &str| value["hooks"][event][0]["hooks"][0]["timeout"].as_u64();
    assert_eq!((timeout("Interrupt"), timeout("Stop")), (Some(3), Some(10)));
    // Codex makes the matcher a part of what the user trusts. Orca sets none either.
    assert_eq!(value["hooks"]["PreToolUse"][0].get("matcher"), None);
}

#[test]
fn given_hooks_of_a_program_that_moved_when_installing_again_then_they_are_replaced() {
    // Given
    let mut s = setup();
    let path = s.write(".claude/settings.json", SETTINGS);
    s.hooks.set(AgentKind::Claude, true).unwrap();
    s.hooks.cli = "/new/place/kw".into();
    let before = s.hooks.state(AgentKind::Claude).unwrap();

    // When
    s.hooks.set(AgentKind::Claude, true).unwrap();

    // Then
    assert_eq!((before, s.hooks.state(AgentKind::Claude).unwrap()), (HookState::Outdated, HookState::Installed));
    assert!(!read(&path).contains("s here/kw"));
}

#[test]
fn given_installed_hook_when_the_agent_runs_it_then_it_works_with_and_without_killerwhale() {
    // Given
    let s = setup();
    let path = s.hooks.set(AgentKind::Codex, true).unwrap();
    let settings: Value = serde_json::from_str(&read(&path)).unwrap();
    let command = settings["hooks"]["Stop"][0]["hooks"][0]["command"].as_str().unwrap();

    // When
    let without = run(command);
    s.program("#!/bin/sh\necho called \"$@\"\n/bin/cat >/dev/null\n");
    let with = run(command);

    // Then
    assert_eq!(without, (Some(0), String::new()));
    assert_eq!(with, (Some(0), "called hook codex\n".into()));
}

/// The way somebody who writes by hand formats it, with numbers a computer would change.
const BY_HAND: &str = "{ \"big\": 12345678901234567890123, \"small\": 1e2,\n\t\"hooks\": {\"PreToolUse\": []} }";

#[rstest]
#[case::by_hand(BY_HAND)]
#[case::empty_object("{}")]
#[case::empty_file("")]
fn given_settings_nobody_touched_since_when_removing_then_the_file_is_the_same_to_the_letter(#[case] content: &str) {
    // Given
    let mut s = setup();
    let path = s.write(".claude/settings.json", content);
    s.hooks.set(AgentKind::Claude, true).unwrap();
    s.hooks.cli = "/new/place/kw".into();
    s.hooks.set(AgentKind::Claude, true).unwrap();

    // When
    s.hooks.set(AgentKind::Claude, false).unwrap();

    // Then
    assert_eq!(read(&path), content);
}

#[test]
fn given_settings_changed_after_the_installation_when_removing_then_the_changes_stay() {
    // Given
    let s = setup();
    let path = s.write(".claude/settings.json", BY_HAND);
    s.hooks.set(AgentKind::Claude, true).unwrap();
    std::fs::write(&path, read(&path).replace("1e2", "3e2")).unwrap();

    // When
    s.hooks.set(AgentKind::Claude, false).unwrap();

    // Then
    assert_eq!(read(&path), "{\n  \"big\": 12345678901234567890123,\n  \"small\": 3e2\n}\n");
}

#[test]
fn given_link_to_empty_settings_when_installing_and_removing_then_link_and_file_stay() {
    // Given
    let s = setup();
    let real = s.write("dotfiles/claude.json", "{}");
    std::fs::create_dir_all(s.path(".claude")).unwrap();
    let link = s.path(".claude/settings.json");
    symlink(&real, &link).unwrap();
    s.hooks.set(AgentKind::Claude, true).unwrap();
    std::fs::write(&real, read(&real) + "\n").unwrap();

    // When
    s.hooks.set(AgentKind::Claude, false).unwrap();

    // Then
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert_eq!(read(&real), "{}\n");
}

#[rstest]
#[case(AgentKind::Pi, ".pi/agent/extensions/killerwhale.ts", "export default () => {};\n")]
#[case(AgentKind::Opencode, ".config/opencode/plugins/killerwhale/tui.js", "export default {};\n")]
fn given_file_of_somebody_else_when_installing_and_removing_then_it_is_left_alone(
    #[case] kind: AgentKind,
    #[case] place: &str,
    #[case] content: &str,
) {
    // Given
    let s = setup();
    let path = s.write(place, content);

    // When
    let installed = s.hooks.set(kind, true);
    let removed = s.hooks.set(kind, false);

    // Then
    assert!(installed.is_err() && removed.is_ok());
    assert_eq!(s.hooks.state(kind).unwrap(), HookState::Missing);
    assert_eq!(read(&path), content);
}

/// In its own file as well as in one of the user behind a link.
#[rstest]
#[case::own_file(false)]
#[case::linked(true)]
fn given_hook_of_the_user_beside_ours_in_the_file_of_copilot_when_changing_ours_then_it_stays(#[case] is_linked: bool) {
    // Given
    let mut s = setup();
    let path = s.hooks.set(AgentKind::Copilot, true).unwrap();
    let mut settings: Value = serde_json::from_str(&read(&path)).unwrap();
    let mine = serde_json::json!({"type": "command", "bash": "say done"});
    settings["hooks"]["Stop"].as_array_mut().unwrap().push(mine.clone());
    std::fs::write(&path, settings.to_string()).unwrap();
    is_linked.then(|| {
        let real = s.write("dotfiles/copilot.json", &read(&path));
        std::fs::remove_file(&path).unwrap();
        symlink(real, &path).unwrap();
    });
    s.hooks.cli = "/new/place/kw".into();

    // When
    s.hooks.set(AgentKind::Copilot, true).unwrap();
    let installed: Value = serde_json::from_str(&read(&path)).unwrap();
    s.hooks.set(AgentKind::Copilot, false).unwrap();
    let removed: Value = serde_json::from_str(&read(&path)).unwrap();

    // Then
    let stop = installed["hooks"]["Stop"].as_array().unwrap();
    assert!(stop.len() == 2 && stop.contains(&mine) && !installed.to_string().contains("s here/kw"), "{installed}");
    assert_eq!(removed, serde_json::json!({"version": 1, "hooks": {"Stop": [mine]}}));
}

/// Copilot takes a hook that fails for a refusal of the tool.
#[rstest]
#[case::fails("#!/bin/sh\nexit 1\n")]
#[case::refuses("#!/bin/sh\necho no; echo no >&2; exit 2\n")]
#[case::half_written("\u{7f}ELF")]
#[case::killed("#!/bin/sh\nkill -9 $$\n")]
fn given_killerwhale_that_cannot_run_when_copilot_runs_a_hook_then_it_gets_the_same_answer(#[case] program: &str) {
    // Given
    let s = setup();
    let path = s.hooks.set(AgentKind::Copilot, true).unwrap();
    let settings: Value = serde_json::from_str(&read(&path)).unwrap();
    let command = settings["hooks"]["PreToolUse"][0]["bash"].as_str().unwrap();
    s.program(program);

    // When
    let answer = run(command);

    // Then
    assert_eq!(answer, (Some(0), "{}\n".into()));
}

#[test]
fn given_copilot_when_it_runs_a_hook_then_it_gets_an_answer_and_the_event_is_named() {
    // Given
    let s = setup();
    let path = s.hooks.set(AgentKind::Copilot, true).unwrap();
    let settings: Value = serde_json::from_str(&read(&path)).unwrap();
    let command = settings["hooks"]["subagentStart"][0]["bash"].as_str().unwrap();

    // When
    let without = run(command);
    let program = "#!/bin/sh\necho \"$@\" >\"$0.log\"\n/bin/cat >/dev/null\n";
    s.program(program);
    let with = run(command);

    // Then
    assert_eq!(settings["version"], 1);
    assert_eq!([without, with], [(Some(0), "{}\n".into()), (Some(0), "{}\n".into())]);
    // The agent is what has started the shell.
    let agent = std::process::id();
    assert_eq!(read(&s.path("it's here/kw.log")), format!("hook copilot subagentStart {agent}\n"));
}

#[rstest]
#[case::only_ours(false)]
#[case::with_a_file_of_the_user(true)]
fn given_plugin_of_opencode_when_removing_then_its_folder_goes_unless_somebody_uses_it(#[case] is_used: bool) {
    // Given
    let s = setup();
    let path = s.hooks.set(AgentKind::Opencode, true).unwrap();
    let folder = path.parent().unwrap();
    is_used.then(|| std::fs::write(folder.join("notes.md"), "mine").unwrap());

    // When
    s.hooks.set(AgentKind::Opencode, false).unwrap();

    // Then
    assert_eq!((path.exists(), folder.exists()), (false, is_used));
}

#[test]
fn given_grok_when_installing_then_it_also_tells_about_subagents() {
    // Given
    let s = setup();

    // When
    let path = s.hooks.set(AgentKind::Grok, true).unwrap();

    // Then
    let value: Value = serde_json::from_str(&read(&path)).unwrap();
    let command =
        |event: &str| value["hooks"][event][0]["hooks"][0]["command"].as_str().map(|c| c.contains("hook grok"));
    assert_eq!((command("SubagentStart"), command("SubagentStop")), (Some(true), Some(true)));
}

/// What an agent without hooks went through before they are added unasked.
#[rstest]
#[case::nothing(&[], true, HookState::Installed)]
#[case::never_had_any_and_wants_none(&[false], false, HookState::Missing)]
#[case::the_user_took_them_out(&[true, false], false, HookState::Missing)]
#[case::the_user_wants_them_again(&[true, false, true], false, HookState::Installed)]
fn given_choice_of_the_user_when_adding_hooks_unasked_then_what_they_took_out_stays_out(
    #[case] choices: &[bool],
    #[case] is_added: bool,
    #[case] expected: HookState,
) {
    // Given
    let s = setup();
    s.write(".claude/settings.json", SETTINGS);
    choices.iter().for_each(|installed| drop(s.hooks.set(AgentKind::Claude, *installed).unwrap()));

    // When
    let added = s.hooks.add(AgentKind::Claude).unwrap();

    // Then
    assert_eq!((added, s.hooks.state(AgentKind::Claude).unwrap()), (is_added, expected));
}

#[test]
fn given_hooks_that_were_added_when_withdrawing_them_then_the_file_is_as_it_was_and_they_may_be_added_again() {
    // Given
    let s = setup();
    let path = s.write(".claude/settings.json", SETTINGS);
    s.hooks.add(AgentKind::Claude).unwrap();

    // When
    s.hooks.withdraw(AgentKind::Claude).unwrap();

    // Then
    assert_eq!(read(&path), SETTINGS);
    assert!(s.hooks.add(AgentKind::Claude).unwrap());
}

/// Also when they had been added before.
#[rstest]
#[case::never_added(false)]
#[case::added_before(true)]
fn given_hooks_the_user_has_installed_when_withdrawing_more_than_once_then_they_stay(#[case] is_added: bool) {
    // Given
    let s = setup();
    is_added.then(|| s.hooks.add(AgentKind::Codex).unwrap());
    s.hooks.set(AgentKind::Codex, true).unwrap();

    // When
    s.hooks.withdraw(AgentKind::Codex).unwrap();
    s.hooks.withdraw(AgentKind::Codex).unwrap();

    // Then
    assert_eq!(s.hooks.state(AgentKind::Codex).unwrap(), HookState::Installed);
}

#[test]
fn given_hooks_the_user_took_out_again_when_they_are_withdrawn_and_added_then_they_stay_out() {
    // Given
    let s = setup();
    s.hooks.set(AgentKind::Codex, true).unwrap();
    s.hooks.set(AgentKind::Codex, false).unwrap();
    s.hooks.withdraw(AgentKind::Codex).unwrap();

    // When
    let added = s.hooks.add(AgentKind::Codex).unwrap();

    // Then
    assert_eq!((added, s.hooks.state(AgentKind::Codex).unwrap()), (false, HookState::Missing));
}

#[test]
fn given_hooks_somebody_took_out_by_hand_when_the_others_are_withdrawn_and_added_again_then_these_stay_out() {
    // Given
    let s = setup();
    let path = s.write(".claude/settings.json", SETTINGS);
    s.hooks.add(AgentKind::Claude).unwrap();
    s.write(".claude/settings.json", SETTINGS);
    s.hooks.withdraw(AgentKind::Claude).unwrap();

    // When
    let added = s.hooks.add(AgentKind::Claude).unwrap();

    // Then
    assert_eq!((added, read(&path).as_str()), (false, SETTINGS));
}

/// What was done with hooks that a new daemon may find.
#[rstest]
#[case::nothing(|_: &Hooks| (), false)]
#[case::added(|hooks: &Hooks| assert!(hooks.add(AgentKind::Codex).unwrap()), true)]
#[case::installed_by_the_user(|hooks: &Hooks| drop(hooks.set(AgentKind::Codex, true).unwrap()), false)]
#[case::added_and_withdrawn(|hooks: &Hooks| { hooks.add(AgentKind::Codex).unwrap(); hooks.withdraw(AgentKind::Codex).unwrap(); }, false)]
fn given_data_folder_when_asking_whether_hooks_were_added_then_only_those_without_the_user_count(
    #[case] past: fn(&Hooks),
    #[case] expected: bool,
) {
    // Given
    let s = setup();
    past(&s.hooks);

    // When
    let is_told = were_added(&s.path("kw"));

    // Then
    assert_eq!(is_told, expected);
}

#[test]
fn given_hooks_somebody_took_out_by_hand_when_adding_them_unasked_then_they_stay_out() {
    // Given
    let s = setup();
    let path = s.write(".claude/settings.json", SETTINGS);
    s.hooks.add(AgentKind::Claude).unwrap();
    s.write(".claude/settings.json", SETTINGS);

    // When
    let added = s.hooks.add(AgentKind::Claude).unwrap();

    // Then
    assert_eq!((added, read(&path).as_str()), (false, SETTINGS));
}

#[rstest]
#[case::kept(None, true)]
#[case::taken_out(Some(false), false)]
fn given_killerwhale_that_moved_when_adding_hooks_unasked_then_only_those_that_are_there_are_brought_up_to_date(
    #[case] choice: Option<bool>,
    #[case] expected: bool,
) {
    // Given
    let mut s = setup();
    let path = s.write(".claude/settings.json", SETTINGS);
    s.hooks.add(AgentKind::Claude).unwrap();
    choice.iter().for_each(|installed| drop(s.hooks.set(AgentKind::Claude, *installed).unwrap()));
    s.hooks.cli = "/new/place/kw".into();

    // When
    s.hooks.add(AgentKind::Claude).unwrap();

    // Then
    assert_eq!(read(&path).contains("/new/place/kw"), expected);
}

#[test]
fn given_settings_that_could_not_be_written_when_adding_hooks_again_then_they_are_added() {
    // Given
    let s = setup();
    let path = s.write(".claude/settings.json", SETTINGS);
    let folder = path.parent().unwrap();
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let failed = s.hooks.add(AgentKind::Claude);
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();

    // When
    let added = s.hooks.add(AgentKind::Claude).unwrap();

    // Then
    assert!(failed.is_err() && added, "{failed:?}");
}

/// What somebody does to a file with our entries before killerwhale moves.
#[rstest]
#[case::nothing(|_: &mut Value| {}, true)]
#[case::other_settings(|all: &mut Value| all["model"] = "haiku".into(), true)]
#[case::another_hook_after_ours(|all: &mut Value| all["hooks"]["Stop"].as_array_mut().unwrap().push(json!({"hooks": []})), true)]
#[case::an_event_taken_out(|all: &mut Value| drop(all["hooks"].as_object_mut().unwrap().remove("PreToolUse")), false)]
#[case::another_time_limit(|all: &mut Value| all["hooks"]["PreToolUse"][0]["hooks"][0]["timeout"] = 60.into(), false)]
fn given_settings_somebody_changed_when_killerwhale_moved_then_only_entries_as_we_wrote_them_are_brought_up_to_date(
    #[case] change: fn(&mut Value),
    #[case] expected: bool,
) {
    // Given
    let mut s = setup();
    let path = s.write(".claude/settings.json", SETTINGS);
    s.hooks.add(AgentKind::Claude).unwrap();
    let mut value: Value = serde_json::from_str(&read(&path)).unwrap();
    change(&mut value);
    s.write(".claude/settings.json", &value.to_string());
    let at_home = s.hooks.add(AgentKind::Claude).unwrap();
    s.hooks.cli = "/new/place/kw".into();

    // When
    let added = s.hooks.add(AgentKind::Claude).unwrap();

    // Then
    assert_eq!((at_home, added, read(&path).contains("/new/place/kw")), (false, expected, expected));
}

#[test]
fn given_hooks_nobody_wants_when_the_file_becomes_a_link_then_they_stay_out() {
    // Given
    let s = setup();
    s.hooks.set(AgentKind::Codex, false).unwrap();
    let real = s.write("dotfiles/hooks.json", "{}");
    std::fs::create_dir_all(s.path(".codex")).unwrap();
    symlink(&real, s.path(".codex/hooks.json")).unwrap();

    // When
    let added = s.hooks.add(AgentKind::Codex).unwrap();

    // Then
    assert_eq!((added, read(&real).as_str()), (false, "{}"));
}

#[test]
fn given_hooks_an_older_version_took_out_when_adding_them_unasked_then_they_stay_out() {
    // Given
    let s = setup();
    s.write(".claude/settings.json", SETTINGS);
    s.hooks.set(AgentKind::Claude, true).unwrap();
    s.hooks.set(AgentKind::Claude, false).unwrap();
    let notes = std::fs::read_dir(s.path("kw/backups")).unwrap().map(|entry| entry.unwrap().path());
    notes
        .filter(|path| path.extension().is_some_and(|end| end == "removed"))
        .for_each(|path| std::fs::remove_file(path).unwrap());

    // When
    let added = s.hooks.add(AgentKind::Claude).unwrap();

    // Then
    assert!(!added);
}

#[rstest]
#[case::as_written(AgentKind::Claude, "10", true)]
#[case::changed(AgentKind::Claude, "60", false)]
#[case::own_file(AgentKind::Pi, "10", true)]
#[case::own_file_in_a_folder(AgentKind::Opencode, "10", true)]
#[case::without_groups(AgentKind::Copilot, "10", true)]
fn given_deleted_data_folder_when_killerwhale_moved_then_entries_as_we_write_them_are_brought_up_to_date(
    #[case] kind: AgentKind,
    #[case] seconds: &str,
    #[case] expected: bool,
) {
    // Given
    let mut s = setup();
    s.hooks.add(kind).unwrap();
    let path = s.hooks.file(kind).unwrap();
    std::fs::write(&path, read(&path).replacen("\"timeout\": 10", &format!("\"timeout\": {seconds}"), 1)).unwrap();
    std::fs::remove_dir_all(s.path("kw")).unwrap();
    s.hooks.cli = "/new/place/kw".into();

    // When
    let added = s.hooks.add(kind).unwrap();

    // Then
    assert_eq!((added, read(&path).contains("/new/place/kw")), (expected, expected));
}

#[test]
fn given_extension_the_user_has_changed_and_deleted_data_folder_when_killerwhale_moved_then_it_stays() {
    // Given
    let mut s = setup();
    s.hooks.add(AgentKind::Pi).unwrap();
    let path = s.hooks.file(AgentKind::Pi).unwrap();
    let changed = read(&path) + "// mine\n";
    std::fs::write(&path, &changed).unwrap();
    std::fs::remove_dir_all(s.path("kw")).unwrap();
    s.hooks.cli = "/new/place/kw".into();

    // When
    let added = s.hooks.add(AgentKind::Pi).unwrap();

    // Then
    assert_eq!((added, read(&path)), (false, changed));
}
