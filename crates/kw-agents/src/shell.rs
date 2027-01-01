//! Running programs the way the user's terminal finds them, and running anything with a time limit.

use std::ffi::OsString;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use kw_core::environment::{inherited, is_basic};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};

const MAX_OUTPUT: usize = 4 << 20;
/// Told apart from what startup files print.
const VARIABLES: &[u8] = b"killerwhale-variables:";

/// The shell of the user. It reads their whole configuration, where version managers put programs on the PATH.
#[derive(Debug, Clone)]
pub struct LoginShell {
    program: String,
    home: PathBuf,
}

impl LoginShell {
    /// `program` is what `SHELL` says.
    pub fn new(program: Option<String>, home: PathBuf) -> Self {
        let program = program.filter(|shell| {
            // Shells with a syntax of their own cannot run our scripts.
            matches!(shell.rsplit('/').next(), Some("bash" | "zsh" | "sh" | "dash" | "ksh" | "fish"))
        });
        Self { program: program.unwrap_or_else(|| "/bin/sh".into()), home }
    }

    pub fn of_user() -> Self {
        let home = std::env::home_dir().filter(|home| home.is_dir()).unwrap_or_else(|| "/".into());
        Self::new(std::env::var("SHELL").ok(), home)
    }

    /// Everything a program finds in its environment when the user starts it from a terminal. Takes as long as their
    /// startup files do.
    pub fn variables(&self) -> Result<Vec<(OsString, OsString)>> {
        let script = "printf 'killerwhale-variables:'; command env -0";
        let output = run(&mut self.script(script, script, &[]), b"", Duration::from_secs(15))?;
        let start = output.windows(VARIABLES.len()).rposition(|part| part == VARIABLES);
        let start = start.ok_or_else(|| Error::other("the shell of the user did not tell its variables"))?;
        let own = output[start + VARIABLES.len()..].split(|byte| *byte == 0);
        let pair = |own: &[u8]| {
            let at = own.iter().position(|byte| *byte == b'=')?;
            Some((OsString::from_vec(own[..at].to_vec()), OsString::from_vec(own[at + 1..].to_vec())))
        };
        Ok(own.filter_map(pair).collect())
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    fn name(&self) -> &str {
        self.program.rsplit('/').next().unwrap_or_default()
    }

    /// Command line that runs a program from this shell and leaves the shell behind when it ends.
    pub(crate) fn wrap(&self, command: &[String]) -> Vec<String> {
        // The program is an argument and never part of the script, so nothing in it is read as shell syntax. A program
        // that is suspended with Ctrl-Z comes back: there is no prompt yet to resume it from.
        let script = match self.name() {
            "fish" => "$argv; exec (status fish-path) -l",
            "bash" | "zsh" => r#""$@"; while [ -n "$(jobs -s)" ]; do fg; done; exec "$0" -l"#,
            _ => r#""$@"; exec "$0" -l"#,
        };
        let mut wrapped = vec![self.program.clone(), "-lic".into(), script.into()];
        if self.name() != "fish" {
            wrapped.push(self.program.clone());
        }
        wrapped.extend(command.iter().cloned());
        wrapped
    }

    /// The user has written it for this shell, so nothing in it is quoted.
    pub(crate) fn line(&self, line: &str) -> Vec<String> {
        vec![self.program.clone(), "-lic".into(), line.into()]
    }

    /// Runs a script without a terminal. `script` is for POSIX shells, `fish` for fish.
    pub(crate) fn script(&self, script: &str, fish: &str, arguments: &[&str]) -> Command {
        self.script_in(&self.home, script, fish, arguments)
    }

    /// The same, starting in `dir`.
    pub(crate) fn script_in(&self, dir: &Path, script: &str, fish: &str, arguments: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command.env_clear().envs(inherited(std::env::vars_os(), is_basic));
        command.env("HOME", &self.home).current_dir(dir);
        if self.name() == "fish" {
            command.args(["-lic", fish]).args(arguments);
        } else {
            command.args(["-lic", script, &self.program]).args(arguments);
        }
        command
    }
}

/// A child with its own process group, which is ended when this is dropped.
pub(crate) struct Group(pub(crate) Child);

impl Group {
    pub(crate) fn spawn(command: &mut Command) -> Result<Self> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0);
        command.spawn().map(Self)
    }

    /// Leaves the child for `end` to reap: until then nobody else can get the number of the group.
    pub(crate) fn has_ended(&self) -> Result<bool> {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        Ok(rustix::process::waitid(WaitId::Pid(Pid::from_child(&self.0)), options)?.is_some())
    }

    /// Ends the rest of the group, such as a program a startup file left in the background, and reaps the child.
    fn end(&mut self) -> Result<ExitStatus> {
        // Fails when only the ended child is left.
        let _ = rustix::process::kill_process_group(Pid::from_child(&self.0), Signal::KILL);
        self.0.wait()
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        // Reaped by `end` already, or still ours.
        if self.has_ended().is_ok() {
            let _ = self.end();
        }
    }
}

/// Standard output of a program that ends in time and succeeds. What it left in the background is ended, and does not
/// keep us waiting although it may hold the output open.
pub(crate) fn run(command: &mut Command, input: &[u8], timeout: Duration) -> Result<Vec<u8>> {
    let mut group = Group::spawn(command)?;
    let stdin = group.0.stdin.take();
    let mut stdout = group.0.stdout.take().ok_or_else(|| Error::other("no output"))?;
    let input = input.to_vec();
    // A program may end without reading its input.
    std::thread::spawn(move || stdin.map(|mut pipe| pipe.write_all(&input)));
    let until = Instant::now() + timeout;
    let mut read = Vec::new();
    let mut piece = [0; 16 * 1024];
    let mut open = true;
    loop {
        // Asked first: what it wrote before it ended is then in the pipe.
        let ended = group.has_ended()?;
        let wait = Timespec { tv_sec: 0, tv_nsec: if ended { 0 } else { 10_000_000 } };
        let mut ready = [PollFd::new(&stdout, PollFlags::IN)];
        let has_more = if open { poll(&mut ready, Some(&wait)).is_ok_and(|count| count > 0) } else { false };
        if has_more {
            let size = stdout.read(&mut piece)?;
            open = size > 0;
            read.extend_from_slice(&piece[..size]);
        } else if ended {
            break;
        } else if !open {
            std::thread::sleep(Duration::from_millis(5));
        }
        if read.len() > MAX_OUTPUT {
            return Err(Error::other("it printed too much"));
        }
        if Instant::now() >= until {
            return Err(ErrorKind::TimedOut.into());
        }
    }
    let status = group.end()?;
    if status.success() { Ok(read) } else { Err(Error::other(format!("ended with {status}"))) }
}
