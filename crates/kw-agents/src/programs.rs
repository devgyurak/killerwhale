//! Which agents are installed, and how to start them so that they report to us.

use std::path::PathBuf;
use std::time::Duration;

use kw_app::ports::AgentPrograms;
use kw_core::agent::AgentKind;
use kw_core::limits::Limits;
use kw_core::project::Millis;
use serde_json::json;

use crate::codex;
use crate::hooks::{EVENTS, hook_command, pi_extension, status_command, write_file};
use crate::shell::{LoginShell, run};

/// Startup files of a shell can be slow.
const SHELL_TIMEOUT: Duration = Duration::from_secs(15);
/// Told apart from what startup files print.
const FOUND: &str = "killerwhale-found:";

pub struct Programs {
    /// The `kw` program.
    pub cli: PathBuf,
    /// Data folder of killerwhale.
    pub home: PathBuf,
    pub shell: LoginShell,
}

impl AgentPrograms for Programs {
    fn installed(&self) -> Vec<AgentKind> {
        let script = format!(
            r#"for name in "$@"; do command -v -- "$name" >/dev/null 2>&1 && printf '{FOUND}%s\n' "$name"; done; true"#
        );
        let fish = format!("for name in $argv; command -q $name; and echo {FOUND}$name; end; true");
        let programs = AgentKind::ALL.map(AgentKind::program);
        let output = run(&mut self.shell.script(&script, &fish, &programs), b"", SHELL_TIMEOUT);
        let output = output.unwrap_or_default();
        let output = String::from_utf8_lossy(&output);
        let found: Vec<_> = output.lines().filter_map(|line| line.trim().strip_prefix(FOUND)).collect();
        AgentKind::ALL.into_iter().filter(|kind| found.contains(&kind.program())).collect()
    }

    fn in_shell(&self, command: &[String]) -> Vec<String> {
        self.shell.wrap(command)
    }

    fn reporting(&self, kind: AgentKind) -> Vec<String> {
        match kind {
            AgentKind::Claude => {
                let command = hook_command(kind, &self.cli);
                let groups = EVENTS.iter().filter(|(kinds, ..)| kinds.contains(&kind));
                let hooks: serde_json::Map<_, _> = groups
                    .map(|(_, event, matcher)| {
                        let mut group = json!({"hooks": [{"type": "command", "command": command, "timeout": 10}]});
                        if let Some(matcher) = matcher {
                            group["matcher"] = json!(matcher);
                        }
                        ((*event).to_owned(), json!([group]))
                    })
                    .collect();
                let status = json!({"type": "command", "command": status_command(&self.cli)});
                vec!["--settings".into(), json!({"hooks": hooks, "statusLine": status}).to_string()]
            }
            AgentKind::Pi => {
                let path = self.home.join("extensions/pi.ts");
                let content = pi_extension(&self.cli);
                let current = std::fs::read(&path).is_ok_and(|old| old == content.as_bytes());
                // Without it the agent works all the same, and its title still tells what it is doing.
                if current || write_file(&path, content.as_bytes(), None).is_ok() {
                    vec!["-e".into(), path.to_string_lossy().into_owned()]
                } else {
                    Vec::new()
                }
            }
            // Others can only be told in the user's own configuration, which `kw hooks install` does on request.
            _ => Vec::new(),
        }
    }

    fn limits(&self, kind: AgentKind, now: Millis) -> Result<Option<Limits>, String> {
        match kind {
            AgentKind::Codex => codex::limits(&self.shell, now),
            // Claude Code reports with its status line. The others do not tell.
            _ => Ok(None),
        }
    }
}
