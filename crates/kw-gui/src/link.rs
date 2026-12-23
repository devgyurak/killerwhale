//! The connection to the daemon. Everything here waits, so it runs on threads of its own.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use kw_app::api::{Caller, Failure, FailureKind, Reply, Request, State, StreamEvent};
use kw_core::id::SessionId;
use kw_core::session::GridSize;
use kw_ipc::{Client, ClientError, Endpoint, TerminalMessage, TerminalStream};

/// Messages of a terminal that may wait to be shown. The daemon notices when nobody takes them.
const QUEUE: usize = 64;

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
    typed: std::sync::mpsc::Sender<Typed>,
}

impl Keyboard {
    /// The other end gets what is typed. It ends when nobody can type any more.
    pub fn new() -> (Self, std::sync::mpsc::Receiver<Typed>) {
        let (typed, keys) = std::sync::mpsc::channel();
        (Self { typed }, keys)
    }
}

impl crate::terminal::Wire for Keyboard {
    fn send(&self, bytes: Vec<u8>) {
        // Fails when the terminal has ended, which is shown anyway.
        let _ = self.typed.send(Typed::Bytes(bytes));
    }

    fn resize(&self, size: GridSize) {
        let _ = self.typed.send(Typed::Size(size));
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
        self.connect(false)?.request(&request).map_err(failure)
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
