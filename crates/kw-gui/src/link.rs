//! The connection to the daemon. Everything here waits, so it runs on threads of its own.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kw_app::api::{Caller, Failure, FailureKind, FileAsk, Reply, Request, State, StreamEvent};
use kw_core::id::SessionId;
use kw_core::session::GridSize;
use kw_ipc::{Client, ClientError, Endpoint, TerminalMessage, TerminalStream};

/// Messages of a terminal that may wait to be shown. The daemon notices when nobody takes them.
const QUEUE: usize = 64;
/// Keys and pastes that may wait for a program that does not read.
const MOST_TYPED: usize = 1024;

/// Reading and writing how the window looks takes a moment, and nobody notices when it does not work.
const LONGEST_LOOK: Duration = Duration::from_secs(10);
/// For a file. Disks far away take their time.
const LONGEST_WRITE: Duration = Duration::from_secs(60);

/// What the window needs from a daemon.
pub trait Backend: Send + Sync + 'static {
    fn request(&self, request: Request) -> Result<Reply, Failure>;
    /// Hands over every state until the connection ends or `each` returns false. Returns why it ended.
    fn follow(&self, may_start: bool, each: &mut dyn FnMut(State) -> bool) -> Failure;
    fn attach(&self, session: &SessionId, size: Option<GridSize>) -> Result<Attached, Failure>;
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
    /// The `kw` program, which starts it.
    pub program: PathBuf,
}

fn failure(error: ClientError) -> Failure {
    match error {
        ClientError::Refused(failure) => failure,
        other => Failure::new(FailureKind::Unavailable, other.to_string()),
    }
}

impl Daemon {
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
        let failed = |why: String| Failure::new(FailureKind::Unavailable, format!("cannot start the daemon: {why}"));
        let mut command = Command::new(&self.program);
        command.args(["daemon", "start"]).env("KILLERWHALE_HOME", self.endpoint.home()).stdin(Stdio::null());
        let output = command.output().map_err(|e| failed(format!("{}: {e}", self.program.display())))?;
        let why = String::from_utf8_lossy(&output.stderr);
        if output.status.success() { Ok(()) } else { Err(failed(why.trim().to_owned())) }
    }
}

impl Backend for Daemon {
    fn request(&self, request: Request) -> Result<Reply, Failure> {
        let mut client = self.connect(false)?;
        let longest = match &request {
            Request::Ui | Request::SaveUi { .. } => Some(LONGEST_LOOK),
            // Nothing else can be done with the file meanwhile. When it is written after all, the next look finds that out.
            Request::Files { ask: FileAsk::Save { .. }, .. } => Some(LONGEST_WRITE),
            // Everything else may take as long as the work it asks for.
            _ => None,
        };
        if let Some(longest) = longest {
            client.wait_at_most(longest).map_err(failure)?;
        }
        client.request(&request).map_err(failure)
    }

    fn follow(&self, may_start: bool, each: &mut dyn FnMut(State) -> bool) -> Failure {
        let mut states = match self.connect(may_start).and_then(|client| client.subscribe().map_err(failure)) {
            Ok(states) => states,
            Err(failure) => return failure,
        };
        loop {
            match states.recv() {
                Ok(state) => {
                    if !each(state) {
                        return Failure::new(FailureKind::Conflict, "the window was closed");
                    }
                }
                Err(error) => return failure(error),
            }
        }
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
    use super::*;
    use crate::terminal::Wire;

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
