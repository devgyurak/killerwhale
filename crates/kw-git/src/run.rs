//! Runs git with a time limit and an output cap, without inherited variables that select a repository.

use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use kw_app::ports::GitError;
use rustix::process::{Pid, Signal, kill_process_group};

/// Reads. Long enough for the first status of a large repository.
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Checkouts and snapshots, which may download LFS files.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(900);
const MAX_OUTPUT: usize = 256 * 1024 * 1024;
const MAX_ERROR: usize = 64 * 1024;
/// How long the output must be silent, after git has ended, to be considered complete.
const QUIET: Duration = Duration::from_millis(200);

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
    let stdout = Drain::start(child.stdout.take(), MAX_OUTPUT, done.clone());
    let stderr = Drain::start(child.stderr.take(), MAX_ERROR, done);
    let limit = if call.writes { WRITE_TIMEOUT } else { READ_TIMEOUT };
    let Some(status) = wait(&mut child, &finished, &stdout, limit)? else {
        stop(&mut child);
        return Err(GitError::TimedOut(name));
    };
    let ((stdout, complete), (stderr, _)) = (stdout.take(), stderr.take());
    if !complete {
        return Err(GitError::Failed { command: name, message: "output was too large or was cut off".into() });
    }
    Ok(Output { success: status.success(), stdout, stderr: String::from_utf8_lossy(&stderr).trim().to_owned() })
}

/// None when the time is up. The pipes normally close with git. A process that a hook left in the background keeps them
/// open, so once git is gone it is enough that nothing more arrives.
fn wait(
    child: &mut Child,
    finished: &mpsc::Receiver<()>,
    stdout: &Drain,
    limit: Duration,
) -> Result<Option<ExitStatus>, GitError> {
    let failed = |e: std::io::Error| GitError::Unavailable(e.to_string());
    let until = Instant::now() + limit;
    let (mut open, mut received) = (2, None);
    while open > 0 {
        match finished.recv_timeout(QUIET) {
            Ok(()) => open -= 1,
            Err(_) if Instant::now() >= until => return Ok(None),
            Err(_) => {
                let now = Some(stdout.received());
                if child.try_wait().map_err(failed)?.is_some() && received == now {
                    break;
                }
                received = now;
            }
        }
    }
    loop {
        match child.try_wait().map_err(failed)? {
            Some(status) => return Ok(Some(status)),
            None if Instant::now() >= until => return Ok(None),
            None => thread::sleep(Duration::from_millis(2)),
        }
    }
}

#[derive(Default)]
struct Kept {
    bytes: Vec<u8>,
    failed: bool,
}

/// Keeps up to the limit, discards the rest and reads to the end. git would block if we stopped reading.
struct Drain(Arc<Mutex<Kept>>);

impl Drain {
    fn start(pipe: Option<impl Read + Send + 'static>, limit: usize, done: mpsc::Sender<()>) -> Self {
        let kept = Arc::new(Mutex::new(Kept::default()));
        let own = kept.clone();
        thread::spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            if let Some(mut pipe) = pipe {
                loop {
                    let size = match pipe.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(size) => size,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => {
                            lock(&own).failed = true;
                            break;
                        }
                    };
                    let mut kept = lock(&own);
                    let room = limit.saturating_sub(kept.bytes.len()).min(size);
                    kept.bytes.extend_from_slice(&buffer[..room]);
                    kept.failed |= room < size;
                }
            }
            // After a timeout the receiver is gone and there is nobody to tell.
            let _ = done.send(());
        });
        Self(kept)
    }

    fn received(&self) -> usize {
        lock(&self.0).bytes.len()
    }

    /// What arrived, and whether that is all of it.
    fn take(&self) -> (Vec<u8>, bool) {
        let kept = std::mem::take(&mut *lock(&self.0));
        (kept.bytes, !kept.failed)
    }
}

fn lock(kept: &Mutex<Kept>) -> MutexGuard<'_, Kept> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stop(child: &mut Child) {
    if let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
        // The group may already be gone. The wait below reaps the child.
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let _ = child.wait();
}
