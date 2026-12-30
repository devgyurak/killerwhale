//! `sr settings`

use std::io::{IsTerminal, Read, Write};
use std::os::fd::AsFd;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use clap::Subcommand;
use kw_app::api::{FailureKind, Reply, Request};
use kw_app::backup::BackUp;
use kw_core::backup::{BRANCH, BackupView, Kept, LONGEST_PASSWORD, Readers, Secret, Shelf, date};
use kw_core::path::one_line;
use kw_core::settings::Difference;
use kw_ipc::ClientError;
use rustix::process::getpgrp;
use rustix::termios::{LocalModes, OptionalActions, QueueSelector, Termios, tcflush, tcgetattr, tcgetpgrp, tcsetattr};
use serde_json::json;
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::agents::ago;
use crate::{App, Result};

const NO_TERMINAL: &str = "the password is only read from a terminal";
/// The same password can have more bytes from one keyboard than from another.
const LONGEST: usize = 4 * LONGEST_PASSWORD;

#[derive(Subcommand)]
pub enum SettingsCommand {
    /// Show where the settings are backed up, and when that was the last time.
    Status,
    /// Put the settings, encrypted with a password, on a branch of a git repository. Asks for the password in the terminal.
    Backup {
        /// Address or folder of the repository, best a private one of your own. Needed the first time.
        #[arg(long, value_name = "ADDRESS")]
        to: Option<String>,
        /// Also back up later changes by themselves. The key goes into the keychain of the system, the password nowhere.
        #[arg(long)]
        auto: bool,
        /// Do not back up by itself any more. The backups stay where they are.
        #[arg(long, conflicts_with_all = ["to", "auto", "new_password"])]
        stop: bool,
        /// Choose another password from now on. Older backups still open with the old one.
        #[arg(long)]
        new_password: bool,
    },
    /// Take the settings of a backup, after showing what would change. Asks for the password in the terminal.
    Restore {
        /// The beginning of its id, as `--list` shows it. Defaults to the newest one.
        backup: Option<String>,
        /// Address or folder of the repository. Defaults to the one that is set up.
        #[arg(long, value_name = "ADDRESS")]
        from: Option<String>,
        /// Show what there is, and change nothing.
        #[arg(long)]
        list: bool,
        /// Do not ask before the settings are changed.
        #[arg(long)]
        yes: bool,
        /// Take back the last time that settings were restored.
        #[arg(long, conflicts_with_all = ["backup", "from", "list"])]
        undo: bool,
    },
}

/// The terminal as it was before a password is typed.
static BEFORE: Mutex<Option<Termios>> = Mutex::new(None);

fn before() -> MutexGuard<'static, Option<Termios>> {
    BEFORE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn put_back(before: &mut Option<Termios>) {
    if let Some(before) = before.take() {
        let stdin = std::io::stdin();
        // When a shell has taken it back, it has its own ways there, and whoever touches it from behind is stopped.
        if tcgetpgrp(&stdin).is_ok_and(|front| front != getpgrp()) {
            return;
        }
        // The terminal may be gone, or show nothing any more. Then waiting for it would take forever.
        let _ = tcflush(stdin.as_fd(), QueueSelector::IFlush);
        let _ = tcsetattr(stdin.as_fd(), OptionalActions::Now, &before);
    }
}

/// Puts the terminal back, whatever happens meanwhile.
struct Quiet;

impl Quiet {
    fn begin() -> Result<Self> {
        let stdin = std::io::stdin();
        let mut quiet = tcgetattr(&stdin)?;
        let mut before = before();
        if before.is_none() {
            *before = Some(quiet.clone());
        }
        quiet.local_modes.remove(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG);
        let begun = Self;
        // What was typed until then is no password. The terminal may show nothing just now, and `Flush` would wait for that,
        // while no signal could end this program.
        let done =
            tcsetattr(&stdin, OptionalActions::Now, &quiet).and_then(|()| tcflush(&stdin, QueueSelector::IFlush));
        drop(before);
        done?;
        Ok(begun)
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        put_back(&mut before());
    }
}

/// Whoever ends this program from outside gets a terminal that shows again what is typed. It stays until this program
/// ends: without it these signals would have no effect any more.
fn watch_signals() -> Result<()> {
    static IS_WATCHING: OnceLock<()> = OnceLock::new();
    if IS_WATCHING.set(()).is_err() {
        return Ok(());
    }
    let mut signals = Signals::new([SIGTERM, SIGHUP, SIGINT, SIGQUIT])?;
    std::thread::spawn(move || {
        for signal in signals.forever() {
            // Held until the end, so that no other question changes the terminal again.
            let mut before = before();
            put_back(&mut before);
            let _ = signal_hook::low_level::emulate_default_handler(signal);
        }
    });
    Ok(())
}

/// What was typed until Enter. None when the user gives up.
fn typed(mut input: impl Read) -> std::io::Result<Option<Secret>> {
    let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(LONGEST));
    let mut one = [0];
    loop {
        if input.read(&mut one)? == 0 {
            return Ok(None);
        }
        match one[0] {
            b'\r' | b'\n' => return Ok(std::str::from_utf8(&bytes).ok().map(|text| Secret::new(text.to_owned()))),
            // Ctrl+C and Ctrl+D. As signals they would leave the terminal without an echo.
            3 | 4 => return Ok(None),
            // Ctrl+U
            21 => bytes.clear(),
            8 | 127 => while bytes.pop().is_some_and(|byte| byte & 0xc0 == 0x80) {},
            byte if bytes.len() < LONGEST => bytes.push(byte),
            // Without its end it would be another password.
            _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "this is too long for a password")),
        }
    }
}

/// Shows nothing of what is typed. Never from an argument or a pipe: both can be seen by others.
fn password(question: &str) -> Result<Secret> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return Err(NO_TERMINAL.into());
    }
    watch_signals()?;
    let quiet = Quiet::begin()?;
    eprint!("{question}: ");
    let found = typed(stdin.lock());
    eprintln!();
    drop(quiet);
    found?.ok_or_else(|| "nothing was changed".into())
}

fn is_agreed(question: &str) -> Result<bool> {
    if !std::io::stdin().is_terminal() {
        return Err("nobody can be asked here; `--yes` changes the settings without a question".into());
    }
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn is_kind(error: &(dyn std::error::Error + 'static), kind: FailureKind) -> bool {
    matches!(error.downcast_ref(), Some(ClientError::Refused(failure)) if failure.kind == kind)
}

/// Why the password is needed although there is a key, such as when another computer has replaced it.
fn or_why_password<T>(done: Result<T>) -> Result<std::result::Result<T, String>> {
    match done {
        Ok(done) => Ok(Ok(done)),
        Err(error) if is_kind(error.as_ref(), FailureKind::NeedsPassword) => Ok(Err(error.to_string())),
        Err(error) => Err(error),
    }
}

fn told(view: &BackupView) -> String {
    let Some(repository) = &view.repository else {
        let why = view.trouble.as_ref().map(|why| format!("{}\n", one_line(why))).unwrap_or_default();
        return format!("{why}the settings are not backed up; `sr settings backup --to <address>` begins with it");
    };
    let mut lines = vec![format!("{repository}, branch {BRANCH}")];
    lines.push(match view.last {
        Some(last) if view.is_behind => format!("last backup {} ago; the settings have changed since", ago(last)),
        Some(last) => format!("last backup {} ago", ago(last)),
        None => "not backed up from here yet".to_owned(),
    });
    lines.push(
        if view.is_automatic { "changes are backed up by themselves" } else { "only when you say so" }.to_owned(),
    );
    lines.extend(view.trouble.as_ref().map(|why| format!("the last one failed: {}", one_line(why))));
    lines.join("\n")
}

fn change(it: &Difference) -> String {
    let value = |value: &Option<String>| value.clone().unwrap_or_else(|| "(usual)".to_owned());
    format!("    {}: {} \u{2192} {}", it.name, value(&it.from), value(&it.to))
}

fn changes(kept: &Kept) -> Vec<String> {
    let remark = kept.remark(std::env::consts::OS).map(|remark| format!("    {remark}"));
    kept.changes.iter().map(change).chain(remark).collect()
}

fn short(id: &str) -> &str {
    id.get(..10).unwrap_or(id)
}

fn line(kept: &Kept) -> String {
    format!("{}  {}  {}  {}", short(&kept.id), date(kept.made_at), one_line(&kept.computer), kept.summary())
}

fn listed(shelf: &Shelf) -> String {
    let closed = (shelf.closed > 0).then(|| format!("{} more were not opened with this password", shelf.closed));
    shelf.kept.iter().map(line).chain(closed).collect::<Vec<_>>().join("\n")
}

/// Folders are meant from here, not from where the daemon runs.
fn from_here(address: String) -> Result<String> {
    if address.is_empty() || address.starts_with(['-', '/']) || address.contains(':') {
        return Ok(address);
    }
    // The shell leaves this alone behind an equals sign.
    let home = address.strip_prefix("~/").and_then(|rest| Some(std::env::home_dir()?.join(rest)));
    Ok(std::path::absolute(home.unwrap_or_else(|| address.into()))?.to_string_lossy().into_owned())
}

impl App {
    fn backup_view(&mut self, request: &Request) -> Result<BackupView> {
        match self.ask(request)? {
            Reply::Backup(view) => Ok(*view),
            _ => Err("unexpected answer".into()),
        }
    }

    pub fn settings(&mut self, command: SettingsCommand) -> Result<()> {
        match command {
            SettingsCommand::Status => {
                let view = self.state()?.backup;
                self.show(&view, || told(&view))
            }
            SettingsCommand::Backup { stop: true, .. } => {
                let view = self.backup_view(&Request::StopBackups { forgets: false })?;
                self.show(&view, || told(&view))
            }
            SettingsCommand::Backup { to, auto, new_password, .. } => {
                self.back_up(to.map(from_here).transpose()?, auto, new_password)
            }
            SettingsCommand::Restore { undo: true, yes, .. } => {
                if !yes && !is_agreed("Take the settings from before the last time that others were restored?")? {
                    return Err("nothing was changed".into());
                }
                let view = self.backup_view(&Request::UndoRestore)?;
                self.show(&view, || "the settings from before are back; the same again takes that back".to_owned())
            }
            SettingsCommand::Restore { backup, from, list, yes, .. } => {
                self.restore(backup.as_deref(), from.map(from_here).transpose()?, list, yes)
            }
        }
    }

    fn back_up(&mut self, to: Option<String>, auto: bool, replaces_password: bool) -> Result<()> {
        let now = self.state()?.backup;
        let repository = to.or(now.repository.clone()).ok_or("name a repository with `--to`, best a private one")?;
        let is_new = now.repository.as_ref() != Some(&repository);
        if is_new && let Reply::Readers(readers) = self.ask(&Request::AskReaders { repository: repository.clone() })? {
            eprintln!("{}", readers.text());
            if readers != Readers::Invited {
                eprintln!("Everybody who sees it also sees the branch {BRANCH}, and it may start their CI.");
            }
        }
        let is_automatic = auto.then_some(true);
        let ask = BackUp { repository: Some(repository.clone()), password: None, is_automatic, replaces_password };
        // The key is in the keychain already.
        let has_key = now.is_automatic && !is_new && !replaces_password;
        let done = has_key.then(|| self.backup_view(&Request::BackUpSettings(ask.clone())));
        let view = match done.map(or_why_password).transpose()? {
            Some(Err(why)) => {
                eprintln!("{why}");
                None
            }
            done => done.and_then(std::result::Result::ok),
        };
        let view = match view {
            Some(view) => view,
            None => {
                let password = Some(self.password_for(&repository, replaces_password)?);
                self.backup_view(&Request::BackUpSettings(BackUp { password, ..ask }))?
            }
        };
        self.show(&view, || told(&view))
    }

    /// A new one is typed twice, because nobody can bring it back.
    fn password_for(&mut self, repository: &str, is_new: bool) -> Result<Secret> {
        let first = password(if is_new { "New password for the backups" } else { "Password for the backups" })?;
        let ask = Request::ListBackups { repository: Some(repository.to_owned()), password: first.clone() };
        let is_first = !is_new
            && match self.ask(&ask) {
                Ok(_) => false,
                Err(error) if is_kind(error.as_ref(), FailureKind::NotFound) => true,
                Err(error) => return Err(error),
            };
        if is_new || is_first {
            eprintln!("Nobody can tell you this password again, and without it the backups cannot be opened.");
            if password("The same once more")? != first {
                return Err("these are two different passwords; nothing was changed".into());
            }
        }
        Ok(first)
    }

    fn restore(&mut self, wanted: Option<&str>, from: Option<String>, is_list: bool, is_sure: bool) -> Result<()> {
        if from.is_none() && self.state()?.backup.repository.is_none() {
            return Err("name a repository with `--from`".into());
        }
        let password = password("Password for the backups")?;
        let ask = Request::ListBackups { repository: from.clone(), password: password.clone() };
        let Reply::Shelf(shelf) = self.ask(&ask)? else { return Err("unexpected answer".into()) };
        if is_list {
            return self.show(&shelf, || listed(&shelf));
        }
        let kept: Vec<_> =
            shelf.kept.iter().filter(|kept| wanted.is_none_or(|wanted| kept.id.starts_with(wanted))).collect();
        let kept = match (&kept[..], wanted) {
            ([], _) => return Err("there is no such backup; `--list` shows all".into()),
            ([_, _, ..], Some(_)) => return Err("several backups begin so".into()),
            ([kept, ..], _) => *kept,
        };
        if !kept.is_readable {
            return Err("a newer killerwhale has made this backup; update first".into());
        }
        if !kept.is_different() {
            return self.show(&json!({"restored": null}), || "the settings are like that already".to_owned());
        }
        if !is_sure {
            eprintln!("{}", line(kept).replace(char::is_control, "\u{fffd}"));
            for change in changes(kept) {
                eprintln!("{}", change.replace(char::is_control, "\u{fffd}"));
            }
            if !is_agreed("Change the settings like that?")? {
                return Err("nothing was changed".into());
            }
        }
        let request = Request::RestoreSettings { repository: from, password, backup: kept.id.clone() };
        self.backup_view(&request)?;
        self.show(&json!({"restored": kept}), || "restored; `sr settings restore --undo` takes it back".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use kw_app::api::Failure;

    use super::*;

    #[rstest]
    #[case::other_password(FailureKind::NeedsPassword, true)]
    #[case::no_network(FailureKind::Unavailable, false)]
    fn given_backup_that_was_refused_when_there_is_a_key_then_only_another_password_is_asked_for(
        #[case] kind: FailureKind,
        #[case] expected: bool,
    ) {
        // Given
        let refused: Result<()> = Err(ClientError::Refused(Failure::new(kind, "no")).into());

        // When
        let found = or_why_password(refused);

        // Then
        assert_eq!((found.is_ok_and(|found| found.is_err()), expected), (expected, expected));
    }

    #[rstest]
    #[case::plain(b"blue otter\r", Some("blue otter"))]
    #[case::corrected("a\u{e9}\u{7f}b\n".as_bytes(), Some("ab"))]
    #[case::begun_again(b"wrong\x15right\n", Some("right"))]
    #[case::given_up(b"blue\x03", None)]
    #[case::end(b"blue", None)]
    fn given_keys_when_reading_a_password_then_it_is_what_was_meant(
        #[case] keys: &[u8],
        #[case] expected: Option<&str>,
    ) {
        // Given
        let input = keys;

        // When
        let found = typed(input).unwrap();

        // Then
        assert_eq!(found, expected.map(|text| Secret::new(text.to_owned())));
    }

    #[test]
    fn given_password_that_is_too_long_when_reading_it_then_it_is_refused_and_not_cut() {
        // Given
        let keys = [b"a".repeat(4097), b"\n".to_vec()].concat();

        // When
        let found = typed(&keys[..]);

        // Then
        assert_eq!(found.unwrap_err().to_string(), "this is too long for a password");
    }
}
