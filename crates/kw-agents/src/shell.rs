//! Running programs the way the user's terminal finds them, and running anything with a time limit.

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use kw_core::environment::{is_basic, own_path};
use rustix::process::{Pid, Signal};

const MAX_OUTPUT: u64 = 4 << 20;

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

    /// Runs a script without a terminal. `script` is for POSIX shells, `fish` for fish.
    pub(crate) fn script(&self, script: &str, fish: &str, arguments: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command.env_clear().envs(std::env::vars().filter(|(name, _)| is_basic(name)));
        if let Ok(path) = std::env::var("PATH") {
            command.env("PATH", own_path(&path));
        }
        command.env("HOME", &self.home).current_dir(&self.home);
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
}

impl Drop for Group {
    fn drop(&mut self) {
        // Not reaped yet, so the number is still that of our group.
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = rustix::process::kill_process_group(Pid::from_child(&self.0), Signal::KILL);
            let _ = self.0.wait();
        }
    }
}

/// Standard output of a program that ends in time and succeeds.
pub(crate) fn run(command: &mut Command, input: &[u8], timeout: Duration) -> Result<Vec<u8>> {
    let mut group = Group::spawn(command)?;
    let (stdin, stdout) = (group.0.stdin.take(), group.0.stdout.take());
    let input = input.to_vec();
    // A program may end without reading its input.
    std::thread::spawn(move || stdin.map(|mut pipe| pipe.write_all(&input)));
    let (sender, output) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut read = Vec::new();
        let result = stdout.map_or(Ok(0), |pipe| pipe.take(MAX_OUTPUT).read_to_end(&mut read));
        let _ = sender.send(result.map(|_| read));
    });
    let until = Instant::now() + timeout;
    let output = output.recv_timeout(timeout).map_err(|_| Error::from(ErrorKind::TimedOut))??;
    loop {
        match group.0.try_wait()? {
            Some(status) if status.success() => return Ok(output),
            Some(status) => return Err(Error::other(format!("ended with {status}"))),
            None if Instant::now() >= until => return Err(ErrorKind::TimedOut.into()),
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}
