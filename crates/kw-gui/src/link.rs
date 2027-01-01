//! The connection to the daemon. Everything here waits, so it runs on threads of its own.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kw_app::api::{Caller, Failure, FailureKind, FileAsk, Reply, Request, State, StreamEvent};
use kw_app::ports::WatchPaths;
use kw_core::id::{SessionId, WorkspaceId};
use kw_core::session::GridSize;
use kw_ipc::{Client, ClientError, Endpoint, TerminalMessage, TerminalStream};

use crate::versions::VERSION;

/// Messages of a terminal that may wait to be shown. The daemon notices when nobody takes them.
const QUEUE: usize = 64;
/// Changes of watched files that may wait to be seen. Older ones matter less than the newest.
const WATCH_QUEUE: usize = 16;
/// Keys and pastes that may wait for a program that does not read.
const MOST_TYPED: usize = 1024;

/// Reading and writing how the window looks takes a moment, and nobody notices when it does not work.
const LONGEST_LOOK: Duration = Duration::from_secs(10);
/// For something that holds an open file. Disks far away take their time.
const LONGEST_WRITE: Duration = Duration::from_secs(60);
/// For setting up a watch on a disk that may be far away.
const LONGEST_WATCH: Duration = Duration::from_secs(5);
/// For looking at the files of a worktree, which may wait for git.
const LONGEST_READ: Duration = Duration::from_secs(120);

/// What the window needs from a daemon.
pub trait Backend: Send + Sync + 'static {
    fn request(&self, request: Request) -> Result<Reply, Failure>;
    /// Hands over every state until the connection ends or `each` returns false. Returns why it ended.
    fn follow(&self, may_start: bool, each: &mut dyn FnMut(State) -> bool) -> Failure;
    fn attach(&self, session: &SessionId, size: Option<GridSize>) -> Result<Attached, Failure>;
    /// What the running daemon has said about itself. Empty when it cannot tell, None while nobody has talked to it.
    fn daemon_version(&self) -> Option<String>;
    /// Ends the daemon and starts one of this version. Without `ends_all` it is refused while a program runs in a terminal.
    fn restart_daemon(&self, ends_all: bool) -> Result<(), Failure>;
    /// Where the daemon keeps its files, when it can say.
    fn home(&self) -> Option<PathBuf> {
        None
    }
    /// Opens a watch for the paths of the workspace. It ends when the returned value is dropped.
    fn watch(&self, workspace: &WorkspaceId, paths: &WatchPaths) -> Result<Watch, Failure>;
}

/// What a watch says to the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchNews {
    Changed(Vec<PathBuf>),
    Closed,
}

/// An open watch at the daemon. Dropping it closes the connection and ends the watch there.
pub struct Watch {
    pub news: async_channel::Receiver<WatchNews>,
    close: Option<Box<dyn FnOnce() + Send>>,
    pub dropped: WatchPaths,
}

impl Watch {
    pub fn new(news: async_channel::Receiver<WatchNews>, close: impl FnOnce() + Send + 'static) -> Self {
        Self { news, close: Some(Box::new(close)), dropped: WatchPaths::default() }
    }

    pub fn with_dropped(mut self, dropped: WatchPaths) -> Self {
        self.dropped = dropped;
        self
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(close) = self.close.take() {
            close();
        }
    }
}

pub enum Output {
    Bytes(Vec<u8>),
    Event(StreamEvent),
    /// The connection is gone.
    Closed,
}

pub enum Typed {
    Bytes(Vec<u8>),
    Size(GridSize),
}

/// Sends to a terminal without waiting for it. The stream ends with the last copy of this.
#[derive(Clone)]
pub struct Keyboard {
    typed: SyncSender<Typed>,
    late: Late,
}

/// The newest size that had no place in the queue. It must arrive, unlike the ones before it.
type Late = Arc<Mutex<Option<GridSize>>>;

/// What was typed, in its order. It ends when nobody can type any more.
pub struct Keys {
    typed: Receiver<Typed>,
    late: Late,
}

impl Keys {
    fn late(&self) -> Option<Typed> {
        self.late.lock().unwrap_or_else(PoisonError::into_inner).take().map(Typed::Size)
    }

    /// Does not wait.
    pub fn try_next(&mut self) -> Option<Typed> {
        self.typed.try_recv().ok().or_else(|| self.late())
    }
}

impl Iterator for Keys {
    type Item = Typed;

    fn next(&mut self) -> Option<Typed> {
        self.try_next().or_else(|| self.typed.recv().ok())
    }
}

impl Keyboard {
    pub fn new() -> (Self, Keys) {
        let (typed, keys) = std::sync::mpsc::sync_channel(MOST_TYPED);
        let late = Late::default();
        (Self { typed, late: late.clone() }, Keys { typed: keys, late })
    }
}

impl crate::terminal::Wire for Keyboard {
    fn send(&self, bytes: Vec<u8>) {
        // Fails when the terminal has ended, which is shown anyway, or when its program has not read for so long that the
        // queue is full. Then nobody wants the keys that come now to arrive later.
        let _ = self.typed.try_send(Typed::Bytes(bytes));
    }

    fn resize(&self, size: GridSize) {
        // Held until the size is in one of the two places, so that the reader cannot miss it.
        let mut late = self.late.lock().unwrap_or_else(PoisonError::into_inner);
        let is_full = matches!(self.typed.try_send(Typed::Size(size)), Err(TrySendError::Full(_)));
        *late = is_full.then_some(size);
    }
}

pub struct Attached {
    pub size: GridSize,
    pub snapshot: Vec<u8>,
    pub output: async_channel::Receiver<Output>,
    pub keyboard: Keyboard,
}

/// The daemon of this user.
pub struct Daemon {
    pub endpoint: Endpoint,
    /// The `sr` program, which starts it.
    pub program: PathBuf,
    version: Mutex<Option<String>>,
}

fn failure(error: ClientError) -> Failure {
    match error {
        ClientError::Refused(failure) => failure,
        // Asking again does not help, and nothing stands in the way that somebody could confirm.
        ClientError::Unknown(_) => Failure::new(FailureKind::Invalid, error.to_string()),
        ClientError::Io(ref e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
            Failure::new(FailureKind::Timeout, t!("The request took too long"))
        }
        other => Failure::new(FailureKind::Unavailable, other.to_string()),
    }
}

impl Daemon {
    pub fn new(endpoint: Endpoint, program: PathBuf) -> Self {
        Self { endpoint, program, version: Mutex::default() }
    }

    fn connect(&self, may_start: bool) -> Result<Client, Failure> {
        let connect = || Client::connect(&self.endpoint, Caller::default());
        match connect() {
            Err(ClientError::NotRunning) if may_start => {
                self.start()?;
                connect().map_err(failure)
            }
            other => other.map_err(failure),
        }
    }

    /// Asks, and starts the daemon when it does not run.
    pub fn request_starting(&self, request: &Request) -> Result<Reply, Failure> {
        self.connect(true)?.request(request).map_err(failure)
    }

    fn start(&self) -> Result<(), Failure> {
        self.control(&["start"])
    }

    fn control(&self, what: &[&str]) -> Result<(), Failure> {
        let failed =
            |why: String| Failure::new(FailureKind::Unavailable, t!("cannot start the daemon: {why}", why = why));
        let mut command = Command::new(&self.program);
        command.arg("daemon").args(what).env("SEIREN_HOME", self.endpoint.home()).stdin(Stdio::null());
        // What the window was started with is in there already. Two names for two folders would be refused.
        command.env_remove("KILLERWHALE_HOME");
        let output = command.output().map_err(|e| failed(format!("{}: {e}", self.program.display())))?;
        let why = String::from_utf8_lossy(&output.stderr);
        if output.status.success() { Ok(()) } else { Err(failed(why.trim().to_owned())) }
    }
}

/// How long an answer may take.
fn longest(request: &Request) -> Option<Duration> {
    match request {
        Request::Ui | Request::SaveUi { .. } => Some(LONGEST_LOOK),
        Request::Files { ask: FileAsk::Look { .. }, .. } => Some(LONGEST_READ),
        // Nothing else can be done with the file meanwhile. When it is done after all, the next look finds that out.
        Request::Files {
            ask: FileAsk::Save { .. } | FileAsk::Move { .. } | FileAsk::Trash { .. } | FileAsk::Delete { .. },
            ..
        } => Some(LONGEST_WRITE),
        // Everything else may take as long as the work it asks for.
        _ => None,
    }
}

impl Backend for Daemon {
    fn request(&self, request: Request) -> Result<Reply, Failure> {
        let mut client = self.connect(false)?;
        if let Some(longest) = longest(&request) {
            client.wait_at_most(longest).map_err(failure)?;
        }
        client.request(&request).map_err(failure)
    }

    fn follow(&self, may_start: bool, each: &mut dyn FnMut(State) -> bool) -> Failure {
        let subscribed = self.connect(may_start).and_then(|client| {
            *self.version.lock().unwrap_or_else(PoisonError::into_inner) = Some(client.daemon_version.clone());
            client.subscribe().map_err(failure)
        });
        let mut states = match subscribed {
            Ok(states) => states,
            Err(failure) => return failure,
        };
        loop {
            match states.recv() {
                Ok(state) => {
                    if !each(state) {
                        return Failure::new(FailureKind::Conflict, t!("the window was closed"));
                    }
                }
                Err(error) => return failure(error),
            }
        }
    }

    fn daemon_version(&self) -> Option<String> {
        self.version.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn home(&self) -> Option<PathBuf> {
        Some(self.endpoint.home().to_path_buf())
    }

    fn restart_daemon(&self, ends_all: bool) -> Result<(), Failure> {
        // An update may have replaced it while this window went on. Everything would end for a daemon that differs again.
        let answer = Command::new(&self.program).arg("--version").stdin(Stdio::null()).output();
        let answer = answer.map_err(|e| {
            Failure::new(
                FailureKind::Unavailable,
                t!("cannot start {program}: {error}", program = self.program.display(), error = e),
            )
        })?;
        let answer = String::from_utf8_lossy(&answer.stdout);
        let version = answer.split_whitespace().next_back().unwrap_or(t!("unknown"));
        if version != VERSION {
            let why = t!(
                "`sr` is version {version} by now, and this window is {window}. Quit Seiren and open it again first",
                version = version,
                window = VERSION
            );
            return Err(Failure::new(FailureKind::Conflict, why));
        }
        self.control(if ends_all { &["restart", "--force"] } else { &["restart"] })
    }

    fn watch(&self, workspace: &WorkspaceId, paths: &WatchPaths) -> Result<Watch, Failure> {
        let client = self.connect(false)?;
        client.wait_at_most(LONGEST_WATCH).map_err(failure)?;
        let stream = client.watch(workspace.clone(), paths.folders.clone(), paths.files.clone()).map_err(failure)?;
        let (dropped_folders, dropped_files) = stream.dropped();
        let dropped = WatchPaths { folders: dropped_folders, files: dropped_files };
        let closer = stream.closer().map_err(failure)?;
        let (sender, news) = async_channel::bounded(WATCH_QUEUE);
        std::thread::spawn(move || {
            let mut stream = stream;
            loop {
                let news = match stream.recv() {
                    Ok(Some(paths)) => WatchNews::Changed(paths),
                    Ok(None) | Err(_) => WatchNews::Closed,
                };
                let is_last = matches!(news, WatchNews::Closed);
                if sender.send_blocking(news).is_err() || is_last {
                    return;
                }
            }
        });
        Ok(Watch::new(news, move || closer.close()).with_dropped(dropped))
    }

    fn attach(&self, session: &SessionId, size: Option<GridSize>) -> Result<Attached, Failure> {
        let mut stream = self.connect(false)?.attach(session.clone(), size).map_err(failure)?;
        let (keyboard, keys) = Keyboard::new();
        let (sender, output) = async_channel::bounded(QUEUE);
        let writer = stream.writer.clone();
        std::thread::spawn(move || {
            for typed in keys {
                let sent = match typed {
                    Typed::Bytes(bytes) => writer.write(&bytes),
                    Typed::Size(size) => writer.resize(size),
                };
                if sent.is_err() {
                    break;
                }
            }
            writer.close();
        });
        let (size, snapshot) = (stream.size, std::mem::take(&mut stream.snapshot));
        std::thread::spawn(move || read(&mut stream, &sender));
        Ok(Attached { size, snapshot, output, keyboard })
    }
}

fn read(stream: &mut TerminalStream, sender: &async_channel::Sender<Output>) {
    loop {
        let message = match stream.recv() {
            Ok(Some(TerminalMessage::Output(bytes))) => Output::Bytes(bytes),
            Ok(Some(TerminalMessage::Event(event))) => Output::Event(event),
            Ok(None) | Err(_) => Output::Closed,
        };
        let is_last = matches!(message, Output::Closed);
        if sender.send_blocking(message).is_err() || is_last {
            return;
        }
    }
}

/// Runs something that waits, and gives its result to the window.
pub fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> async_channel::Receiver<T> {
    let (sender, result) = async_channel::bounded(1);
    std::thread::spawn(move || drop(sender.send_blocking(work())));
    result
}

pub type Shared = Arc<dyn Backend>;

#[cfg(test)]
mod tests {
    use kw_core::id::WorkspaceId;
    use rstest::rstest;

    use super::*;
    use crate::terminal::Wire;

    #[rstest]
    #[case::moving(FileAsk::Move { from: "a".into(), to: "b".into() }, Some(60))]
    #[case::to_the_trash(FileAsk::Trash { path: "a".into() }, Some(60))]
    #[case::deleting(FileAsk::Delete { path: "a".into() }, Some(60))]
    #[case::looking(FileAsk::Look { folders: Vec::new(), files: Vec::new() }, Some(120))]
    #[case::copying_a_large_file(FileAsk::Copy { path: "a".into() }, None)]
    #[case::bringing_a_large_folder(FileAsk::Bring { from: "/a".into(), into: "b".into() }, None)]
    fn given_request_for_a_file_when_the_daemon_does_not_answer_then_an_open_file_is_not_held_forever(
        #[case] ask: FileAsk,
        #[case] seconds: Option<u64>,
    ) {
        // Given
        let request = Request::Files { workspace: WorkspaceId::new("ws_1"), ask };

        // When
        let longest = longest(&request);

        // Then
        assert_eq!(longest, seconds.map(Duration::from_secs));
    }

    /// A `sr` of this version, which writes down what else it is asked to do.
    fn daemon_with(version: &str, dir: &std::path::Path) -> Daemon {
        use std::os::unix::fs::PermissionsExt;

        let program = dir.join("sr");
        let asked = dir.join("asked");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'sr {version}'; else echo \"$@\" >> '{}'; fi\n",
            asked.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Linux starts no file that somebody writes. A test that starts a program right now has this one open until then.
        let is_busy = |e: std::io::Error| e.kind() == std::io::ErrorKind::ExecutableFileBusy;
        while Command::new(&program).arg("--version").output().is_err_and(is_busy) {
            std::thread::yield_now();
        }
        Daemon::new(Endpoint::new(dir), program)
    }

    #[test]
    fn given_socket_that_times_out_when_mapping_its_error_then_it_says_the_request_took_too_long() {
        use std::io::Read as _;

        // Given
        let (_sender, mut receiver) = std::os::unix::net::UnixStream::pair().unwrap();
        receiver.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
        let mut byte = [0u8; 1];

        // When
        let error = receiver.read(&mut byte).unwrap_err();
        let failure = failure(ClientError::Io(error));

        // Then
        assert_eq!(failure.kind, FailureKind::Timeout);
        assert_eq!(failure.message, t!("The request took too long"));
    }

    #[rstest]
    #[case::same(VERSION, true, Some("daemon restart --force\n"))]
    #[case::same_with_nothing_to_end(VERSION, false, Some("daemon restart\n"))]
    #[case::replaced_by_an_update("99.0.0", true, None)]
    fn given_program_beside_the_window_when_restarting_the_daemon_then_only_one_of_this_version_is_used(
        #[case] version: &str,
        #[case] ends_all: bool,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let daemon = daemon_with(version, dir.path());

        // When
        let result = daemon.restart_daemon(ends_all);

        // Then
        let asked = std::fs::read_to_string(dir.path().join("asked")).ok();
        assert_eq!((result.is_ok(), asked.as_deref()), (expected.is_some(), expected));
    }

    #[test]
    fn given_program_that_does_not_read_when_typing_on_then_the_queue_ends_but_the_newest_size_arrives() {
        // Given
        let (keyboard, mut keys) = Keyboard::new();
        let sizes = [GridSize { cols: 80, rows: 24 }, GridSize { cols: 100, rows: 30 }];

        // When
        (0..5000).for_each(|_| keyboard.send(b"x".to_vec()));
        sizes.into_iter().for_each(|size| keyboard.resize(size));

        // Then
        let arrived: Vec<_> = std::iter::from_fn(|| keys.try_next()).collect();
        let (last, letters) = arrived.split_last().unwrap();
        assert_eq!(letters.len(), 1024);
        assert!(matches!(last, Typed::Size(GridSize { cols: 100, rows: 30 })));
    }
}
