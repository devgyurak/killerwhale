//! Our entries in the user's own agent configuration. Changed only when the user runs `kw hooks install` or `remove`.
//! Everything else in those files stays as it is.

use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use kw_core::agent::AgentKind;
use serde_json::{Map, Value, json};

/// Marks a command as ours. A shell does nothing with it.
const MARKER: &str = ": killerwhale-hook;";
const PI: &str = include_str!("pi.ts");

const CLAUDE: &[AgentKind] = &[AgentKind::Claude];
const CODEX: &[AgentKind] = &[AgentKind::Codex];
const GEMINI: &[AgentKind] = &[AgentKind::Gemini];
const GROK: &[AgentKind] = &[AgentKind::Grok];
const CLAUDE_CODEX: &[AgentKind] = &[AgentKind::Claude, AgentKind::Codex];
const CLAUDE_GROK: &[AgentKind] = &[AgentKind::Claude, AgentKind::Grok];
const COMMON: &[AgentKind] = &[AgentKind::Claude, AgentKind::Codex, AgentKind::Grok];

/// Agents, event, and which tools it is for.
pub(crate) const EVENTS: &[(&[AgentKind], &str, Option<&str>)] = &[
    (COMMON, "SessionStart", None),
    (COMMON, "UserPromptSubmit", None),
    (CLAUDE_CODEX, "PreToolUse", Some("*")),
    (CLAUDE_CODEX, "PostToolUse", Some("*")),
    (CLAUDE_CODEX, "PermissionRequest", Some("*")),
    (GROK, "PreToolUse", Some(".*")),
    (GROK, "PostToolUse", Some(".*")),
    (GROK, "PostToolUseFailure", Some(".*")),
    (COMMON, "Stop", None),
    (CLAUDE_CODEX, "SubagentStart", None),
    (CLAUDE_CODEX, "SubagentStop", None),
    (CLAUDE, "PostToolUseFailure", Some("*")),
    (CLAUDE, "PostToolBatch", None),
    (CLAUDE, "PostCompact", None),
    (CLAUDE, "Elicitation", None),
    (CLAUDE, "ElicitationResult", None),
    (CLAUDE_GROK, "StopFailure", None),
    (CLAUDE_GROK, "Notification", None),
    (CLAUDE_GROK, "SessionEnd", None),
    (CODEX, "Interrupt", None),
    (GROK, "StopCancelled", None),
    (GEMINI, "SessionStart", None),
    (GEMINI, "BeforeAgent", None),
    (GEMINI, "AfterAgent", None),
    (GEMINI, "BeforeTool", Some("*")),
    (GEMINI, "AfterTool", Some("*")),
    (GEMINI, "Notification", None),
    (GEMINI, "SessionEnd", None),
];

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("{0} has no hooks killerwhale can use")]
    Unsupported(&'static str),
    #[error("{0} is not in the expected form, so it was not changed: {1}")]
    Unreadable(PathBuf, String),
    #[error("{0} was changed by another program just now; try again")]
    Changed(PathBuf),
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookState {
    Installed,
    /// From another version, or for a `kw` that is somewhere else now.
    Outdated,
    Missing,
}

/// Where the agents keep their configuration.
#[derive(Debug, Clone)]
pub struct Hooks {
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub grok: PathBuf,
    pub gemini: PathBuf,
    pub pi: PathBuf,
    /// The `kw` program the hooks run.
    pub cli: PathBuf,
    /// Copies of what was there before a change.
    pub backups: PathBuf,
}

fn shell_quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

pub(crate) fn is_ours(command: &str) -> bool {
    command.starts_with(MARKER)
}

/// Does nothing when killerwhale was moved or removed. `exec` makes the agent the parent of `kw`.
pub(crate) fn hook_command(kind: AgentKind, cli: &Path) -> String {
    let cli = shell_quoted(cli);
    format!("{MARKER} if [ -x {cli} ]; then exec {cli} hook {}; fi; cat >/dev/null", kind.id())
}

pub(crate) fn status_command(cli: &Path) -> String {
    format!("{MARKER} exec {} statusline", shell_quoted(cli))
}

pub(crate) fn pi_extension(cli: &Path) -> String {
    let quoted = Value::from(cli.to_string_lossy().into_owned()).to_string();
    PI.replace("\"@CLI@\"", &quoted)
}

/// Replaces a file in one step. With `before`, fails without a change when that is no longer its content.
pub(crate) fn write_file(path: &Path, content: &[u8], before: Option<Option<&[u8]>>) -> Result<(), HookError> {
    // The file may be a link into a repository with the user's configuration.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let failed = |e| HookError::Io(path.to_path_buf(), e);
    let dir = target.parent().ok_or_else(|| failed(ErrorKind::InvalidInput.into()))?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(failed)?;
    let mode = std::fs::metadata(&target).map_or(0o600, |meta| meta.permissions().mode() & 0o777);
    let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let temporary = dir.join(format!(".{name}.killerwhale-{}", std::process::id()));
    let write = || {
        // Left behind by a process of that number that died.
        let _ = std::fs::remove_file(&temporary);
        let mut file = std::fs::File::options().write(true).create_new(true).mode(mode).open(&temporary)?;
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        file.write_all(content)?;
        file.sync_all()
    };
    let result = write().map_err(failed).and_then(|()| {
        if let Some(before) = before
            && read(&target)?.as_deref() != before
        {
            return Err(HookError::Changed(path.to_path_buf()));
        }
        std::fs::rename(&temporary, &target).map_err(failed)
    });
    result.inspect_err(|_| drop(std::fs::remove_file(&temporary)))
}

/// None when there is certainly no such file.
fn read(path: &Path) -> Result<Option<Vec<u8>>, HookError> {
    match std::fs::read(path) {
        Ok(content) => Ok(Some(content)),
        // A link to nowhere. Writing would replace the link.
        Err(e) if e.kind() == ErrorKind::NotFound && path.symlink_metadata().is_ok() => {
            Err(HookError::Unreadable(path.to_path_buf(), "it is a link to a missing file".into()))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(HookError::Io(path.to_path_buf(), e)),
    }
}

/// Takes our commands out, and the groups and events that held nothing else.
fn without_ours(settings: &mut Map<String, Value>) -> Result<(), String> {
    let Some(hooks) = settings.get_mut("hooks") else { return Ok(()) };
    let hooks = hooks.as_object_mut().ok_or("`hooks` is not an object")?;
    let mut emptied = Vec::new();
    for (event, groups) in hooks.iter_mut() {
        // Not something we wrote.
        let Some(groups) = groups.as_array_mut() else { continue };
        let before = groups.len();
        groups.retain_mut(|group| {
            let Some(commands) = group.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
            let all = commands.len();
            commands.retain(|hook| !hook.get("command").and_then(Value::as_str).is_some_and(is_ours));
            commands.len() == all || !commands.is_empty()
        });
        if groups.is_empty() && before > 0 {
            emptied.push(event.clone());
        }
    }
    for event in &emptied {
        hooks.shift_remove(event);
    }
    if hooks.is_empty() && !emptied.is_empty() {
        settings.shift_remove("hooks");
    }
    Ok(())
}

fn with_ours(settings: &mut Map<String, Value>, kind: AgentKind, command: &str) -> Result<(), String> {
    without_ours(settings)?;
    let hooks = settings.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or("`hooks` is not an object")?;
    // Gemini counts in milliseconds.
    let timeout = if kind == AgentKind::Gemini { 10_000 } else { 10 };
    for (_, event, matcher) in EVENTS.iter().filter(|(kinds, ..)| kinds.contains(&kind)) {
        let groups = hooks.entry(*event).or_insert_with(|| json!([]));
        let groups = groups.as_array_mut().ok_or_else(|| format!("`hooks.{event}` is not a list"))?;
        let mut group = Map::new();
        if let Some(matcher) = matcher {
            group.insert("matcher".into(), json!(matcher));
        }
        group.insert("hooks".into(), json!([{"type": "command", "command": command, "timeout": timeout}]));
        groups.push(group.into());
    }
    Ok(())
}

impl Hooks {
    pub const SUPPORTED: [AgentKind; 5] =
        [AgentKind::Claude, AgentKind::Codex, AgentKind::Grok, AgentKind::Pi, AgentKind::Gemini];

    pub fn file(&self, kind: AgentKind) -> Result<PathBuf, HookError> {
        Ok(match kind {
            AgentKind::Claude => self.claude.join("settings.json"),
            AgentKind::Codex => self.codex.join("hooks.json"),
            AgentKind::Grok => self.grok.join("hooks/killerwhale.json"),
            AgentKind::Gemini => self.gemini.join("settings.json"),
            AgentKind::Pi => self.pi.join("extensions/killerwhale.ts"),
            _ => return Err(HookError::Unsupported(kind.label())),
        })
    }

    /// Content of the file with or without our entries. None when nothing else is left in it.
    fn edited(&self, kind: AgentKind, before: Option<&[u8]>, installed: bool) -> Result<Option<Vec<u8>>, HookError> {
        if kind == AgentKind::Pi {
            return Ok(installed.then(|| pi_extension(&self.cli).into_bytes()));
        }
        let path = self.file(kind)?;
        let refuse = |why: String| HookError::Unreadable(path.clone(), why);
        let text = before.unwrap_or_default();
        let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text).trim_ascii();
        let old = if text.is_empty() {
            Map::new()
        } else {
            match serde_json::from_slice(text).map_err(|e| refuse(e.to_string()))? {
                Value::Object(settings) => settings,
                _ => return Err(refuse("not an object".into())),
            }
        };
        let mut settings = old.clone();
        if installed {
            with_ours(&mut settings, kind, &hook_command(kind, &self.cli)).map_err(refuse)?;
        } else {
            without_ours(&mut settings).map_err(refuse)?;
        }
        if settings == old {
            return Ok(before.map(<[u8]>::to_vec));
        }
        if settings.is_empty() {
            return Ok(None);
        }
        let mut text = serde_json::to_vec_pretty(&settings).map_err(|e| refuse(e.to_string()))?;
        text.push(b'\n');
        Ok(Some(text))
    }

    pub fn state(&self, kind: AgentKind) -> Result<HookState, HookError> {
        let Some(content) = read(&self.file(kind)?)? else { return Ok(HookState::Missing) };
        let is_same = |installed| Ok(self.edited(kind, Some(&content), installed)?.as_ref() == Some(&content));
        Ok(match (is_same(true)?, is_same(false)?) {
            (true, _) => HookState::Installed,
            (false, true) => HookState::Missing,
            (false, false) => HookState::Outdated,
        })
    }

    /// Adds or removes our entries and returns the file. Nothing is written when it is already as it should be.
    pub fn set(&self, kind: AgentKind, installed: bool) -> Result<PathBuf, HookError> {
        let path = self.file(kind)?;
        let before = read(&path)?;
        let after = self.edited(kind, before.as_deref(), installed)?;
        if after == before {
            return Ok(path);
        }
        if let Some(before) = &before {
            write_file(&self.backups.join(format!("{}-hooks", kind.id())), before, None)?;
        }
        if let Some(after) = after {
            write_file(&path, &after, Some(before.as_deref()))?;
        } else {
            let failed = |e| HookError::Io(path.clone(), e);
            std::fs::remove_file(std::fs::canonicalize(&path).map_err(failed)?).map_err(failed)?;
        }
        Ok(path)
    }
}
