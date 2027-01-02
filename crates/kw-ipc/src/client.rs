//! The side of the `kw` command and the GUI.

use std::io::{self, BufReader, ErrorKind};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kw_app::api::{Caller, Failure, Reply, Request, State, StreamEvent};
use kw_core::id::{SessionId, WorkspaceId};
use kw_core::session::GridSize;

use crate::endpoint::Endpoint;
use crate::frame::{self, Kind};
use crate::{Answer, Hello, Side, UNREADABLE, Welcome};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the daemon is not running")]
    NotRunning,
    #[error(
        "the running daemon is version {0}, which this program cannot talk to; restart it with `kw daemon restart`"
    )]
    OtherVersion(String),
    #[error(
        "the running daemon was started by another version of killerwhale, which does not know this ({0}); restart it with `kw daemon restart` when nothing runs in the terminals"
    )]
    Unknown(String),
    #[error("lost the connection to the daemon: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Refused(#[from] Failure),
}

pub struct Client {
    input: BufReader<UnixStream>,
    output: UnixStream,
    pub daemon_version: String,
}

/// A change in a terminal, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalMessage {
    Output(Vec<u8>),
    Event(StreamEvent),
}

pub struct TerminalStream {
    pub size: GridSize,
    /// Terminal state when the stream began, in libghostty's snapshot format.
    pub snapshot: Vec<u8>,
    input: BufReader<UnixStream>,
    pub writer: Input,
}

/// Sends input to an attached terminal. Dropping every copy does not end the stream; `close` does.
#[derive(Clone)]
pub struct Input(Arc<Mutex<UnixStream>>);

pub struct StateStream(Client);

pub struct WatchStream {
    client: Client,
    dropped_folders: Vec<PathBuf>,
    dropped_files: Vec<PathBuf>,
}

/// Ends a watch stream from another thread.
pub struct WatchCloser(UnixStream);

impl Client {
    pub fn connect(endpoint: &Endpoint, caller: Caller) -> Result<Self, ClientError> {
        let (mut client, welcome) = Self::greet(endpoint)?;
        // Protocol 1 lacks the path-filtered look requests and the fixed-set class query, which answer as unreadable and ask
        // for a restart; protocols 1 and 2 have no state revision on pull request answers, which this client reads by
        // asking for a fresh state after an old answer. Each bump decides explicitly which older protocols stay compatible.
        if !matches!(welcome.protocol, 1..=3) {
            return Err(ClientError::OtherVersion(welcome.version));
        }
        client.introduce(welcome.protocol, caller)?;
        client.daemon_version = welcome.version;
        Ok(client)
    }

    /// Asks the daemon to end. Works with every version: the greeting, this request and its answer never change.
    pub fn shut_down(endpoint: &Endpoint, caller: Caller, force: bool) -> Result<(), ClientError> {
        let (mut client, welcome) = Self::greet(endpoint)?;
        client.introduce(welcome.protocol, caller)?;
        client.request(&Request::Shutdown { force }).map(drop)
    }

    fn greet(endpoint: &Endpoint) -> Result<(Self, Welcome), ClientError> {
        let output = endpoint.connect().map_err(|e| match e.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => ClientError::NotRunning,
            _ => ClientError::Io(e),
        })?;
        // The socket of a daemon that was killed accepts connections until the system has taken it apart. macOS reports
        // even settings of a connection that was closed meanwhile as invalid.
        let gone = |e: io::Error| match e.kind() {
            ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionReset
            | ErrorKind::BrokenPipe
            | ErrorKind::NotConnected
            | ErrorKind::InvalidInput => ClientError::NotRunning,
            _ => ClientError::Io(e),
        };
        output.set_read_timeout(Some(Duration::from_secs(10))).map_err(gone)?;
        let input = BufReader::new(output.try_clone().map_err(gone)?);
        let mut client = Self { input, output, daemon_version: String::new() };
        let welcome = frame::read(&mut client.input).and_then(frame::parse).map_err(gone)?;
        Ok((client, welcome))
    }

    fn introduce(&mut self, protocol: u32, caller: Caller) -> Result<(), ClientError> {
        frame::write_json(&mut self.output, &Hello { protocol, caller })?;
        // Creating a worktree can take minutes.
        self.output.set_read_timeout(None)?;
        Ok(())
    }

    /// For requests that are answered at once. After a missing answer the connection is of no use any more.
    pub fn wait_at_most(&self, time: Duration) -> Result<(), ClientError> {
        Ok(self.output.set_read_timeout(Some(time))?)
    }

    pub fn request(&mut self, request: &Request) -> Result<Reply, ClientError> {
        frame::write_json(&mut self.output, request)?;
        self.answer()
    }

    fn answer(&mut self) -> Result<Reply, ClientError> {
        match frame::parse(frame::read(&mut self.input)?)? {
            Answer::Ok(reply) => Ok(reply),
            // This client writes only requests that its own version can read.
            Answer::Error(failure) => Err(match failure.message.strip_prefix(UNREADABLE) {
                // The rest lists all it knows.
                Some(why) => {
                    let why = why.split_once(", expected").map_or(why, |(why, _)| why);
                    ClientError::Unknown(why.trim_start_matches(':').trim().to_owned())
                }
                None => failure.into(),
            }),
        }
    }

    pub fn attach(mut self, session: SessionId, size: Option<GridSize>) -> Result<TerminalStream, ClientError> {
        let Reply::Attached { size } = self.request(&Request::Attach { session, size })? else {
            return Err(unexpected());
        };
        let Some((Kind::Snapshot, snapshot)) = frame::read(&mut self.input)? else { return Err(unexpected()) };
        let writer = Input(Arc::new(Mutex::new(self.output)));
        Ok(TerminalStream { size, snapshot, input: self.input, writer })
    }

    pub fn subscribe(mut self) -> Result<StateStream, ClientError> {
        frame::write_json(&mut self.output, &Request::Subscribe)?;
        Ok(StateStream(self))
    }

    pub fn watch(
        mut self,
        workspace: WorkspaceId,
        folders: Vec<PathBuf>,
        files: Vec<PathBuf>,
    ) -> Result<WatchStream, ClientError> {
        let request = Request::Watch { workspace, folders, files };
        frame::write_json(&mut self.output, &request)?;
        let reply = self.answer()?;
        // A watch stays quiet for a long time, and a timeout given to the registration must not end it.
        self.output.set_read_timeout(None)?;
        match reply {
            Reply::Watching { dropped_folders, dropped_files } => {
                Ok(WatchStream { client: self, dropped_folders, dropped_files })
            }
            _ => Err(unexpected()),
        }
    }
}

fn unexpected() -> ClientError {
    ClientError::Io(io::Error::new(ErrorKind::InvalidData, "unexpected answer"))
}

impl StateStream {
    /// Waits for the next state. The first comes at once.
    pub fn recv(&mut self) -> Result<State, ClientError> {
        match self.0.answer()? {
            Reply::State(state) => Ok(*state),
            _ => Err(unexpected()),
        }
    }
}

impl WatchStream {
    /// Paths of the request that the watcher left out, for the caller to poll.
    pub fn dropped(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        (self.dropped_folders.clone(), self.dropped_files.clone())
    }

    /// Waits at most this long for the next answer. For tests and callers that cannot wait forever.
    pub fn wait_at_most(&self, time: Duration) -> Result<(), ClientError> {
        Ok(self.client.output.set_read_timeout(Some(time))?)
    }

    /// Ends the stream from another thread, as when the paths changed or the window closed.
    pub fn closer(&self) -> Result<WatchCloser, ClientError> {
        Ok(WatchCloser(self.client.output.try_clone()?))
    }

    /// Waits for changed paths relative to the workspace root. None when the connection closed.
    pub fn recv(&mut self) -> Result<Option<Vec<PathBuf>>, ClientError> {
        match frame::read(&mut self.client.input)? {
            None => Ok(None),
            Some((Kind::Json, body)) => match frame::parse::<Side>(Some((Kind::Json, body)))?.0 {
                StreamEvent::Watched { paths } => Ok(Some(paths)),
                _ => Err(unexpected()),
            },
            Some(_) => Err(unexpected()),
        }
    }
}

impl WatchCloser {
    pub fn close(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

impl TerminalStream {
    /// Waits for the next change. None when the connection closed.
    pub fn recv(&mut self) -> Result<Option<TerminalMessage>, ClientError> {
        loop {
            match frame::read(&mut self.input)? {
                Some((Kind::Bytes, body)) if body.is_empty() => {}
                Some((Kind::Bytes, body)) => return Ok(Some(TerminalMessage::Output(body))),
                None => return Ok(None),
                other => return Ok(Some(TerminalMessage::Event(frame::parse::<Side>(other)?.0))),
            }
        }
    }
}

impl Input {
    fn with<T>(&self, write: impl FnOnce(&mut UnixStream) -> io::Result<T>) -> Result<T, ClientError> {
        Ok(write(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))?)
    }

    pub fn write(&self, bytes: &[u8]) -> Result<(), ClientError> {
        self.with(|out| frame::write(out, Kind::Bytes, bytes))
    }

    pub fn resize(&self, size: GridSize) -> Result<(), ClientError> {
        self.with(|out| frame::write_json(out, &Side(StreamEvent::Resized { size })))
    }

    /// Ends the stream. The terminal keeps running.
    pub fn close(&self) {
        let _ = self.with(|out| out.shutdown(std::net::Shutdown::Both));
    }
}
