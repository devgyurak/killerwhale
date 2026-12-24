//! The user's own status line of Claude Code, which ours takes the place of in agents we start.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use crate::hooks::is_ours;
use crate::shell::run;

const TIMEOUT: Duration = Duration::from_secs(5);

/// Command in the settings of the user. Those of a project may come with a repository, and only Claude Code knows whether
/// the user trusts it and wants its settings.
fn configured(user: &Path) -> Option<String> {
    let settings: Value = serde_json::from_slice(&std::fs::read(user.join("settings.json")).ok()?).ok()?;
    let command = settings.get("statusLine")?.get("command")?.as_str()?;
    (!is_ours(command) && !command.trim().is_empty()).then(|| command.to_owned())
}

/// What the user's status line prints for this status. None when there is none. `user` is the folder of Claude Code's
/// user settings.
pub fn user_status_line(status: &Value, user: &Path) -> Option<Vec<u8>> {
    let command = configured(user)?;
    // Claude Code runs it through a shell as well.
    let output = run(Command::new("/bin/sh").args(["-c", &command]), status.to_string().as_bytes(), TIMEOUT);
    Some(output.unwrap_or_default())
}
