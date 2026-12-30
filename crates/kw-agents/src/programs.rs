//! Which agents are installed, and how to start them so that they report to us.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use kw_app::ports::AgentPrograms;
use kw_core::agent::{AgentHooks, AgentKind};
use kw_core::limits::Limits;
use kw_core::moving::{DATA, OLD_DATA};
use kw_core::project::Millis;
use kw_core::transcript::Record;
use serde_json::json;

use crate::hooks::{EVENTS, HookError, Hooks, hook_command, pi_extension, resolved, status_command, write_file};
use crate::shell::{LoginShell, run};
use crate::transcripts::{self, Folders};
use crate::usage;
use crate::{claude, codex};

/// Startup files of a shell can be slow.
const SHELL_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a shell is left alone that has not answered.
const SILENT: Duration = Duration::from_secs(60);
/// Told apart from what startup files print.
const FOUND: &str = "killerwhale-found:";
/// Where programs often are, for when the shell of the user does not tell.
const FOLDERS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];
const HOME_FOLDERS: &[&str] = &[".local/bin", ".grok/bin", ".bun/bin", ".cargo/bin"];

/// What a shell has told, and when. One that did not answer is asked again, but not at once.
#[derive(Default, Clone)]
pub struct Theirs(Arc<Mutex<Option<Answer>>>);

/// None when the shell did not answer.
type Answer = (Instant, Option<Arc<Variables>>);

type Variables = HashMap<OsString, OsString>;

impl Theirs {
    /// None when the shell did not tell.
    fn get(&self, ask: impl FnOnce() -> std::io::Result<Vec<(OsString, OsString)>>) -> Option<Arc<Variables>> {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match &*known {
            Some((_, Some(told))) => return Some(told.clone()),
            Some((at, None)) if at.elapsed() < SILENT => return None,
            _ => {}
        }
        let told = ask().ok().map(|all| Arc::new(all.into_iter().collect::<Variables>()));
        *known = Some((Instant::now(), told.clone()));
        told
    }

    /// What the shell has told, for those who cannot wait for it. Asks it on a thread that ends with its answer.
    fn known(&self, shell: &LoginShell) -> Option<Arc<Variables>> {
        // It is being asked while it is locked.
        let known = self.0.try_lock().ok()?;
        match &*known {
            Some((_, Some(told))) => return Some(told.clone()),
            Some((at, None)) if at.elapsed() < SILENT => return None,
            _ => {}
        }
        drop(known);
        let (theirs, shell) = (self.clone(), shell.clone());
        std::thread::spawn(move || theirs.get(|| shell.variables()));
        None
    }
}

pub struct Programs {
    /// The `kw` program.
    pub cli: PathBuf,
    /// Data folder of killerwhale.
    pub home: PathBuf,
    pub shell: LoginShell,
    /// What the user has set for their terminals, once somebody had to ask.
    pub theirs: Theirs,
}

impl Programs {
    /// Where agents that were started from here look for their settings, and whether that is certain.
    fn hooks_of_the_user(&self) -> (Hooks, bool) {
        let theirs = self.theirs.get(|| self.shell.variables());
        // What the shell has told is all there is: agents are started from it.
        let variable = |name: &str| match &theirs {
            Some(theirs) => theirs.get(OsStr::new(name)).cloned(),
            None => std::env::var_os(name),
        };
        (self.hooks_with(variable), theirs.is_some())
    }

    fn hooks_with(&self, variable: impl Fn(&str) -> Option<OsString>) -> Hooks {
        Hooks::of(variable, self.shell.home(), &self.cli, &self.home)
    }

    /// Their files may be somewhere else, and hooks in the wrong one would look as if they worked.
    fn uncertain(hooks: AgentHooks) -> AgentHooks {
        let kind = hooks.kind.id();
        let why = format!(
            "your shell did not tell where its settings are; run `kw hooks install {kind}` in a terminal instead"
        );
        AgentHooks { state: Err(why), ..hooks }
    }

    /// An application does not get what the user has set for their terminals. To ask starts a shell, so it is done once.
    fn theirs(&self) -> impl Fn(&str) -> Option<OsString> + use<> {
        let theirs = self.theirs.get(|| self.shell.variables()).unwrap_or_default();
        move |name| theirs.get(OsStr::new(name)).cloned()
    }

    fn is_in_a_usual_folder(&self, program: &str) -> bool {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let known = FOLDERS.iter().map(PathBuf::from);
        let own = HOME_FOLDERS.iter().map(|folder| self.shell.home().join(folder));
        std::env::split_paths(&path).chain(known).chain(own).any(|folder| folder.join(program).is_file())
    }
}

impl AgentPrograms for Programs {
    fn installed(&self) -> Vec<AgentKind> {
        let script = format!(
            r#"for name in "$@"; do command -v -- "$name" >/dev/null 2>&1 && printf '{FOUND}%s\n' "$name"; done; echo {FOUND}"#
        );
        let fish = format!("for name in $argv; command -q $name; and echo {FOUND}$name; end; echo {FOUND}");
        let programs = AgentKind::ALL.map(AgentKind::program);
        let output = run(&mut self.shell.script(&script, &fish, &programs), b"", SHELL_TIMEOUT);
        let output = output.unwrap_or_default();
        let output = String::from_utf8_lossy(&output);
        let found: Vec<_> = output.lines().filter_map(|line| line.trim().strip_prefix(FOUND)).collect();
        // The end of the list is missing when a startup file has replaced the shell, `exec tmux` for example.
        let is_complete = found.contains(&"");
        let is_there = |kind: &AgentKind| {
            if is_complete { found.contains(&kind.program()) } else { self.is_in_a_usual_folder(kind.program()) }
        };
        AgentKind::ALL.into_iter().filter(is_there).collect()
    }

    fn hooks(&self) -> Vec<AgentHooks> {
        let (hooks, is_certain) = self.hooks_of_the_user();
        let all = Hooks::SUPPORTED.into_iter().map(|kind| hooks.told(kind));
        all.map(|told| if is_certain { told } else { Self::uncertain(told) }).collect()
    }

    fn set_hooks(&self, kind: AgentKind, installed: bool) -> Option<AgentHooks> {
        let (hooks, is_certain) = self.hooks_of_the_user();
        if !is_certain {
            return Some(Self::uncertain(hooks.told(kind)));
        }
        let result = hooks.set(kind, installed);
        let told = hooks.told(kind);
        Some(match result {
            Ok(_) => told,
            Err(e) => AgentHooks { state: Err(e.to_string()), ..told },
        })
    }

    fn withdraw_hooks(&self) -> Vec<AgentHooks> {
        let (hooks, is_certain) = self.hooks_of_the_user();
        let withdraw = |kind| {
            let told = hooks.told(kind);
            if !is_certain {
                return Some(Self::uncertain(told));
            }
            hooks.withdraw(kind).err().map(|e| AgentHooks { state: Err(e.to_string()), ..told })
        };
        Hooks::SUPPORTED.into_iter().filter_map(withdraw).collect()
    }

    fn adds_hooks(&self) -> bool {
        // Whoever has another data folder tries something, and the settings of the agents belong to the usual one.
        // It has its old name until nobody uses it.
        [DATA, OLD_DATA].iter().any(|name| resolved(&self.home) == resolved(&self.shell.home().join(name)))
    }

    fn add_hooks(&self, running: &[AgentKind], with_installed: bool) -> bool {
        if !self.adds_hooks() {
            return true;
        }
        let (hooks, is_certain) = self.hooks_of_the_user();
        if !is_certain {
            return false;
        }
        let home = resolved(self.shell.home());
        let (inherited, usual) = (self.hooks_with(|name| std::env::var_os(name)), self.hooks_with(|_| None));
        // A folder outside of the home that whoever started us has set may be that of another home.
        let is_theirs = |kind: AgentKind| {
            let file = hooks.file(kind);
            let is_from = |other: &Hooks| other.file(kind) == file;
            resolved(&file).starts_with(&home) || is_from(&usual) || !is_from(&inherited)
        };
        let installed = if with_installed { self.installed() } else { Vec::new() };
        let is_wanted = |kind: &AgentKind| installed.contains(kind) || running.contains(kind);
        let kinds = Hooks::SUPPORTED.into_iter().filter(is_wanted).filter(|kind| is_theirs(*kind));
        // Whoever looks at the hooks of an agent is told why it has none. A file in a form we do not touch stays so.
        let may_pass = |added: &_| matches!(added, Err(HookError::Io(..) | HookError::Changed(_)));
        kinds.map(|kind| hooks.add(kind)).filter(may_pass).count() == 0
    }

    fn in_shell(&self, command: &[String]) -> Vec<String> {
        self.shell.wrap(command)
    }

    fn line(&self, line: &str) -> Vec<String> {
        self.shell.line(line)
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
            // Others can only be told in the user's own configuration. See `add_hooks`.
            _ => Vec::new(),
        }
    }

    fn resuming(&self, kind: AgentKind, conversation: &str, dir: &Path) -> String {
        let (home, own) = (self.shell.home(), |name: &str| std::env::var_os(name));
        // It is started in a login shell, so what that has set counts. A conversation of another profile stays there.
        let look = || match self.theirs.get(|| self.shell.variables()) {
            Some(theirs) => {
                let theirs = |name: &str| theirs.get(OsStr::new(name)).cloned();
                transcripts::resumed(&Folders { home, variable: &theirs }, conversation, dir)
            }
            None => transcripts::resumed(&Folders { home, variable: &own }, conversation, dir),
        };
        let found = if kind == AgentKind::Claude { look() } else { None };
        found.and_then(|found| found.into_string().ok()).unwrap_or_else(|| conversation.to_owned())
    }

    fn conversation(&self, kind: AgentKind, pid: u32, began: SystemTime, known: Option<&str>) -> Option<String> {
        if kind != AgentKind::Claude {
            return None;
        }
        let home = self.shell.home();
        let noted = |variable: &dyn Fn(&str) -> Option<OsString>| {
            claude::conversation(&Folders { home, variable }.claude(), pid, began, known)
        };
        // One that was told to use another folder is not found, and then it is as if we had not looked.
        noted(&|name| std::env::var_os(name)).or_else(|| {
            let theirs = self.theirs.known(&self.shell)?;
            noted(&|name| theirs.get(OsStr::new(name)).cloned())
        })
    }

    fn transcript(
        &self,
        kind: AgentKind,
        conversation: &str,
        whole: bool,
        each: &mut dyn FnMut(Record),
    ) -> Result<bool, String> {
        let home = self.shell.home();
        let own = |name: &str| std::env::var_os(name);
        Ok(transcripts::read(&Folders { home, variable: &own }, kind, conversation, whole, each)?
            || transcripts::read(&Folders { home, variable: &self.theirs() }, kind, conversation, whole, each)?)
    }

    fn transcript_state(&self, kind: AgentKind, conversation: &str) -> Option<u64> {
        let home = self.shell.home();
        let own = |name: &str| std::env::var_os(name);
        transcripts::state(&Folders { home, variable: &own }, kind, conversation)
            .or_else(|| transcripts::state(&Folders { home, variable: &self.theirs() }, kind, conversation))
    }

    fn limits(&self, kind: AgentKind, now: Millis) -> Result<Limits, String> {
        match kind {
            AgentKind::Codex => codex::limits(&self.shell, now),
            AgentKind::Grok => usage::grok(&self.shell, now),
            AgentKind::Opencode => usage::opencode(&self.shell, now),
            AgentKind::Copilot => usage::copilot(&self.shell, now),
            AgentKind::Claude => usage::claude(&self.shell, now),
            // Its terms do not allow other programs to ask the service behind it.
            AgentKind::Gemini => Err("it does not tell other programs".into()),
            AgentKind::Pi => Err("it has no plan of its own".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told() -> std::io::Result<Vec<(OsString, OsString)>> {
        Ok(vec![("CODEX_HOME".into(), "/data/codex".into())])
    }

    #[test]
    fn given_shell_that_did_not_answer_when_asking_again_then_it_gets_some_time_and_then_another_try() {
        // Given
        let silent = |ago| Theirs(Arc::new(Mutex::new(Some((Instant::now().checked_sub(ago).unwrap(), None)))));
        let (just_now, before) = (silent(Duration::ZERO), silent(SILENT));

        // When
        let found = [&just_now, &before].map(|theirs| theirs.get(told).map(|told| told.len()));
        let later = before.get(|| Err(std::io::ErrorKind::TimedOut.into())).map(|told| told.len());

        // Then
        assert_eq!((found, later), ([None, Some(1)], Some(1)));
    }
}
