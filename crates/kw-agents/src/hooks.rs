//! Our entries in the user's own agent configuration. The daemon adds them by itself, and the user decides about them with
//! `kw hooks` or in the window.
//! Everything else in those files stays as it is.

use std::ffi::OsString;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use indexmap::IndexMap;
use kw_core::agent::{AgentHooks, AgentKind, HookState};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

/// Marks a command as ours. A shell does nothing with it.
const MARKER: &str = ": killerwhale-hook;";
const PI: &str = include_str!("pi.ts");
const OPENCODE: &str = include_str!("opencode.js");
/// How our extensions begin. A file without this belongs to somebody else.
const SCRIPT_MARK: &[u8] = b"// Written by killerwhale.";
/// Endings of what is kept about a file: what we wrote last, and that the user has taken it out.
const BACKUPS: &str = "backups";
const NOTED: &str = "installed";
const REFUSED: &str = "removed";
/// The user has installed them themselves, so only they take them out.
const CHOSEN: &str = "chosen";
/// Where the path of `kw` goes in our extensions.
const CLI: &str = "\"@CLI@\"";
/// Copilot's own form of a file with hooks, without any.
const COPILOT_EMPTY: &[u8] = b"{\n  \"version\": 1,\n  \"hooks\": {}\n}\n";

const CLAUDE: &[AgentKind] = &[AgentKind::Claude];
const CODEX: &[AgentKind] = &[AgentKind::Codex];
const GEMINI: &[AgentKind] = &[AgentKind::Gemini];
const GROK: &[AgentKind] = &[AgentKind::Grok];
const CLAUDE_GROK: &[AgentKind] = &[AgentKind::Claude, AgentKind::Grok];
const COMMON: &[AgentKind] = &[AgentKind::Claude, AgentKind::Codex, AgentKind::Grok];

/// Events of Copilot. In this spelling it uses the field names of Claude Code. Only `subagentStart` has no such spelling.
/// Source: Orca src/main/copilot/copilot-managed-hook-definitions.ts
const COPILOT_EVENTS: &[&str] = &[
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "subagentStart",
    "SubagentStop",
    "Stop",
    "ErrorOccurred",
    "PermissionRequest",
    "Notification",
];

/// Agents, event, and which tools it is for.
pub(crate) const EVENTS: &[(&[AgentKind], &str, Option<&str>)] = &[
    (COMMON, "SessionStart", None),
    (COMMON, "UserPromptSubmit", None),
    (CLAUDE, "PreToolUse", Some("*")),
    (CLAUDE, "PostToolUse", Some("*")),
    (CLAUDE, "PermissionRequest", Some("*")),
    (CODEX, "PreToolUse", None),
    (CODEX, "PostToolUse", None),
    (CODEX, "PermissionRequest", None),
    (GROK, "PreToolUse", Some(".*")),
    (GROK, "PostToolUse", Some(".*")),
    (GROK, "PostToolUseFailure", Some(".*")),
    (COMMON, "Stop", None),
    (COMMON, "SubagentStart", None),
    (COMMON, "SubagentStop", None),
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
    #[error("{0} was not written by killerwhale, so it was not changed")]
    Foreign(PathBuf),
    #[error("{0} was changed by another program just now; try again")]
    Changed(PathBuf),
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
}

/// Where the agents keep their configuration.
#[derive(Debug, Clone)]
pub struct Hooks {
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub grok: PathBuf,
    pub gemini: PathBuf,
    pub copilot: PathBuf,
    pub pi: PathBuf,
    pub opencode: PathBuf,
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

/// Copilot does not say in every event which one it is. It wants an answer to each, and takes a failure for a refusal, so
/// `kw` does not get to decide about either. Its parent is the shell then, and it is told who is above that.
fn copilot_command(cli: &Path, event: &str) -> String {
    let cli = shell_quoted(cli);
    let run = format!("[ -x {cli} ] && {cli} hook copilot {event} $PPID >/dev/null 2>&1");
    format!("{MARKER} echo '{{}}'; {{ {run}; }} || cat >/dev/null; exit 0")
}

pub(crate) fn status_command(cli: &Path) -> String {
    format!("{MARKER} exec {} statusline", shell_quoted(cli))
}

fn script(source: &str, cli: &Path) -> String {
    let quoted = Value::from(cli.to_string_lossy().into_owned()).to_string();
    source.replace(CLI, &quoted)
}

pub(crate) fn pi_extension(cli: &Path) -> String {
    script(PI, cli)
}

/// A name next to `name` that no other thread or program uses.
fn own_name(name: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(".{name}.killerwhale-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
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
    let temporary = dir.join(own_name(&name));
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

/// Deletes a file, or the link it is, unless its content is no longer the expected one. It is moved aside first, so a
/// version somebody saves in between is not deleted.
fn take_away(path: &Path, expected: &[u8]) -> Result<(), HookError> {
    let failed = |e| HookError::Io(path.to_path_buf(), e);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let aside = path.with_file_name(own_name(&name));
    std::fs::rename(path, &aside).map_err(failed)?;
    if std::fs::read(&aside).is_ok_and(|content| content == expected) {
        return std::fs::remove_file(&aside).map_err(failed);
    }
    // Never over a file that is there again.
    std::fs::hard_link(&aside, path).and_then(|()| std::fs::remove_file(&aside)).map_err(failed)?;
    Err(HookError::Changed(path.to_path_buf()))
}

/// The path without links, also when the end of it does not exist yet.
pub(crate) fn resolved(path: &Path) -> PathBuf {
    // Otherwise a folder would get another name once it is there.
    let path = &std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let found = path.ancestors().find_map(|place| Some((place, std::fs::canonicalize(place).ok()?)));
    found
        // Collected, because joining nothing would add a slash to the end.
        .and_then(|(place, real)| Some(real.components().chain(path.strip_prefix(place).ok()?.components()).collect()))
        .unwrap_or_else(|| path.to_path_buf())
}

/// A short name for a path, the same in every version of killerwhale (FNV-1a).
fn short_name(path: &Path) -> String {
    let step = |hash: u64, byte: &u8| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    format!("{:016x}", path.as_os_str().as_bytes().iter().fold(0xcbf2_9ce4_8422_2325, step))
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
    let is_own = |hook: &Value, field: &str| hook.get(field).and_then(Value::as_str).is_some_and(is_ours);
    for (event, groups) in hooks.iter_mut() {
        // Not something we wrote.
        let Some(groups) = groups.as_array_mut() else { continue };
        let before = groups.len();
        groups.retain_mut(|group| {
            // Copilot has no groups.
            if is_own(group, "bash") {
                return false;
            }
            let Some(commands) = group.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
            let all = commands.len();
            commands.retain(|hook| !is_own(hook, "command"));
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

/// The `kw` that our entries run. Every one of them asks whether it is there, and a script of ours has it as a text.
fn named_program(kind: AgentKind, own: &Value) -> Option<PathBuf> {
    if let Some(script) = own.as_str() {
        let source = if kind == AgentKind::Pi { PI } else { OPENCODE };
        let rest = script.strip_prefix(source.split_once(CLI)?.0)?;
        return serde_json::Deserializer::from_str(rest).into_iter::<String>().next()?.ok().map(PathBuf::from);
    }
    let group = own.as_object()?.values().next()?.get(0)?;
    let command = group.get("bash").or_else(|| group.get("hooks")?.get(0)?.get("command"))?.as_str()?;
    let quoted = command.split_once("[ -x '")?.1.split_once("' ]")?.0;
    Some(quoted.replace(r"'\''", "'").into())
}

/// Our entries by event, without the order in which they stand among others.
fn ours(settings: &Map<String, Value>) -> Map<String, Value> {
    let is_own = |hook: &Value, field: &str| hook.get(field).and_then(Value::as_str).is_some_and(is_ours);
    let own_part = |group: &Value| {
        if is_own(group, "bash") {
            return Some(group.clone());
        }
        let own = group.get("hooks")?.as_array()?.iter().filter(|hook| is_own(hook, "command"));
        let own: Vec<_> = own.cloned().collect();
        let mut group = group.as_object()?.clone();
        group.insert("hooks".into(), own.into());
        (group["hooks"] != json!([])).then(|| group.into())
    };
    let events = settings.get("hooks").and_then(Value::as_object).into_iter().flatten();
    let own = events.map(|(event, groups)| {
        (event.clone(), groups.as_array().into_iter().flatten().filter_map(own_part).collect::<Vec<_>>())
    });
    own.filter(|(_, groups)| !groups.is_empty()).map(|(event, groups)| (event, groups.into())).collect()
}

fn with_ours(settings: &mut Map<String, Value>, kind: AgentKind, cli: &Path) -> Result<(), String> {
    without_ours(settings)?;
    let hooks = settings.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or("`hooks` is not an object")?;
    let mut add = |event: &str, own: Value| {
        let groups = hooks.entry(event).or_insert_with(|| json!([]));
        groups.as_array_mut().ok_or_else(|| format!("`hooks.{event}` is not a list")).map(|groups| groups.push(own))
    };
    if kind == AgentKind::Copilot {
        let mut own = |event: &&str| {
            add(event, json!({"type": "command", "bash": copilot_command(cli, event), "timeoutSec": 10}))
        };
        return COPILOT_EVENTS.iter().try_for_each(&mut own);
    }
    let command = hook_command(kind, cli);
    // Gemini counts in milliseconds.
    let timeout = |event: &str| match (kind, event) {
        (AgentKind::Gemini, _) => 10_000,
        // Codex allows no more, and says so at every start. Orca: `normalizeCodexHookTimeoutSec`.
        (AgentKind::Codex, "Interrupt") => 3,
        _ => 10,
    };
    for (_, event, matcher) in EVENTS.iter().filter(|(kinds, ..)| kinds.contains(&kind)) {
        let mut group = Map::new();
        if let Some(matcher) = matcher {
            group.insert("matcher".into(), json!(matcher));
        }
        group.insert("hooks".into(), json!([{"type": "command", "command": command, "timeout": timeout(event)}]));
        add(event, group.into())?;
    }
    Ok(())
}

/// A file that does nothing, for a link that has to lead somewhere.
fn empty(kind: AgentKind) -> Vec<u8> {
    match kind {
        AgentKind::Pi => [SCRIPT_MARK, b"\nexport default function () {}\n"].concat(),
        AgentKind::Opencode => [SCRIPT_MARK, b"\nexport default { id: \"killerwhale\", setup() {} };\n"].concat(),
        AgentKind::Copilot => COPILOT_EMPTY.to_vec(),
        _ => b"{}\n".to_vec(),
    }
}

/// Whether hooks were added to the settings of an agent by a daemon with this data folder, as far as is known from what it
/// keeps about them. What the user has installed themselves does not count.
pub fn were_added(data: &Path) -> bool {
    let files = match std::fs::read_dir(data.join(BACKUPS)) {
        Ok(files) => files,
        // Whoever cannot tell asks about them.
        Err(e) => return e.kind() != ErrorKind::NotFound,
    };
    let is_added =
        |path: PathBuf| path.extension().is_some_and(|end| end == NOTED) && !path.with_extension(CHOSEN).exists();
    files.into_iter().any(|file| file.map_or(true, |file| is_added(file.path())))
}

fn forget(path: &Path) -> Result<(), HookError> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(HookError::Io(path.into(), e)),
        _ => Ok(()),
    }
}

impl Hooks {
    pub const SUPPORTED: [AgentKind; 7] = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Grok,
        AgentKind::Pi,
        AgentKind::Gemini,
        AgentKind::Copilot,
        AgentKind::Opencode,
    ];

    /// For the folders the user has set, or the usual ones. `data` is the folder of killerwhale.
    pub fn of(variable: impl Fn(&str) -> Option<OsString>, home: &Path, cli: &Path, data: &Path) -> Self {
        let own = |name: &str, usual: PathBuf| {
            variable(name).filter(|folder| !folder.is_empty()).map_or(usual, PathBuf::from)
        };
        let pi = own("PI_CODING_AGENT_DIR", home.join(".pi/agent"));
        Self {
            claude: own("CLAUDE_CONFIG_DIR", home.join(".claude")),
            codex: own("CODEX_HOME", home.join(".codex")),
            grok: own("GROK_HOME", home.join(".grok")),
            gemini: home.join(".gemini"),
            copilot: own("COPILOT_HOME", home.join(".copilot")),
            opencode: own("OPENCODE_CONFIG_DIR", own("XDG_CONFIG_HOME", home.join(".config")).join("opencode")),
            // Pi resolves this itself, for a variable no shell has looked at. The others do not.
            pi: pi.strip_prefix("~").map(|rest| home.join(rest)).unwrap_or(pi),
            cli: cli.to_path_buf(),
            backups: data.join(BACKUPS),
        }
    }

    pub fn file(&self, kind: AgentKind) -> Result<PathBuf, HookError> {
        Ok(match kind {
            AgentKind::Claude => self.claude.join("settings.json"),
            AgentKind::Codex => self.codex.join("hooks.json"),
            AgentKind::Grok => self.grok.join("hooks/killerwhale.json"),
            AgentKind::Gemini => self.gemini.join("settings.json"),
            AgentKind::Pi => self.pi.join("extensions/killerwhale.ts"),
            AgentKind::Copilot => self.copilot.join("hooks/killerwhale.json"),
            // The program of the terminal takes only folders, and the server skips one that has nothing but this file.
            AgentKind::Opencode => self.opencode.join("plugins/killerwhale/tui.js"),
            _ => return Err(HookError::Unsupported(kind.label())),
        })
    }

    /// Nobody else has a reason to write to this file.
    fn is_own(kind: AgentKind) -> bool {
        matches!(kind, AgentKind::Grok | AgentKind::Pi | AgentKind::Copilot | AgentKind::Opencode)
    }

    /// The whole file, for agents that read one of ours next to those of others.
    fn own_file(&self, kind: AgentKind) -> Option<String> {
        match kind {
            AgentKind::Pi => Some(pi_extension(&self.cli)),
            AgentKind::Opencode => Some(script(OPENCODE, &self.cli)),
            _ => None,
        }
    }

    /// Content of the file with or without our entries. None when nothing else is left in it. Settings other than the
    /// hooks keep their text to the letter.
    fn edited(&self, kind: AgentKind, before: Option<&[u8]>, installed: bool) -> Result<Option<Vec<u8>>, HookError> {
        let path = self.file(kind)?;
        if let Some(own) = self.own_file(kind) {
            return match before {
                Some(before) if !before.starts_with(SCRIPT_MARK) && installed => Err(HookError::Foreign(path)),
                Some(before) if !before.starts_with(SCRIPT_MARK) => Ok(Some(before.to_vec())),
                Some(before) if !installed && before == empty(kind) => Ok(Some(before.to_vec())),
                _ => Ok(installed.then(|| own.into_bytes())),
            };
        }
        let refuse = |why: String| HookError::Unreadable(path.clone(), why);
        let text = before.unwrap_or_default();
        let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text).trim_ascii();
        let text = if text.is_empty() { b"{}" } else { text };
        let mut settings: IndexMap<String, Box<RawValue>> =
            serde_json::from_slice(text).map_err(|e| refuse(e.to_string()))?;
        let mut hooks = Map::new();
        if let Some(raw) = settings.get("hooks") {
            hooks.insert("hooks".into(), serde_json::from_str(raw.get()).map_err(|e| refuse(e.to_string()))?);
        }
        let old = hooks.clone();
        if installed {
            with_ours(&mut hooks, kind, &self.cli).map_err(refuse)?;
        } else {
            without_ours(&mut hooks).map_err(refuse)?;
        }
        if hooks == old {
            return Ok(before.map(<[u8]>::to_vec));
        }
        if let Some(hooks) = hooks.get("hooks") {
            let text = serde_json::to_string_pretty(hooks).map_err(|e| refuse(e.to_string()))?;
            let raw = RawValue::from_string(text.replace('\n', "\n  ")).map_err(|e| refuse(e.to_string()))?;
            settings.insert("hooks".into(), raw);
        } else {
            settings.shift_remove("hooks");
        }
        if kind == AgentKind::Copilot {
            // It takes no file without this, and a file with nothing else says nothing.
            if installed && !settings.contains_key("version") {
                let version = RawValue::from_string("1".into()).map_err(|e| refuse(e.to_string()))?;
                settings.shift_insert(0, "version".into(), version);
            } else if !installed && settings.keys().all(|name| name == "version") {
                return Ok(None);
            }
        }
        if settings.is_empty() {
            return Ok(None);
        }
        let lines: Vec<_> =
            settings.iter().map(|(name, value)| format!("  {}: {}", Value::from(name.as_str()), value.get())).collect();
        Ok(Some(format!("{{\n{}\n}}\n", lines.join(",\n")).into_bytes()))
    }

    /// What of this content is ours. None when nothing is.
    fn own_part(&self, kind: AgentKind, content: &[u8]) -> Result<Option<Value>, HookError> {
        if self.own_file(kind).is_some() {
            let is_own = content.starts_with(SCRIPT_MARK) && content != empty(kind);
            return Ok(is_own.then(|| String::from_utf8_lossy(content).into()));
        }
        let refuse = |e: serde_json::Error| HookError::Unreadable(self.file(kind).unwrap_or_default(), e.to_string());
        let text = content.strip_prefix(b"\xef\xbb\xbf").unwrap_or(content).trim_ascii();
        let settings = if text.is_empty() { Map::new() } else { serde_json::from_slice(text).map_err(refuse)? };
        let own = ours(&settings);
        Ok((!own.is_empty()).then(|| own.into()))
    }

    /// What is ours in the file now, and what it would be after an installation.
    fn own_parts(&self, kind: AgentKind) -> Result<Option<(Value, Option<Value>)>, HookError> {
        let Some(content) = read(&self.file(kind)?)? else { return Ok(None) };
        let Some(own) = self.own_part(kind, &content)? else { return Ok(None) };
        let new = self.edited(kind, Some(&content), true)?.unwrap_or_default();
        Ok(Some((own, self.own_part(kind, &new)?)))
    }

    pub fn state(&self, kind: AgentKind) -> Result<HookState, HookError> {
        Ok(match self.own_parts(kind)? {
            None => HookState::Missing,
            Some((own, new)) if Some(&own) == new.as_ref() => HookState::Installed,
            Some(_) => HookState::Outdated,
        })
    }

    /// The same for somebody who has to decide about it. None when the agent has no hooks we can use.
    pub fn told(&self, kind: AgentKind) -> Option<AgentHooks> {
        let file = self.file(kind).ok()?.display().to_string();
        Some(AgentHooks { kind, file, state: self.state(kind).map_err(|e| e.to_string()) })
    }

    /// What the file was before we first changed it. An agent can have several folders, as with `CLAUDE_CONFIG_DIR`.
    fn backup(&self, kind: AgentKind) -> Result<PathBuf, HookError> {
        Ok(self.backups.join(format!("{}-hooks-{}", kind.id(), short_name(&resolved(&self.file(kind)?)))))
    }

    /// What we wrote last, after a line that says whether there was a file before.
    fn note(&self, kind: AgentKind) -> Result<PathBuf, HookError> {
        Ok(self.backup(kind)?.with_extension(NOTED))
    }

    /// What we keep about the file is under one of these names. The user may make it a link, or let it lead elsewhere.
    fn names(&self, kind: AgentKind) -> Result<[PathBuf; 2], HookError> {
        let file = self.file(kind)?;
        let own = self.backups.join(format!("{}-hooks-{}", kind.id(), short_name(&file)));
        Ok([self.backup(kind)?, own])
    }

    /// Held while files change, so that two of us do not take each other's result for that of the user.
    fn lock(&self) -> Result<File, HookError> {
        let failed = |e| HookError::Io(self.backups.clone(), e);
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.backups).map_err(failed)?;
        let path = self.backups.join("hooks.lock");
        let lock = File::options().create(true).append(true).mode(0o600).open(path).map_err(failed)?;
        lock.lock().map_err(failed)?;
        Ok(lock)
    }

    /// Whether the file is new, and what we wrote.
    fn noted(&self, kind: AgentKind) -> Option<(bool, Vec<u8>)> {
        // Without the note the entries are taken out one by one.
        let note = read(&self.note(kind).ok()?).ok()??;
        let end = note.iter().position(|b| *b == b'\n')?;
        Some((note.starts_with(b"new"), note.get(end + 1..)?.to_vec()))
    }

    /// Adds or removes our entries as the user has said, and returns the file. What they take out, [`Self::add`] leaves
    /// out.
    pub fn set(&self, kind: AgentKind, installed: bool) -> Result<PathBuf, HookError> {
        let names = self.names(kind)?;
        let [refusals, choices] = [REFUSED, CHOSEN].map(|end| names.each_ref().map(|name| name.with_extension(end)));
        let _lock = self.lock()?;
        if !installed {
            refusals.iter().try_for_each(|refusal| write_file(refusal, b"", None))?;
            choices.iter().try_for_each(|choice| forget(choice))?;
            return self.change(kind, installed);
        }
        let changed = self.change(kind, installed);
        if changed.is_err() && !self.state(kind).is_ok_and(|state| state == HookState::Installed) {
            return changed;
        }
        // They are there, also when only what we keep about them could not be written.
        refusals.iter().try_for_each(|refusal| forget(refusal))?;
        choices.iter().try_for_each(|choice| write_file(choice, b"", None))?;
        changed
    }

    /// Takes out what [`Self::add`] has added and forgets that it was there, so that it may be added again. What the user
    /// has installed themselves stays, and what they have taken out before stays out.
    pub fn withdraw(&self, kind: AgentKind) -> Result<(), HookError> {
        let names = self.names(kind)?;
        let _lock = self.lock()?;
        for name in &names {
            let choice = name.with_extension(CHOSEN);
            if choice.try_exists().map_err(|e| HookError::Io(choice, e))? {
                return Ok(());
            }
        }
        // When somebody has taken them out by hand, what is kept about them is all that says so.
        if self.own_parts(kind)?.is_none() {
            return Ok(());
        }
        self.change(kind, false)?;
        names.iter().flat_map(|name| [name.with_extension(NOTED), name.clone()]).try_for_each(|path| forget(&path))
    }

    /// Adds our entries, or brings them up to date, without having been asked. Returns whether something was written: not
    /// when the user has taken them out or changed them, with us or by hand.
    pub fn add(&self, kind: AgentKind) -> Result<bool, HookError> {
        let _lock = self.lock()?;
        let is_there = |path: PathBuf| path.try_exists().map_err(|e| HookError::Io(path, e));
        let names = self.names(kind)?;
        for name in &names {
            if is_there(name.with_extension(REFUSED))? {
                return Ok(false);
            }
        }
        let is_wanted = match self.own_parts(kind)? {
            Some((own, new)) if Some(&own) == new.as_ref() => false,
            // Only what we wrote ourselves, to the letter.
            Some((own, _)) => match self.noted(kind) {
                Some((_, written)) => self.own_part(kind, &written)? == Some(own),
                None => self.is_as_written(kind, &own)?,
            },
            None => {
                // We have written them, and somebody took them out.
                let mut was_there = false;
                for name in names {
                    was_there |= is_there(name.with_extension(NOTED))? || is_there(name)?;
                }
                !was_there
            }
        };
        if is_wanted {
            self.change(kind, true)?;
        }
        Ok(is_wanted)
    }

    /// The same for entries whose note is gone, such as after the data folder was deleted: they are as we write them now,
    /// except for the place of `kw`.
    fn is_as_written(&self, kind: AgentKind, own: &Value) -> Result<bool, HookError> {
        let Some(cli) = named_program(kind, own) else { return Ok(false) };
        let there = Self { cli, ..self.clone() };
        let written = there.edited(kind, None, true)?.unwrap_or_default();
        Ok(self.own_part(kind, &written)?.as_ref() == Some(own))
    }

    /// Nothing is written when the file is already as it should be. The lock must be held.
    fn change(&self, kind: AgentKind, installed: bool) -> Result<PathBuf, HookError> {
        let path = self.file(kind)?;
        let before = read(&path)?;
        let after = self.edited(kind, before.as_deref(), installed)?;
        if after == before {
            return Ok(path);
        }
        let noted = self.noted(kind);
        let is_new = noted.as_ref().is_some_and(|(is_new, _)| *is_new);
        let is_untouched = noted.is_some_and(|(_, written)| before.as_ref() == Some(&written));
        if let (true, Some(after)) = (installed, &after) {
            let mut is_new = is_new;
            let mut backup = None;
            if !is_untouched {
                // Without our entries, should there be some of another version.
                let original = self.edited(kind, before.as_deref(), false)?;
                is_new = original.is_none();
                backup = original;
            }
            let note = [if is_new { &b"new\n"[..] } else { b"changed\n" }, after].concat();
            write_file(&path, after, Some(before.as_deref()))?;
            // Afterwards, because they say that our entries have been there.
            if let Some(original) = backup {
                write_file(&self.backup(kind)?, &original, None)?;
            }
            write_file(&self.note(kind)?, &note, None)?;
            return Ok(path);
        }
        let original = if is_untouched && !is_new { read(&self.backup(kind)?)? } else { None };
        let is_link = path.symlink_metadata().is_ok_and(|meta| meta.is_symlink());
        match (original.or(after), &before) {
            (Some(after), _) => write_file(&path, &after, Some(before.as_deref()))?,
            (None, Some(before)) if !is_link && (Self::is_own(kind) || is_new) => {
                take_away(&path, before)?;
                if let (AgentKind::Opencode, Some(folder)) = (kind, path.parent()) {
                    // It stays when somebody has put something else into it.
                    let _ = std::fs::remove_dir(folder);
                }
            }
            // The user had this file. It may be a link into a repository with their configuration.
            (None, _) => write_file(&path, &empty(kind), Some(before.as_deref()))?,
        }
        // It only saves work.
        let _ = std::fs::remove_file(self.note(kind)?);
        Ok(path)
    }
}
