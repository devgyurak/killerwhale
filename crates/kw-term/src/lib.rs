//! Terminals: a program on a pseudo-terminal, with its screen kept by libghostty.
//!
//! Each terminal has four threads. `reader` moves output to `screen`, which owns the libghostty state and hands
//! the same bytes to attached clients. `writer` delivers input, so a program that does not read cannot block the
//! screen. `waiter` reaps the program. Queues between them are bounded, so a flood of output slows the program down
//! instead of filling memory.

mod processes;
mod pty;
mod queries;
mod screen;

use std::collections::HashSet;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kw_app::ports::{
    Attachment, NoticeSink, Terminal, TerminalError, TerminalEvent, TerminalNotice, TerminalSpec, Terminals,
};
use kw_core::session::GridSize;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};

pub use queries::WithoutQueries;
use screen::Screen;
pub use screen::{decode, redraw};

const READ_CHUNK: usize = 32 * 1024;
/// Chunks waiting for the screen. The reader stops here and the kernel then blocks the program.
const PENDING_OUTPUT: usize = 64;
/// Chunks a client may lag behind before it is cut off and has to attach again.
const CLIENT_BACKLOG: usize = 512;
const MAX_PENDING_INPUT: usize = 16 * 1024 * 1024;
/// Requests that may wait for a terminal that does not come to them.
const MOST_WAITING: usize = 32;
/// How long to keep reading after the program ended, for output still in the kernel.
const DRAIN: Duration = Duration::from_millis(200);
/// How long the reader may take for the next piece after that.
const NEXT_OUTPUT: Duration = Duration::from_millis(20);
/// Pieces of output the kernel may hold.
const KERNEL_OUTPUT: usize = 8;
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
const KILL_GRACE: Duration = Duration::from_secs(3);

/// Terminations that have not finished.
static ENDING: AtomicUsize = AtomicUsize::new(0);

/// Waits until every terminated program is gone. Call it before the process ends, or some may survive it.
pub fn wait_for_terminations(timeout: Duration) {
    let until = Instant::now() + timeout;
    while ENDING.load(Ordering::Acquire) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
}

enum Request {
    Output(Vec<u8>),
    /// To the size that is wanted by then.
    Resize,
    Attach(SyncSender<Result<Attachment, TerminalError>>),
    Text(SyncSender<Result<String, TerminalError>>),
    Snapshot(SyncSender<Result<Vec<u8>, TerminalError>>),
    ChildExited(Option<i32>),
    OutputEnded,
}

struct Input {
    /// Taken when the terminal ends, which ends the writer.
    queue: Mutex<Option<Sender<Vec<u8>>>>,
    pending: AtomicUsize,
}

impl Input {
    fn push(&self, bytes: Vec<u8>) -> Result<(), TerminalError> {
        let size = bytes.len();
        if self.pending.fetch_add(size, Ordering::AcqRel) + size > MAX_PENDING_INPUT {
            self.pending.fetch_sub(size, Ordering::AcqRel);
            return Err(TerminalError::InputFull);
        }
        let queue = lock(&self.queue);
        let sent = queue.as_ref().and_then(|queue| queue.send(bytes).ok());
        if sent.is_none() {
            self.pending.fetch_sub(size, Ordering::AcqRel);
        }
        sent.ok_or(TerminalError::Ended)
    }
}

struct Shared {
    master: OwnedFd,
    requests: SyncSender<Request>,
    /// Requests that wait for a place in the queue, each with a thread.
    waiting: Arc<AtomicUsize>,
    /// The last one somebody asked for.
    size: Mutex<GridSize>,
    input: Input,
    /// Present until the program is reaped. A pid may only be signalled while this is held.
    child: Mutex<Option<Pid>>,
    ended: AtomicBool,
    output: AtomicU64,
    terminating: AtomicBool,
    /// Closing the other end wakes the reader and writer.
    wake: Mutex<Option<UnixStream>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // The guarded values are replaced in one step, so a panic elsewhere cannot leave them half changed.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Groups of programs in a terminal session.
fn groups_in(session: Pid) -> Vec<Pid> {
    let is_member = |pid: &Pid| rustix::process::getsid(Some(*pid)).is_ok_and(|own| own == session);
    let members = processes::all().into_iter().filter(is_member);
    let groups: HashSet<_> = members.filter_map(|pid| rustix::process::getpgid(Some(pid)).ok()).collect();
    groups.into_iter().collect()
}

fn send_hangup(group: Pid) {
    let _ = rustix::process::kill_process_group(group, Signal::HUP);
    // A stopped job cannot react to the hangup.
    let _ = rustix::process::kill_process_group(group, Signal::CONT);
}

impl Shared {
    /// Every group of programs in the terminal session: the program, its foreground job, and jobs in the background, such
    /// as a server an agent started. Hangs them up.
    fn hang_up(&self) -> Option<(Pid, Vec<Pid>)> {
        let child = lock(&self.child);
        let pid = (*child)?;
        let foreground = rustix::termios::tcgetpgrp(&self.master).ok().filter(|group| *group != pid);
        let mut groups: Vec<_> = foreground.into_iter().chain([pid]).collect();
        // While the program is not reaped, its number cannot belong to another session.
        let others = groups_in(pid);
        groups.extend(others.into_iter().filter(|group| Some(*group) != foreground && *group != pid));
        groups.iter().for_each(|group| send_hangup(*group));
        Some((pid, groups))
    }

    /// Groups that are left in the session, also those that were started while it was ending.
    fn left_in(&self, session: Pid) -> Vec<Pid> {
        // Once ours is reaped, a program with that number belongs to somebody else, and so does its session.
        let is_reaped = lock(&self.child).is_none();
        if is_reaped && rustix::process::getsid(Some(session)).is_ok() { Vec::new() } else { groups_in(session) }
    }

    /// Never waits. When the queue is full, the request takes its turn among the output.
    fn post(&self, request: Request) -> Result<(), TerminalError> {
        match self.requests.try_send(request) {
            Ok(()) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(TerminalError::Ended),
            Err(TrySendError::Full(request)) => {
                let (requests, waiting) = (self.requests.clone(), self.waiting.clone());
                if waiting.fetch_add(1, Ordering::AcqRel) >= MOST_WAITING {
                    waiting.fetch_sub(1, Ordering::AcqRel);
                    return Err(TerminalError::Failed("the terminal does not answer".into()));
                }
                std::thread::spawn(move || {
                    let _ = requests.send(request);
                    waiting.fetch_sub(1, Ordering::AcqRel);
                });
                Ok(())
            }
        }
    }

    fn ask<T>(
        &self,
        request: impl FnOnce(SyncSender<Result<T, TerminalError>>) -> Request,
    ) -> Result<T, TerminalError> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.post(request(reply))?;
        answer.recv_timeout(REPLY_TIMEOUT).map_err(|e| match e {
            RecvTimeoutError::Timeout => TerminalError::Failed("the terminal did not answer in time".into()),
            RecvTimeoutError::Disconnected => TerminalError::Ended,
        })?
    }
}

/// Waits until the terminal is ready. False when the session is over.
fn wait_ready(shared: &Shared, woken: &UnixStream, interest: PollFlags) -> bool {
    loop {
        let mut fds = [PollFd::new(&shared.master, interest), PollFd::new(woken, PollFlags::IN)];
        match poll(&mut fds, None) {
            Ok(_) if !fds[1].revents().is_empty() => return false,
            Ok(_) => return true,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return false,
        }
    }
}

fn read_output(shared: &Shared, woken: &UnixStream) {
    let mut buffer = vec![0; READ_CHUNK];
    while wait_ready(shared, woken, PollFlags::IN) {
        match rustix::io::read(&shared.master, &mut buffer) {
            Ok(0) => break,
            Ok(size) => {
                if shared.requests.send(Request::Output(buffer[..size].to_vec())).is_err() {
                    return;
                }
            }
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {}
            // Linux reports EIO once every process has closed the terminal.
            Err(_) => break,
        }
    }
    let _ = shared.requests.send(Request::OutputEnded);
}

fn write_input(shared: &Shared, woken: &UnixStream, queue: &Receiver<Vec<u8>>) {
    while let Ok(bytes) = queue.recv() {
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            match rustix::io::write(&shared.master, rest) {
                Ok(size) => rest = &rest[size..],
                Err(rustix::io::Errno::AGAIN) => {
                    if !wait_ready(shared, woken, PollFlags::OUT) {
                        return;
                    }
                }
                Err(rustix::io::Errno::INTR) => {}
                Err(_) => return,
            }
        }
        shared.input.pending.fetch_sub(bytes.len(), Ordering::AcqRel);
    }
}

fn wait_child(shared: &Shared, mut child: Child) {
    let pid = Pid::from_child(&child);
    // Wait without reaping first: until the pid is cleared below, `signal` may still use it.
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
    while matches!(rustix::process::waitid(WaitId::Pid(pid), options), Err(rustix::io::Errno::INTR)) {}
    let mut current = lock(&shared.child);
    *current = None;
    let status = child.wait();
    drop(current);
    let _ = shared.requests.send(Request::ChildExited(status.ok().and_then(|status| status.code())));
}

struct ScreenLoop {
    screen: Screen,
    size: GridSize,
    clients: Vec<SyncSender<TerminalEvent>>,
    notices: NoticeSink,
    shared: Arc<Shared>,
}

impl ScreenLoop {
    fn broadcast(&mut self, event: &TerminalEvent) {
        // A client that is full or gone is dropped. It notices the closed channel and attaches again.
        self.clients.retain(|client| {
            !matches!(client.try_send(event.clone()), Err(TrySendError::Full(_) | TrySendError::Disconnected(_)))
        });
    }

    fn output(&mut self, bytes: &[u8]) {
        let (replies, notices) = self.screen.feed(bytes);
        if !replies.is_empty() {
            // Dropped when the program ignores its input; it is not waiting for the answer then.
            let _ = self.shared.input.push(replies);
        }
        self.shared.output.fetch_add(1, Ordering::Relaxed);
        self.broadcast(&TerminalEvent::Output(bytes.into()));
        notices.into_iter().for_each(&self.notices);
    }

    fn attach(&mut self) -> Result<Attachment, TerminalError> {
        let snapshot = self.screen.snapshot()?;
        let (client, events) = mpsc::sync_channel(CLIENT_BACKLOG);
        self.clients.push(client);
        Ok(Attachment { size: self.size, snapshot, events })
    }

    fn resize(&mut self, size: GridSize) {
        // The program gets SIGWINCH from the kernel. The terminal goes first: a program must not draw for a size that
        // was never set.
        let set = |size| rustix::termios::tcsetwinsize(&self.shared.master, pty::winsize(size));
        if size == self.size || set(size).is_err() {
            return;
        }
        if self.screen.resize(size).is_err() {
            let _ = set(self.size);
            return;
        }
        self.size = size;
        self.broadcast(&TerminalEvent::Resized(size));
    }

    fn run(mut self, requests: &Receiver<Request>) {
        let mut exited: Option<(Option<i32>, Instant)> = None;
        let mut drained = false;
        // What the program can have printed before its end and nobody has read yet: the queue, and what the kernel holds.
        let mut unread = PENDING_OUTPUT + KERNEL_OUTPUT;
        loop {
            let request = match exited {
                None => requests.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some((_, until)) => {
                    requests.recv_timeout(until.saturating_duration_since(Instant::now()).max(NEXT_OUTPUT))
                }
            };
            match request {
                Ok(Request::Output(bytes)) => {
                    unread -= usize::from(exited.is_some() && unread > 0);
                    self.output(&bytes);
                }
                Ok(Request::Resize) => {
                    let size = *lock(&self.shared.size);
                    self.resize(size);
                }
                Ok(Request::Attach(reply)) => drop(reply.send(self.attach())),
                Ok(Request::Text(reply)) => drop(reply.send(self.screen.text())),
                Ok(Request::Snapshot(reply)) => drop(reply.send(self.screen.snapshot())),
                Ok(Request::ChildExited(code)) => exited = Some((code, Instant::now() + DRAIN)),
                Ok(Request::OutputEnded) => drained = true,
                Err(_) => break,
            }
            // A background job may keep the terminal open and print forever.
            if exited.is_some_and(|(_, until)| drained || (unread == 0 && Instant::now() >= until)) {
                break;
            }
        }
        let code = exited.and_then(|(code, _)| code);
        self.shared.ended.store(true, Ordering::Release);
        let screen = self.screen.snapshot().ok();
        self.broadcast(&TerminalEvent::Exited(code));
        lock(&self.shared.wake).take();
        lock(&self.shared.input.queue).take();
        (self.notices)(TerminalNotice::Exited { code, screen });
    }
}

struct PtyTerminal(Arc<Shared>);

impl Terminal for PtyTerminal {
    fn attach(&self) -> Result<Attachment, TerminalError> {
        self.0.ask(Request::Attach)
    }

    fn write(&self, bytes: &[u8]) -> Result<(), TerminalError> {
        if self.0.ended.load(Ordering::Acquire) {
            return Err(TerminalError::Ended);
        }
        self.0.input.push(bytes.to_vec())
    }

    fn resize(&self, size: GridSize) -> Result<(), TerminalError> {
        *lock(&self.0.size) = size.clamped();
        self.0.post(Request::Resize)
    }

    fn text(&self) -> Result<String, TerminalError> {
        self.0.ask(Request::Text)
    }

    fn snapshot(&self) -> Result<Vec<u8>, TerminalError> {
        self.0.ask(Request::Snapshot)
    }

    fn output_count(&self) -> u64 {
        self.0.output.load(Ordering::Relaxed)
    }

    fn leader(&self) -> Option<u32> {
        let child = lock(&self.0.child);
        child.and_then(|pid| u32::try_from(pid.as_raw_nonzero().get()).ok())
    }

    fn foreground(&self) -> Option<u32> {
        let group = rustix::termios::tcgetpgrp(&self.0.master).ok()?;
        u32::try_from(group.as_raw_nonzero().get()).ok()
    }

    fn terminate(&self) {
        if self.0.terminating.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some((session, mut groups)) = self.0.hang_up() else { return };
        ENDING.fetch_add(1, Ordering::AcqRel);
        let shared = self.0.clone();
        std::thread::spawn(move || {
            let until = Instant::now() + KILL_GRACE;
            // The shell often ends before the agent in its foreground, so each group is watched by itself. The kernel
            // gives no new process the number of a group that still has members.
            loop {
                groups.retain(|group| rustix::process::test_kill_process_group(*group).is_ok());
                if groups.is_empty() {
                    // A shell may have started something while it was ending.
                    groups = shared.left_in(session);
                    groups.iter().for_each(|group| send_hangup(*group));
                }
                if groups.is_empty() {
                    break;
                }
                if Instant::now() >= until {
                    for group in shared.left_in(session) {
                        let _ = rustix::process::kill_process_group(group, Signal::KILL);
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            ENDING.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

impl Drop for PtyTerminal {
    fn drop(&mut self) {
        self.terminate();
    }
}

pub struct PtyTerminals;

fn thread(name: &str, body: impl FnOnce() + Send + 'static) -> Result<(), TerminalError> {
    let spawned = std::thread::Builder::new().name(format!("term-{name}")).spawn(body);
    spawned.map(drop).map_err(|e| TerminalError::Failed(e.to_string()))
}

impl Terminals for PtyTerminals {
    fn text_of(&self, screen: &[u8]) -> Result<String, TerminalError> {
        screen::text_of(&screen::decode(screen).map_err(|e| TerminalError::Failed(e.to_string()))?)
    }

    fn spawn(&self, spec: &TerminalSpec, notices: NoticeSink) -> Result<Arc<dyn Terminal>, TerminalError> {
        let spec = TerminalSpec { size: spec.size.clamped(), ..spec.clone() };
        let (wake, woken) = UnixStream::pair().map_err(|e| TerminalError::Failed(e.to_string()))?;
        let woken_writer = woken.try_clone().map_err(|e| TerminalError::Failed(e.to_string()))?;
        // Runs before there is a program to wait for: a program nobody waits for would stay as a zombie.
        let (hand_over, handed) = mpsc::channel::<(Arc<Shared>, Child)>();
        thread("waiter", move || {
            if let Ok((shared, child)) = handed.recv() {
                wait_child(&shared, child);
            }
        })?;
        let pty = pty::start(&spec)?;
        let (requests, inbox) = mpsc::sync_channel(PENDING_OUTPUT);
        let (queue, input) = mpsc::channel();
        let shared = Arc::new(Shared {
            master: pty.master,
            requests,
            waiting: Arc::default(),
            size: Mutex::new(spec.size),
            input: Input { queue: Mutex::new(Some(queue)), pending: AtomicUsize::new(0) },
            child: Mutex::new(Some(Pid::from_child(&pty.child))),
            ended: AtomicBool::new(false),
            output: AtomicU64::new(0),
            terminating: AtomicBool::new(false),
            wake: Mutex::new(Some(wake)),
        });
        // From here on, dropping the handle ends the program, so an early return leaves nothing behind.
        let handle = Arc::new(PtyTerminal(shared.clone()));
        // It waits for exactly this.
        let _ = hand_over.send((shared.clone(), pty.child));
        let (ready, started) = mpsc::sync_channel(1);
        let owner = shared.clone();
        thread("screen", move || match Screen::new(spec.size, spec.previous.as_deref()) {
            Ok(screen) => {
                let _ = ready.send(Ok(()));
                ScreenLoop { screen, size: spec.size, clients: Vec::new(), notices, shared: owner }.run(&inbox);
            }
            Err(e) => drop(ready.send(Err(e))),
        })?;
        started.recv().map_err(|_| TerminalError::Ended)??;
        let reader = shared.clone();
        thread("reader", move || read_output(&reader, &woken))?;
        thread("writer", move || write_input(&shared, &woken_writer, &input))?;
        Ok(handle)
    }
}
