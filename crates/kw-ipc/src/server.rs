//! The daemon's side.

use std::io::{self, BufReader, BufWriter, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use kw_app::api::{Caller, Failure, FailureKind, PROTOCOL, Reply, Request, StreamEvent};
use kw_app::engine::Engine;
use kw_app::ports::{Attachment, TerminalEvent, Watched};
use kw_app::sessions::TerminalInput;

use crate::endpoint::is_own;
use crate::frame::{self, Kind};
use crate::{Answer, Hello, Side, UNREADABLE, Welcome};

/// Pause between two state updates. Agents that print produce many changes per second.
const UPDATE_INTERVAL: Duration = Duration::from_millis(40);
/// Sent on quiet connections, so that a client that is gone is noticed.
const KEEPALIVE: Duration = Duration::from_secs(20);
/// Longest wait of an idle watch; its input thread wakes it when the client leaves.
const WATCH_QUIET: Duration = Duration::from_secs(30);
const GREETING_TIMEOUT: Duration = Duration::from_secs(5);
/// A client that accepts nothing for this long is dropped.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Accepts clients until the process ends. `shutdown` runs when a client asks the daemon to end.
pub fn serve(listener: &UnixListener, engine: &Arc<Engine>, version: &str, shutdown: &Arc<dyn Fn() + Send + Sync>) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Out of file descriptors, most likely. Waiting lets others close.
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let (engine, shutdown, version) = (engine.clone(), shutdown.clone(), version.to_owned());
        // A client that disconnects mid-message is routine, and there is nobody left to tell.
        let _ = std::thread::Builder::new()
            .name("client".into())
            .spawn(move || Connection::open(stream, &version).and_then(|c| c.run(&engine, shutdown.as_ref())));
    }
}

/// Whether the other side of a connection has closed it, without taking any input that may be waiting.
fn is_gone(stream: &UnixStream) -> bool {
    let mut byte = [0u8; 1];
    match rustix::net::recv(stream, &mut byte[..], rustix::net::RecvFlags::PEEK | rustix::net::RecvFlags::DONTWAIT) {
        Ok((_, 0)) => true,
        Ok(_) => false,
        Err(e) => !matches!(e, rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR),
    }
}

struct Connection {
    input: BufReader<UnixStream>,
    output: BufWriter<UnixStream>,
    caller: Caller,
}

fn answer(result: Result<Reply, Failure>) -> Answer {
    match result {
        Ok(reply) => Answer::Ok(reply),
        Err(failure) => Answer::Error(failure),
    }
}

impl Connection {
    fn open(stream: UnixStream, version: &str) -> io::Result<Self> {
        if !is_own(&stream)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        stream.set_read_timeout(Some(GREETING_TIMEOUT))?;
        let mut input = BufReader::new(stream.try_clone()?);
        let mut output = BufWriter::new(stream);
        // Answer first: a client of another version learns ours even if we cannot read its greeting.
        frame::write_json(&mut output, &Welcome { protocol: PROTOCOL, version: version.to_owned() })?;
        let hello: Hello = frame::parse(frame::read(&mut input)?)?;
        if hello.protocol != PROTOCOL {
            return Err(io::ErrorKind::InvalidData.into());
        }
        input.get_ref().set_read_timeout(None)?;
        Ok(Self { input, output, caller: hello.caller })
    }

    fn reply(&mut self, result: Result<Reply, Failure>) -> io::Result<()> {
        frame::write_json(&mut self.output, &answer(result))
    }

    fn run(mut self, engine: &Arc<Engine>, shutdown: &(dyn Fn() + Send + Sync)) -> io::Result<()> {
        while let Some(frame) = frame::read(&mut self.input)? {
            let request = match frame::parse::<Request>(Some(frame)) {
                Ok(request) => request,
                Err(e) => {
                    self.reply(Err(Failure::new(FailureKind::Invalid, format!("{UNREADABLE}: {e}"))))?;
                    continue;
                }
            };
            match request {
                Request::Attach { session, .. } if self.caller.session.as_ref() == Some(&session) => {
                    // What it shows would be output of the terminal, which it would show again.
                    let message = "a terminal cannot show itself";
                    self.reply(Err(Failure::new(FailureKind::Invalid, message)))?;
                }
                Request::Attach { session, size } => match engine.attach(&session, size) {
                    Ok((attachment, input)) => return self.stream_terminal(&attachment, input),
                    Err(failure) => self.reply(Err(failure))?,
                },
                Request::Watch { workspace, folders, files } => match engine.watch(&workspace, folders, files) {
                    Ok(watch) => return self.stream_watch(watch),
                    Err(failure) => self.reply(Err(failure))?,
                },
                Request::Subscribe => return self.stream_state(engine),
                Request::DeliverStartNotes { session, kind, text } => {
                    self.deliver(engine, move |engine, gone| engine.start_notes_delivery(session, kind, text, gone))?;
                }
                Request::ReviewAgent { agent, text, unsure, workspace } => self
                    .deliver(engine, move |engine, gone| engine.review_agent(&agent, &text, unsure, workspace, gone))?,
                Request::Shutdown { force } => {
                    if let Err(running) = engine.shut(force) {
                        let message = format!("{running} terminals are still running and would end");
                        self.reply(Err(Failure::new(FailureKind::Conflict, message)))?;
                        continue;
                    }
                    // Nothing can start any more, so it goes on even when nobody waits for the answer.
                    let _ = self.reply(Ok(Reply::Done));
                    shutdown();
                }
                other => {
                    let result = engine.handle(&self.caller, other);
                    self.reply(result)?;
                }
            }
        }
        Ok(())
    }

    /// Waits for notes to be typed, and takes them back when the client leaves first.
    fn deliver(
        &mut self,
        engine: &Arc<Engine>,
        notes: impl FnOnce(&Engine, &dyn Fn() -> bool) -> Result<(), Failure> + Send + 'static,
    ) -> io::Result<()> {
        if is_gone(self.input.get_ref()) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let socket = self.input.get_ref().try_clone()?;
        let worker = engine.clone();
        let (done, result) = mpsc::channel();
        std::thread::Builder::new().name("notes".into()).spawn(move || {
            let reply = notes(&worker, &|| is_gone(&socket)).map(|()| Reply::Done);
            let _ = done.send(reply);
        })?;
        let mut cancelled = false;
        loop {
            match result.recv_timeout(Duration::from_millis(50)) {
                Ok(_) if cancelled => return Err(io::ErrorKind::BrokenPipe.into()),
                Ok(reply) => return self.reply(reply),
                Err(RecvTimeoutError::Timeout) => {
                    if !cancelled && is_gone(self.input.get_ref()) {
                        cancelled = true;
                        // `gone` ends this one. Another client may have notes for the same terminal.
                        engine.changes().announce();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("the notes delivery stopped"));
                }
            }
        }
    }

    fn stream_state(mut self, engine: &Engine) -> io::Result<()> {
        loop {
            // Read before the state, so a change in between is sent again rather than missed.
            let version = engine.changes().version();
            let state = engine.state();
            if engine.sessions().is_shut() {
                // Terminals that are cut off now go on in the next daemon. Nobody should try that here.
                return self.reply(Err(Failure::new(FailureKind::Unavailable, "the daemon is ending")));
            }
            self.reply(Ok(Reply::State(Box::new(state))))?;
            std::thread::sleep(UPDATE_INTERVAL);
            engine.changes().wait(version, KEEPALIVE);
        }
    }

    fn stream_watch(mut self, mut watch: Box<dyn Watched>) -> io::Result<()> {
        let dropped = watch.dropped();
        self.reply(Ok(Reply::Watching { dropped_folders: dropped.folders, dropped_files: dropped.files }))?;
        let Self { mut input, mut output, .. } = self;
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        let wake = watch.waker();
        // Shuts the socket down on every return, so the thread that reads the other direction ends too.
        let closer = input.get_ref().try_clone()?;
        std::thread::Builder::new().name("watch-input".into()).spawn(move || {
            while let Ok(Some(_)) = frame::read(&mut input) {}
            flag.store(true, Ordering::Release);
            wake();
            let _ = input.get_ref().shutdown(std::net::Shutdown::Both);
        })?;
        let _closer = Watching { is_on: closed.clone(), socket: closer };
        loop {
            if closed.load(Ordering::Acquire) {
                return Ok(());
            }
            match watch.next(WATCH_QUIET) {
                Ok(Some(paths)) => {
                    if closed.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    side(&mut output, StreamEvent::Watched { paths })?;
                }
                Ok(None) => {}
                Err(_) => return Ok(()),
            }
        }
    }

    fn stream_terminal(mut self, attachment: &Attachment, terminal: Option<TerminalInput>) -> io::Result<()> {
        self.reply(Ok(Reply::Attached { size: attachment.size }))?;
        frame::write(&mut self.output, Kind::Snapshot, &attachment.snapshot)?;
        let Self { mut input, mut output, .. } = self;
        let watching = Watching { is_on: Arc::new(AtomicBool::new(true)), socket: output.get_ref().try_clone()? };
        let watched = watching.is_on.clone();
        std::thread::Builder::new().name("client-input".into()).spawn(move || {
            let _ = take_input(&mut input, terminal.as_ref(), &watched);
            // Ends the loop below when the client is gone but the terminal is quiet.
            let _ = input.get_ref().shutdown(std::net::Shutdown::Both);
        })?;
        loop {
            match attachment.events.recv_timeout(KEEPALIVE) {
                Ok(TerminalEvent::Output(bytes)) => frame::write(&mut output, Kind::Bytes, &bytes)?,
                Ok(TerminalEvent::Resized(size)) => side(&mut output, StreamEvent::Resized { size })?,
                Ok(TerminalEvent::Exited(code)) => return side(&mut output, StreamEvent::Exited { code }),
                Err(RecvTimeoutError::Timeout) => frame::write(&mut output, Kind::Bytes, b"")?,
                Err(RecvTimeoutError::Disconnected) => return side(&mut output, StreamEvent::Lagged),
            }
        }
    }
}

/// An attached client. Once it gets no more output, nothing waits for its input either.
struct Watching {
    is_on: Arc<AtomicBool>,
    socket: UnixStream,
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.is_on.store(false, Ordering::Release);
        // What was already sent still arrives.
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}

fn side(output: &mut impl Write, event: StreamEvent) -> io::Result<()> {
    frame::write_json(output, &Side(event))
}

/// Input and size changes from an attached client.
fn take_input(
    input: &mut BufReader<UnixStream>,
    terminal: Option<&TerminalInput>,
    watched: &AtomicBool,
) -> io::Result<()> {
    while let Some((kind, body)) = frame::read(input)? {
        let Some(terminal) = terminal else { continue };
        // Failures mean the terminal has ended, which the client learns from the stream.
        if kind == Kind::Bytes {
            let _ = terminal.write_all(&body, || watched.load(Ordering::Acquire));
        } else if let Ok(StreamEvent::Resized { size }) = serde_json::from_slice::<Side>(&body).map(|side| side.0) {
            let _ = terminal.resize(size);
        }
    }
    Ok(())
}
