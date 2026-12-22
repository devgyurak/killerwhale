//! Starts a program on its own pseudo-terminal.

#![allow(unsafe_code, reason = "making the terminal the child's controlling terminal happens between fork and exec")]

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::{Mutex, PoisonError};

use kw_app::ports::{TerminalError, TerminalSpec};
use kw_core::session::GridSize;
use rustix::fs::{Mode, OFlags};
use rustix::pty::OpenptFlags;
use rustix::termios::Winsize;

/// Variables of the terminal or tool killerwhale was started from. A child that saw them would report to the
/// wrong application. `ORCA_` in particular must not leak: Orca's hooks would claim our agents.
/// Our own are dropped too: a daemon started inside a terminal would pass that terminal's identity to all others.
const FOREIGN: &[&str] = &[
    "ORCA_",
    "KILLERWHALE_",
    "GHOSTTY_",
    "KITTY_",
    "WEZTERM_",
    "ITERM_",
    "TMUX",
    "ZELLIJ",
    "VSCODE_",
    // Markers of the running agent. Its settings, such as CLAUDE_CODE_USE_BEDROCK, belong to the user and stay.
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_",
    "CLAUDE_CODE_SESSION_",
    "CLAUDE_CODE_MESSAGING_",
];
const FOREIGN_EXACT: &[&str] = &[
    "TERM_SESSION_ID",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TERMINFO",
    "STY",
    "WINDOWID",
    "COLUMNS",
    "LINES",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_PID",
    "LC_TERMINAL",
    "LC_TERMINAL_VERSION",
    "__CFBundleIdentifier",
];

static SPAWN: Mutex<()> = Mutex::new(());

pub(crate) struct Pty {
    pub(crate) master: OwnedFd,
    pub(crate) child: Child,
}

fn foreign(name: &str) -> bool {
    FOREIGN_EXACT.contains(&name) || FOREIGN.iter().any(|prefix| name.starts_with(prefix))
}

fn login_shell() -> OsString {
    std::env::var_os("SHELL").filter(|shell| !shell.is_empty()).unwrap_or_else(|| "/bin/sh".into())
}

fn command(spec: &TerminalSpec) -> Command {
    let mut command = match spec.command.split_first() {
        Some((program, args)) => {
            let mut command = Command::new(program);
            command.args(args);
            command
        }
        None => {
            let mut command = Command::new(login_shell());
            command.arg("-l");
            command
        }
    };
    for (name, _) in std::env::vars_os() {
        if foreign(&name.to_string_lossy()) {
            command.env_remove(name);
        }
    }
    command
        .current_dir(&spec.cwd)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", "killerwhale")
        .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"))
        .envs(spec.env.iter().map(|(k, v)| (k, v)));
    command
}

pub(crate) fn winsize(size: GridSize) -> Winsize {
    Winsize { ws_row: size.rows, ws_col: size.cols, ws_xpixel: 0, ws_ypixel: 0 }
}

fn open(size: GridSize) -> io::Result<(OwnedFd, File)> {
    let master = rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    // Not every system can set this while opening, so `start` holds SPAWN: two terminals opened at once would
    // otherwise keep each other's descriptor and never see the other end close.
    rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)?;
    rustix::pty::grantpt(&master)?;
    rustix::pty::unlockpt(&master)?;
    let name = rustix::pty::ptsname(&master, Vec::new())?;
    let slave = rustix::fs::open(name, OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC, Mode::empty())?;
    rustix::termios::tcsetwinsize(&slave, winsize(size))?;
    let flags = rustix::fs::fcntl_getfl(&master)?;
    rustix::fs::fcntl_setfl(&master, flags | OFlags::NONBLOCK)?;
    Ok((master, File::from(slave)))
}

pub(crate) fn start(spec: &TerminalSpec) -> Result<Pty, TerminalError> {
    let program = spec.command.first().cloned().unwrap_or_else(|| login_shell().to_string_lossy().into_owned());
    let spawn = |message: String| TerminalError::Spawn { program: program.clone(), message };
    // exec reports a missing folder and a missing program with the same error.
    match std::fs::metadata(&spec.cwd) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(spawn(format!("not a folder: {}", spec.cwd.display()))),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(spawn(format!("folder does not exist: {}", spec.cwd.display())));
        }
        Err(e) => return Err(spawn(format!("{}: {e}", spec.cwd.display()))),
    }
    let _one_at_a_time = SPAWN.lock().unwrap_or_else(PoisonError::into_inner);
    let (master, slave) = open(spec.size).map_err(|e| spawn(e.to_string()))?;
    let clone = || slave.try_clone().map_err(|e| spawn(e.to_string()));
    let mut command = command(spec);
    command.stdin(clone()?).stdout(clone()?).stderr(clone()?);
    // SAFETY: Only async-signal-safe system calls run between fork and exec: setsid and one ioctl. Nothing allocates.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())?;
            Ok(())
        });
    }
    let child = command.spawn().map_err(|e| spawn(e.to_string()))?;
    Ok(Pty { master, child })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_variables_of_other_apps_when_filtering_then_only_those_are_dropped() {
        // Given
        let names = [
            "ORCA_PANE_KEY",
            "TMUX_PANE",
            "TERM_PROGRAM",
            "CLAUDECODE",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_USE_BEDROCK",
            "PATH",
            "HOME",
            "TERM",
            "KILLERWHALE_HOME",
        ];

        // When
        let kept: Vec<_> = names.into_iter().filter(|name| !foreign(name)).collect();

        // Then
        assert_eq!(kept, ["CLAUDE_CODE_USE_BEDROCK", "PATH", "HOME", "TERM"]);
    }
}
