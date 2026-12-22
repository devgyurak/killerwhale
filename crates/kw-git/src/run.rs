//! Runs git with a time limit and an output cap, without inherited variables that select a repository.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use kw_app::ports::GitError;
use rustix::process::{Pid, Signal, kill_process_group};

/// Reads. Long enough for the first status of a large repository.
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Checkouts and snapshots, which may download LFS files.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(900);
const MAX_OUTPUT: u64 = 256 * 1024 * 1024;
const MAX_ERROR: u64 = 64 * 1024;

/// Only what serves authentication and configuration is inherited. A leftover GIT_DIR could change another repository.
const KEPT_ENV: &[&str] =
    &["GIT_ASKPASS", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM", "GIT_EXEC_PATH", "GIT_SSH", "GIT_SSH_COMMAND"];

#[derive(Debug, Clone, Default)]
pub struct Invocation<'a> {
    pub dir: Option<&'a Path>,
    pub args: Vec<OsString>,
    pub env: Vec<(&'static str, OsString)>,
    pub writes: bool,
}

impl<'a> Invocation<'a> {
    pub fn read(dir: &'a Path, args: &[&str]) -> Self {
        Self { dir: Some(dir), args: args.iter().map(OsString::from).collect(), ..Default::default() }
    }

    pub fn write(dir: &'a Path, args: &[&str]) -> Self {
        Self { writes: true, ..Self::read(dir, args) }
    }

    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.args.push(arg.as_ref().to_owned());
        self
    }

    pub fn env(mut self, key: &'static str, value: impl AsRef<OsStr>) -> Self {
        self.env.push((key, value.as_ref().to_owned()));
        self
    }
}

pub struct Output {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

pub fn run(program: &OsStr, base_env: &[(String, OsString)], call: Invocation<'_>) -> Result<Output, GitError> {
    let name = call.args.first().map(|a| a.to_string_lossy().into_owned()).unwrap_or_default();
    let mut command = Command::new(program);
    for (key, _) in std::env::vars_os() {
        let text = key.to_string_lossy();
        if text.starts_with("GIT_") && !KEPT_ENV.contains(&text.as_ref()) {
            command.env_remove(&key);
        }
    }
    command.envs(base_env.iter().map(|(k, v)| (k, v)));
    command.env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
    if !call.writes {
        // Do not compete with the user's own git for index.lock.
        command.env("GIT_OPTIONAL_LOCKS", "0");
    }
    command.envs(call.env.iter().map(|(k, v)| (*k, v)));
    if let Some(dir) = call.dir {
        command.current_dir(dir);
    }
    command.args(&call.args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let mut child = command.spawn().map_err(|e| GitError::Unavailable(e.to_string()))?;

    let (done, finished) = mpsc::channel();
    let stdout = drain(child.stdout.take(), MAX_OUTPUT, done.clone());
    let stderr = drain(child.stderr.take(), MAX_ERROR, done);
    let limit = if call.writes { WRITE_TIMEOUT } else { READ_TIMEOUT };
    // Both pipes close once git and its children have finished writing.
    let closed = finished.recv_timeout(limit).and_then(|()| finished.recv_timeout(limit));
    if closed.is_err() {
        stop(&mut child);
        return Err(GitError::TimedOut(name));
    }
    let status = child.wait().map_err(|e| GitError::Unavailable(e.to_string()))?;
    let (stdout, complete) = stdout.join().unwrap_or_default();
    let (stderr, _) = stderr.join().unwrap_or_default();
    if !complete {
        return Err(GitError::Failed { command: name, message: "output was too large or was cut off".into() });
    }
    Ok(Output { success: status.success(), stdout, stderr: String::from_utf8_lossy(&stderr).trim().to_owned() })
}

/// Keeps up to the limit, discards the rest and reads to the end. git would block if we stopped reading.
fn drain(
    pipe: Option<impl Read + Send + 'static>,
    limit: u64,
    done: mpsc::Sender<()>,
) -> thread::JoinHandle<(Vec<u8>, bool)> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let complete = pipe.is_some_and(|mut pipe| {
            let read = pipe.by_ref().take(limit).read_to_end(&mut kept);
            let rest = std::io::copy(&mut pipe, &mut std::io::sink());
            read.is_ok() && matches!(rest, Ok(0))
        });
        // After a timeout the receiver is gone and there is nobody to tell.
        let _ = done.send(());
        (kept, complete)
    })
}

fn stop(child: &mut Child) {
    if let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
        // The group may already be gone. The wait below reaps the child.
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let _ = child.wait();
}
