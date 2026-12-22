//! The user's own status line of Claude Code, which ours takes the place of in agents we start.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use crate::hooks::is_ours;
use crate::shell::run;

const TIMEOUT: Duration = Duration::from_secs(5);

/// Command in the settings Claude Code would have used. The nearest settings win.
fn configured(project: Option<&Path>, user: &Path) -> Option<String> {
    let project = project.map(|dir| dir.join(".claude"));
    let nearest = project.iter().flat_map(|dir| [dir.join("settings.local.json"), dir.join("settings.json")]);
    nearest.chain([user.join("settings.json")]).find_map(|path: PathBuf| {
        let settings: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        let command = settings.get("statusLine")?.get("command")?.as_str()?;
        (!is_ours(command) && !command.trim().is_empty()).then(|| command.to_owned())
    })
}

/// What the user's status line prints for this status. None when there is none. `user` is the folder of Claude Code's
/// user settings.
pub fn user_status_line(status: &Value, user: &Path) -> Option<Vec<u8>> {
    let project = status.get("workspace").and_then(|workspace| workspace.get("project_dir"));
    let project = project.or_else(|| status.get("cwd")).and_then(Value::as_str).map(Path::new);
    let command = configured(project, user)?;
    // Claude Code runs it through a shell as well.
    let output = run(Command::new("/bin/sh").args(["-c", &command]), status.to_string().as_bytes(), TIMEOUT);
    Some(output.unwrap_or_default())
}
