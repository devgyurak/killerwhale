//! Runs git with a time limit and an output cap, without inherited variables that select a repository.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{ErrorKind, Read, Result, Write};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use kw_app::ports::GitError;
use kw_core::environment::is_for_git;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

/// Reads. Long enough for the first status of a large repository.
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Checkouts and snapshots, which may download LFS files.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(900);
/// How long git may take to put things in order.
const GOODBYE: Duration = Duration::from_secs(2);
const MAX_OUTPUT: usize = 256 * 1024 * 1024;
const MAX_ERROR: usize = 64 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Invocation<'a> {
    pub dir: Option<&'a Path>,
    pub args: Vec<OsString>,
    pub env: Vec<(&'static str, OsString)>,
    pub input: Option<Vec<u8>>,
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

    pub fn args(mut self, args: &[&str]) -> Self {
        self.args.extend(args.iter().map(OsString::from));
        self
    }

    /// The command, without the options of git itself.
    pub fn name(&self) -> String {
        let mut args = self.args.iter().map(|arg| arg.to_string_lossy());
        while let Some(arg) = args.next() {
            if arg == "-c" {
                args.next();
            } else if !arg.starts_with('-') {
                return arg.into_owned();
            }
        }
        String::new()
    }

    pub fn env(mut self, key: &'static str, value: impl AsRef<OsStr>) -> Self {
        self.env.push((key, value.as_ref().to_owned()));
        self
    }
}

pub struct Output {
    pub success: bool,
    /// None when it was ended by a signal.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

pub fn run(
    program: &OsStr,
    base_env: &[(String, OsString)],
    write_limit: Duration,
    call: Invocation<'_>,
) -> std::result::Result<Output, GitError> {
    run_until(program, base_env, write_limit, &AtomicBool::new(false), call)
}

/// Also gives up when `is_ended`.
pub fn run_until(
    program: &OsStr,
    base_env: &[(String, OsString)],
    write_limit: Duration,
    is_ended: &AtomicBool,
    call: Invocation<'_>,
) -> std::result::Result<Output, GitError> {
    let name = call.name();
    let mut command = Command::new(program);
    for (key, _) in std::env::vars_os() {
        let text = key.to_string_lossy();
        if text.starts_with("GIT_") && !is_for_git(&text) {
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
    let input = if call.input.is_some() { Stdio::piped() } else { Stdio::null() };
    command.args(&call.args).stdin(input).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let mut child = command.spawn().map_err(|e| match call.dir.filter(|dir| !dir.is_dir()) {
        // The system says the same as when there is no git.
        Some(dir) => GitError::Unavailable(format!("the folder {} is gone", dir.display())),
        None => GitError::Unavailable(e.to_string()),
    })?;
    if let (Some(mut pipe), Some(input)) = (child.stdin.take(), call.input) {
        // On its own thread, because git may write before it has read everything. It ends with git, which holds the other
        // end, and a failure to write shows in what git does.
        thread::spawn(move || pipe.write_all(&input));
    }

    let limit = if call.writes { write_limit } else { READ_TIMEOUT };
    // They stay open until it has ended: who writes something at the end must not fail because of that.
    let mut streams = [Stream::new(child.stdout.take(), MAX_OUTPUT), Stream::new(child.stderr.take(), MAX_ERROR)];
    let Some(status) =
        collect(&mut child, &mut streams, limit, is_ended).map_err(|e| GitError::Unavailable(e.to_string()))?
    else {
        stop(&mut child);
        return Err(GitError::TimedOut(name));
    };
    let [stdout, stderr] = streams;
    if stdout.is_cut_off {
        return Err(GitError::Failed { command: name, message: "output was too large".into() });
    }
    let stderr = String::from_utf8_lossy(&stderr.bytes);
    // Some commands add all of their options, which say nothing about what went wrong.
    let stderr = stderr.split("\nusage: ").next().unwrap_or_default().trim().to_owned();
    Ok(Output { success: status.success(), code: status.code(), stdout: stdout.bytes, stderr })
}

/// Keeps up to the limit and discards the rest. git would block if we stopped reading.
struct Stream {
    pipe: Option<File>,
    bytes: Vec<u8>,
    limit: usize,
    is_cut_off: bool,
}

impl Stream {
    fn new(pipe: Option<impl Into<OwnedFd>>, limit: usize) -> Self {
        Self { pipe: pipe.map(|pipe| File::from(pipe.into())), bytes: Vec::new(), limit, is_cut_off: false }
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<()> {
        let Some(pipe) = &mut self.pipe else { return Ok(()) };
        let size = match pipe.read(buffer) {
            Err(e) if e.kind() == ErrorKind::Interrupted => return Ok(()),
            size => size?,
        };
        if size == 0 {
            self.pipe = None;
        }
        let room = self.limit.saturating_sub(self.bytes.len()).min(size);
        self.bytes.extend_from_slice(&buffer[..room]);
        self.is_cut_off |= room < size;
        Ok(())
    }
}

/// None when the time is up, or when nobody wants it any more. The pipes normally close with git. A process that a hook left in the background keeps them
/// open. What git wrote is in the pipe once it has ended, so then it is enough to read until the pipe is empty.
fn collect(
    child: &mut Child,
    streams: &mut [Stream; 2],
    limit: Duration,
    is_ended: &AtomicBool,
) -> Result<Option<ExitStatus>> {
    let until = Instant::now() + limit;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        // Asked before looking at the pipes, never after.
        let status = child.try_wait()?;
        let wait = if status.is_some() { Duration::ZERO } else { Duration::from_millis(20) };
        let ready = ready(streams, wait)?;
        for (stream, _) in streams.iter_mut().zip(ready).filter(|(_, is_ready)| *is_ready) {
            stream.read(&mut buffer)?;
        }
        if let (Some(status), [false, false]) = (status, ready) {
            return Ok(Some(status));
        }
        if Instant::now() >= until || is_ended.load(Ordering::Relaxed) {
            return Ok(None);
        }
        if streams.iter().all(|stream| stream.pipe.is_none()) {
            thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Which of them can be read without waiting.
fn ready(streams: &[Stream; 2], wait: Duration) -> Result<[bool; 2]> {
    let open = streams.iter().enumerate().filter_map(|(at, stream)| Some((at, stream.pipe.as_ref()?)));
    let (places, mut polled): (Vec<_>, Vec<_>) = open.map(|(at, pipe)| (at, PollFd::new(pipe, PollFlags::IN))).unzip();
    let mut ready = [false; 2];
    if polled.is_empty() {
        return Ok(ready);
    }
    let wait = Timespec { tv_sec: 0, tv_nsec: wait.subsec_nanos().into() };
    loop {
        match poll(&mut polled, Some(&wait)) {
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
            Ok(_) => break,
        }
    }
    for (at, polled) in places.into_iter().zip(&polled) {
        ready[at] = !polled.revents().is_empty();
    }
    Ok(ready)
}

/// git takes its locks away when it is asked to end, and what it leaves behind would stay in the way of the next one.
fn stop(child: &mut Child) {
    let pid = Pid::from_child(child);
    let until = Instant::now() + GOODBYE;
    // The group may already be gone.
    let _ = kill_process_group(pid, Signal::TERM);
    // Its helpers may have locks as well, and end later. Whoever is left in the group keeps its number from being given to
    // another one.
    loop {
        if !matches!(child.try_wait(), Ok(None)) && test_kill_process_group(pid).is_err() {
            return;
        }
        // The group was there right now, so its number is not somebody else's.
        if Instant::now() >= until {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let _ = kill_process_group(pid, Signal::KILL);
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[test]
    fn given_background_process_that_holds_the_output_when_running_then_all_of_it_arrives_without_waiting() {
        // Given
        let folder = tempfile::tempdir().unwrap();
        let script = "sleep 60 & echo $! > pid; head -c 3000000 /dev/zero; echo late >&2";

        // When
        let output = run(OsStr::new("/bin/sh"), &[], WRITE_TIMEOUT, Invocation::read(folder.path(), &["-c", script]));

        // Then
        let output = output.unwrap();
        assert_eq!((output.success, output.stdout.len(), output.stderr.as_str()), (true, 3_000_000, "late"));
        let left = std::fs::read_to_string(folder.path().join("pid")).unwrap();
        assert!(Command::new("kill").arg(left.trim()).status().unwrap().success(), "it waited for the process");
    }

    fn wait_for(file: &Path) {
        let began = Instant::now();
        while !file.exists() {
            assert!(began.elapsed() < Duration::from_secs(20), "{} is not there", file.display());
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[rstest]
    #[case::itself("trap 'rm lock; exit 1' TERM; touch lock; echo > ready; while :; do sleep 0.01; done")]
    #[case::helper(
        "(trap 'sleep 0.3; rm lock; exit 1' TERM; touch lock; echo > ready; while :; do sleep 0.01; done) & wait"
    )]
    fn given_command_with_a_lock_when_nobody_waits_for_it_any_more_then_it_can_take_the_lock_away(
        #[case] script: &str,
    ) {
        // Given
        let folder = tempfile::tempdir().unwrap();
        let is_ended = AtomicBool::new(false);

        // When
        thread::scope(|scope| {
            scope.spawn(|| {
                let call = Invocation::read(folder.path(), &["-c", script]);
                run_until(OsStr::new("/bin/sh"), &[], WRITE_TIMEOUT, &is_ended, call).err().unwrap();
            });
            wait_for(&folder.path().join("ready"));
            is_ended.store(true, Ordering::Relaxed);
        });

        // Then
        assert!(!folder.path().join("lock").exists());
    }

    /// `git diff` does so in a folder that is no repository any more, as while a worktree is being deleted.
    #[test]
    fn given_command_that_fails_with_all_of_its_options_when_running_then_only_the_reason_is_kept() {
        // Given
        let folder = tempfile::tempdir().unwrap();
        let ceiling = [("GIT_CEILING_DIRECTORIES".to_owned(), folder.path().as_os_str().to_owned())];
        let call = Invocation::read(folder.path(), &["diff", "--numstat", "HEAD"]);

        // When
        let output = run(OsStr::new("git"), &ceiling, WRITE_TIMEOUT, call).unwrap();

        // Then
        assert!(!output.success);
        assert!(output.stderr.starts_with("warning: Not a git repository"), "{}", output.stderr);
        assert_eq!(output.stderr.lines().count(), 1, "{}", output.stderr);
    }
}
