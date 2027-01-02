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
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kw_app::ports::{
    Attachment, Delivered, Delivery, DeliveryReceipt, NoticeSink, Terminal, TerminalError, TerminalEvent,
    TerminalNotice, TerminalSpec, Terminals,
};
use kw_core::project::Millis;
use kw_core::session::GridSize;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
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
/// How long the system is asked for the programs of a terminal when it does not tell.
const LONGEST_UNKNOWN: Duration = Duration::from_secs(30);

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
    Output {
        bytes: Vec<u8>,
        foreground: Option<u32>,
        after: Option<u32>,
        stable: bool,
        at: Millis,
    },
    /// To the size that is wanted by then.
    Resize,
    Attach(SyncSender<Result<Attachment, TerminalError>>),
    Text(SyncSender<Result<String, TerminalError>>),
    Snapshot(SyncSender<Result<Vec<u8>, TerminalError>>),
    ChildExited(Option<i32>),
    OutputEnded,
}

struct Waiting {
    outcome: Mutex<Option<Result<Delivered, TerminalError>>>,
    ready: Condvar,
    progress: Mutex<Progress>,
}

/// How far a guarded write has come, for somebody who wants to take it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Progress {
    /// Nothing was written yet.
    Queued,
    /// Some of it was written, or is being written now.
    Writing,
    Cancelled,
}

impl Waiting {
    fn new() -> Self {
        Self { outcome: Mutex::new(None), ready: Condvar::new(), progress: Mutex::new(Progress::Queued) }
    }

    fn set(&self, outcome: Result<Delivered, TerminalError>) {
        let mut slot = lock(&self.outcome);
        *slot = Some(outcome);
        self.ready.notify_all();
    }

    fn cancelled(&self) -> bool {
        *lock(&self.progress) == Progress::Cancelled
    }

    /// False when somebody has taken it back. From now on they get to know that it may have been written.
    fn begin(&self) -> bool {
        let mut progress = lock(&self.progress);
        if *progress == Progress::Cancelled {
            return false;
        }
        *progress = Progress::Writing;
        true
    }

    /// The terminal took none of it, so it can still be taken back.
    fn pause(&self) {
        let mut progress = lock(&self.progress);
        if *progress == Progress::Writing {
            *progress = Progress::Queued;
        }
    }
}

impl DeliveryReceipt for Waiting {
    fn wait(&self, timeout: std::time::Duration) -> Option<Result<Delivered, TerminalError>> {
        let slot = lock(&self.outcome);
        let (slot, _) = self
            .ready
            .wait_timeout_while(slot, timeout, |outcome| outcome.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        slot.clone()
    }

    fn cancel(&self) -> bool {
        std::mem::replace(&mut *lock(&self.progress), Progress::Cancelled) == Progress::Queued
    }
}

/// The writer's end of a receipt. What it throws away when it ends was never written, and whoever waits hears it at once.
struct Promise(Arc<Waiting>);

impl Drop for Promise {
    fn drop(&mut self) {
        lock(&self.0.outcome).get_or_insert(Err(TerminalError::Ended));
        self.0.ready.notify_all();
    }
}

struct Queued {
    bytes: Vec<u8>,
    delivery: Option<Arc<dyn Delivery>>,
    reply: Option<Promise>,
    deadline: Option<Instant>,
}

struct Input {
    /// Taken when the terminal ends, which ends the writer.
    queue: Mutex<Option<Sender<Queued>>>,
    pending: AtomicUsize,
}

impl Input {
    fn push(
        &self,
        bytes: Vec<u8>,
        delivery: Option<Arc<dyn Delivery>>,
        reply: Option<Arc<Waiting>>,
        deadline: Option<Instant>,
    ) -> Result<(), TerminalError> {
        let size = bytes.len();
        if self.pending.fetch_add(size, Ordering::AcqRel) + size > MAX_PENDING_INPUT {
            self.pending.fetch_sub(size, Ordering::AcqRel);
            return Err(TerminalError::InputFull);
        }
        let queue = lock(&self.queue);
        let reply = reply.map(Promise);
        let sent = queue.as_ref().and_then(|queue| queue.send(Queued { bytes, delivery, reply, deadline }).ok());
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
    /// Whether the program has bracketed paste (DEC mode 2004) enabled.
    bracketed_paste: AtomicBool,
    /// Present until the program is reaped. A pid may only be signalled while this is held.
    child: Mutex<Option<Pid>>,
    ended: AtomicBool,
    output: AtomicU64,
    /// Somebody takes output from the kernel. Otherwise it stays there, and nobody waits for it.
    has_reader: AtomicBool,
    /// The reader has taken output from the kernel and not put it into the queue yet.
    reading: AtomicBool,
    terminating: AtomicBool,
    /// A partial bracketed paste is being closed before any later input goes out.
    recovering: AtomicBool,
    /// Closing the other end wakes the reader and writer.
    wake: Mutex<Option<UnixStream>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // The guarded values are replaced in one step, so a panic elsewhere cannot leave them half changed.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Groups of programs in a terminal session. None when the system does not tell.
fn groups_in(session: Pid) -> Option<Vec<Pid>> {
    let places = processes::all()?.into_iter().filter_map(processes::group_and_session);
    let groups: HashSet<_> = places.filter(|(_, own)| *own == session).map(|(group, _)| group).collect();
    Some(groups.into_iter().collect())
}

fn send_hangup(group: Pid) {
    let _ = rustix::process::kill_process_group(group, Signal::HUP);
    // A stopped job cannot react to the hangup.
    let _ = rustix::process::kill_process_group(group, Signal::CONT);
}

impl Shared {
    fn foreground(&self) -> Option<u32> {
        let group = rustix::termios::tcgetpgrp(&self.master).ok()?;
        u32::try_from(group.as_raw_nonzero().get()).ok()
    }

    fn new(
        master: OwnedFd,
        child: Option<Pid>,
        requests: SyncSender<Request>,
        size: GridSize,
    ) -> (Self, Receiver<Queued>) {
        let (queue, input) = mpsc::channel();
        let shared = Self {
            master,
            requests,
            waiting: Arc::default(),
            size: Mutex::new(size),
            input: Input { queue: Mutex::new(Some(queue)), pending: AtomicUsize::new(0) },
            bracketed_paste: AtomicBool::new(false),
            child: Mutex::new(child),
            ended: AtomicBool::new(false),
            output: AtomicU64::new(0),
            has_reader: AtomicBool::new(true),
            reading: AtomicBool::new(false),
            terminating: AtomicBool::new(false),
            recovering: AtomicBool::new(false),
            wake: Mutex::new(None),
        };
        (shared, input)
    }

    /// Every group of programs in the terminal session: the program, its foreground job, and jobs in the background, such
    /// as a server an agent started. Hangs them up. False when those in the background are not known.
    fn hang_up(&self) -> Option<(Pid, Vec<Pid>, bool)> {
        let child = lock(&self.child);
        let pid = (*child)?;
        let foreground = rustix::termios::tcgetpgrp(&self.master).ok().filter(|group| *group != pid);
        let mut groups: Vec<_> = foreground.into_iter().chain([pid]).collect();
        // While the program is not reaped, its number cannot belong to another session.
        let others = groups_in(pid);
        let is_known = others.is_some();
        let others = others.unwrap_or_default().into_iter();
        groups.extend(others.filter(|group| Some(*group) != foreground && *group != pid));
        groups.iter().for_each(|group| send_hangup(*group));
        Some((pid, groups, is_known))
    }

    /// Groups that are left in the session, also those that were started while it was ending. None when the system does
    /// not tell.
    fn left_in(&self, session: Pid) -> Option<Vec<Pid>> {
        // Once ours is reaped, a program with that number belongs to somebody else, and so does its session. Nothing of
        // ours is left then: both systems give a number away only when no session and no group has it any more.
        let is_reaped = lock(&self.child).is_none();
        if is_reaped && processes::group_and_session(session).is_some() { Some(Vec::new()) } else { groups_in(session) }
    }

    /// Is there output that has not reached the queue? Look into the queue again after a no.
    fn has_output(&self) -> bool {
        if !self.has_reader.load(Ordering::SeqCst) {
            return false;
        }
        let mut fds = [PollFd::new(&self.master, PollFlags::IN)];
        let is_waiting = poll(&mut fds, Some(&Timespec::default())).is_ok_and(|ready| ready > 0);
        is_waiting || self.reading.load(Ordering::SeqCst)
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

fn now_millis() -> Millis {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |at| u64::try_from(at.as_millis()).unwrap_or(0))
}

fn read_output(shared: &Shared, woken: &UnixStream) {
    let mut buffer = vec![0; READ_CHUNK];
    while wait_ready(shared, woken, PollFlags::IN) {
        shared.reading.store(true, Ordering::SeqCst);
        let foreground = shared.foreground();
        let at = now_millis();
        match rustix::io::read(&shared.master, &mut buffer) {
            Ok(0) => break,
            Ok(size) => {
                let after = shared.foreground();
                let request = Request::Output {
                    bytes: buffer[..size].to_vec(),
                    foreground,
                    after,
                    stable: foreground == after,
                    at,
                };
                if shared.requests.send(request).is_err() {
                    return;
                }
            }
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {}
            // Linux reports EIO once every process has closed the terminal.
            Err(_) => break,
        }
        shared.reading.store(false, Ordering::SeqCst);
    }
    let _ = shared.requests.send(Request::OutputEnded);
    shared.has_reader.store(false, Ordering::SeqCst);
}

/// Why a bounded wait for the terminal stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waited {
    Ready,
    TimedOut,
    Closed,
}

fn wait_ready_before(shared: &Shared, woken: &UnixStream, interest: PollFlags, until: Instant) -> Waited {
    loop {
        let now = Instant::now();
        if now >= until {
            return Waited::TimedOut;
        }
        let left = until - now;
        let timeout =
            Timespec { tv_sec: left.as_secs().try_into().unwrap_or(i64::MAX), tv_nsec: left.subsec_nanos().into() };
        let mut fds = [PollFd::new(&shared.master, interest), PollFd::new(woken, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return Waited::TimedOut,
            Ok(_) if !fds[1].revents().is_empty() => return Waited::Closed,
            Ok(_) => return Waited::Ready,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return Waited::Closed,
        }
    }
}

const PASTE_OPEN: &[u8] = b"\x1b[200~";
const PASTE_CLOSE: &[u8] = b"\x1b[201~";

/// Bytes that still close a bracketed paste interrupted after `rest` remained unwritten. An opener that was cut is
/// finished first, because the program would take the next key for a part of it. None when nothing was written or the
/// bytes are not a bracketed paste.
fn paste_close_after(bytes: &[u8], rest: &[u8]) -> Option<Vec<u8>> {
    let written = bytes.len().checked_sub(rest.len())?;
    if rest.is_empty() || !bytes.starts_with(PASTE_OPEN) || !bytes.ends_with(PASTE_CLOSE) {
        return None;
    }
    if written == 0 {
        return None;
    }
    if let Some(missing) = PASTE_OPEN.get(written..).filter(|missing| !missing.is_empty()) {
        return Some([missing, PASTE_CLOSE].concat());
    }
    if rest.len() < PASTE_CLOSE.len() { Some(rest.to_vec()) } else { Some(PASTE_CLOSE.to_vec()) }
}

/// Writes recovery bytes before any later input, waiting while the program does not read. False when the terminal ended.
fn write_recovery(shared: &Shared, woken: &UnixStream, mut rest: &[u8]) -> bool {
    while !rest.is_empty() {
        match rustix::io::write(&shared.master, rest) {
            Ok(size) => rest = &rest[size..],
            Err(rustix::io::Errno::AGAIN) => {
                if !wait_ready(shared, woken, PollFlags::OUT) {
                    return false;
                }
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return false,
        }
    }
    true
}

/// None when the queued write may proceed. A cancelled or expired write stops before the next bytes: timeout before
/// any byte is `InputFull`, after some bytes it is `Partial`.
fn stopped_timed_out(
    reply: Option<&Arc<Waiting>>,
    deadline: Option<Instant>,
    now: Instant,
    total: usize,
    remaining: usize,
) -> Option<Result<Delivered, TerminalError>> {
    let cancelled = reply.is_some_and(|reply| reply.cancelled());
    let expired = deadline.is_some_and(|until| now >= until);
    if cancelled || expired {
        Some(if remaining == total { Err(TerminalError::InputFull) } else { Ok(Delivered::Partial) })
    } else {
        None
    }
}

/// None when the queued write may proceed. A refused guard before any byte is `Rejected`, after some `Partial`.
fn stopped_refused(
    delivery: Option<&Arc<dyn Delivery>>,
    total: usize,
    remaining: usize,
) -> Option<Result<Delivered, TerminalError>> {
    if delivery.is_some_and(|delivery| !delivery.allowed()) {
        Some(Ok(if remaining == total { Delivered::Rejected } else { Delivered::Partial }))
    } else {
        None
    }
}

/// Only an ended terminal stops the writer thread; a timed-out guarded write leaves it running for later input.
fn stops_writer(outcome: &Result<Delivered, TerminalError>) -> bool {
    matches!(outcome, Err(TerminalError::Ended))
}

fn write_input(shared: &Shared, woken: &UnixStream, queue: &Receiver<Queued>) {
    let mut closing: Vec<u8> = Vec::new();
    loop {
        if !closing.is_empty() {
            if !write_recovery(shared, woken, &closing) {
                shared.recovering.store(false, Ordering::Release);
                return;
            }
            closing.clear();
            shared.recovering.store(false, Ordering::Release);
        }
        let Ok(queued) = queue.recv() else { break };
        let total = queued.bytes.len();
        let reply = queued.reply.as_ref().map(|promise| &promise.0);
        let mut rest = queued.bytes.as_slice();
        let mut outcome = Ok(Delivered::All);
        while !rest.is_empty() {
            let timed_out = |reply: Option<&Arc<Waiting>>, deadline: Option<Instant>, remaining: usize| {
                stopped_timed_out(reply, deadline, Instant::now(), total, remaining)
            };
            if let Some(stop) = timed_out(reply, queued.deadline, rest.len()) {
                outcome = stop;
                break;
            }
            if let Some(stop) = stopped_refused(queued.delivery.as_ref(), total, rest.len()) {
                outcome = stop;
                break;
            }
            // The guard check may have taken time; a caller that gave up meanwhile must not receive these bytes.
            if let Some(stop) = timed_out(reply, queued.deadline, rest.len()) {
                outcome = stop;
                break;
            }
            if reply.is_some_and(|reply| !reply.begin()) {
                // The next look says what that means.
                continue;
            }
            let written = rustix::io::write(&shared.master, rest);
            if let Some(reply) = reply.filter(|_| written.is_err() && rest.len() == total) {
                reply.pause();
            }
            match written {
                Ok(size) => rest = &rest[size..],
                Err(rustix::io::Errno::AGAIN) => {
                    let waited = match queued.deadline {
                        Some(until) => wait_ready_before(shared, woken, PollFlags::OUT, until),
                        None if wait_ready(shared, woken, PollFlags::OUT) => Waited::Ready,
                        None => Waited::Closed,
                    };
                    if waited != Waited::Ready {
                        outcome = if rest.len() == total {
                            if waited == Waited::TimedOut {
                                Err(TerminalError::InputFull)
                            } else {
                                Err(TerminalError::Ended)
                            }
                        } else {
                            Ok(Delivered::Partial)
                        };
                        break;
                    }
                }
                Err(rustix::io::Errno::INTR) => {}
                Err(_) => {
                    outcome = if rest.len() == total { Err(TerminalError::Ended) } else { Ok(Delivered::Partial) };
                    break;
                }
            }
        }
        let fatal = stops_writer(&outcome);
        let close =
            if matches!(outcome, Ok(Delivered::Partial)) { paste_close_after(&queued.bytes, rest) } else { None };
        if close.is_some() {
            shared.recovering.store(true, Ordering::Release);
        }
        shared.input.pending.fetch_sub(total, Ordering::AcqRel);
        if let Some(reply) = reply {
            reply.set(outcome);
            if fatal {
                shared.recovering.store(false, Ordering::Release);
                return;
            }
        } else if outcome.is_err() {
            shared.recovering.store(false, Ordering::Release);
            return;
        }
        if let Some(close) = close {
            closing = close;
        }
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

/// The next request after the program has ended. None when nothing more comes. On a busy computer the reader may be late,
/// so an empty queue alone does not mean that.
fn next_request(requests: &Receiver<Request>, until: Instant, has_output: impl Fn() -> bool) -> Option<Request> {
    loop {
        match requests.recv_timeout(until.saturating_duration_since(Instant::now()).max(NEXT_OUTPUT)) {
            Ok(request) => return Some(request),
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let is_late = has_output();
        if let Ok(request) = requests.try_recv() {
            return Some(request);
        }
        if !is_late {
            return None;
        }
    }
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

    fn output(&mut self, bytes: &[u8], foreground: Option<u32>, after: Option<u32>, stable: bool, at: Millis) {
        let (replies, notices) = self.screen.feed(bytes);
        self.shared.bracketed_paste.store(self.screen.bracketed_paste().unwrap_or(false), Ordering::Release);
        if !replies.is_empty() {
            // Dropped when the program ignores its input; it is not waiting for the answer then.
            let _ = self.shared.input.push(replies, None, None, None);
        }
        self.shared.output.fetch_add(1, Ordering::Relaxed);
        self.broadcast(&TerminalEvent::Output(bytes.into()));
        notices.into_iter().for_each(|notice| match notice {
            TerminalNotice::Title(title) => {
                (self.notices)(TerminalNotice::TitleAt { title, foreground, after, stable, at });
            }
            TerminalNotice::Program(signal) => {
                (self.notices)(TerminalNotice::ProgramAt { signal, foreground, after, stable });
            }
            other => (self.notices)(other),
        });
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
        self.shared.bracketed_paste.store(self.screen.bracketed_paste().unwrap_or(false), Ordering::Release);
        let mut exited: Option<(Option<i32>, Instant)> = None;
        let mut drained = false;
        // What the program can have printed before its end and nobody has read yet: the queue, and what the kernel holds.
        let mut unread = PENDING_OUTPUT + KERNEL_OUTPUT;
        loop {
            let request = match exited {
                None => requests.recv().ok(),
                Some((_, until)) => next_request(requests, until, || self.shared.has_output()),
            };
            let Some(request) = request else { break };
            match request {
                Request::Output { bytes, foreground, after, stable, at } => {
                    unread -= usize::from(exited.is_some() && unread > 0);
                    self.output(&bytes, foreground, after, stable, at);
                }
                Request::Resize => {
                    let size = *lock(&self.shared.size);
                    self.resize(size);
                }
                Request::Attach(reply) => drop(reply.send(self.attach())),
                Request::Text(reply) => drop(reply.send(self.screen.text())),
                Request::Snapshot(reply) => drop(reply.send(self.screen.snapshot())),
                Request::ChildExited(code) => exited = Some((code, Instant::now() + DRAIN)),
                Request::OutputEnded => drained = true,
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
        self.0.input.push(bytes.to_vec(), None, None, None)
    }

    fn write_guarded(
        &self,
        bytes: &[u8],
        delivery: Arc<dyn Delivery>,
    ) -> Result<Arc<dyn DeliveryReceipt>, TerminalError> {
        if self.0.ended.load(Ordering::Acquire) {
            return Err(TerminalError::Ended);
        }
        let waiting = Arc::new(Waiting::new());
        let deadline = Instant::now() + Duration::from_secs(5);
        self.0.input.push(bytes.to_vec(), Some(delivery), Some(waiting.clone()), Some(deadline))?;
        Ok(waiting)
    }

    fn press(&self, key: u8) -> Result<(), TerminalError> {
        // Nobody can put anything into the queue meanwhile, and what is counted as pending has not been written to its end.
        let queue = lock(&self.0.input.queue);
        if queue.is_none() || self.0.ended.load(Ordering::Acquire) {
            return Err(TerminalError::Ended);
        }
        if self.0.input.pending.load(Ordering::Acquire) > 0 || self.0.recovering.load(Ordering::Acquire) {
            return Err(TerminalError::InputFull);
        }
        match rustix::io::write(&self.0.master, &[key]) {
            Ok(1) => Ok(()),
            Ok(_) | Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => Err(TerminalError::InputFull),
            Err(_) => Err(TerminalError::Ended),
        }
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

    fn bracketed_paste(&self) -> Result<bool, TerminalError> {
        Ok(self.0.bracketed_paste.load(Ordering::Acquire))
    }

    fn output_count(&self) -> u64 {
        self.0.output.load(Ordering::Relaxed)
    }

    fn leader(&self) -> Option<u32> {
        let child = lock(&self.0.child);
        child.and_then(|pid| u32::try_from(pid.as_raw_nonzero().get()).ok())
    }

    fn foreground(&self) -> Option<u32> {
        self.0.foreground()
    }

    fn terminate(&self) {
        if self.0.terminating.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some((session, groups, is_known)) = self.0.hang_up() else { return };
        ENDING.fetch_add(1, Ordering::AcqRel);
        let started = Instant::now();
        let shared = self.0.clone();
        std::thread::spawn(move || {
            end_all(&Ending { shared, session, started }, groups, is_known, [KILL_GRACE, LONGEST_UNKNOWN]);
            ENDING.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

/// The programs of a session that ends.
trait Programs {
    /// The groups that are left. None when the system does not tell.
    fn left(&self) -> Option<Vec<Pid>>;
    fn is_alive(&self, group: Pid) -> bool;
    fn hang_up(&self, group: Pid);
    fn kill(&self, group: Pid);
    /// Since they were told to end.
    fn elapsed(&self) -> Duration;
    fn rest(&self, time: Duration);
}

struct Ending {
    shared: Arc<Shared>,
    session: Pid,
    started: Instant,
}

impl Programs for Ending {
    fn left(&self) -> Option<Vec<Pid>> {
        self.shared.left_in(self.session)
    }

    fn is_alive(&self, group: Pid) -> bool {
        rustix::process::test_kill_process_group(group).is_ok()
    }

    fn hang_up(&self, group: Pid) {
        send_hangup(group);
    }

    fn kill(&self, group: Pid) {
        let _ = rustix::process::kill_process_group(group, Signal::KILL);
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn rest(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// Watches programs that were hung up, and kills those that stay longer than `grace`. As long as the system does not tell
/// which ones there are, it is asked again, at most for `longest`.
fn end_all(programs: &impl Programs, mut groups: Vec<Pid>, mut is_known: bool, [grace, longest]: [Duration; 2]) {
    // The shell often ends before the agent in its foreground, so each group is watched by itself. The kernel gives no new
    // process the number of a group that still has members.
    loop {
        groups.retain(|group| programs.is_alive(*group));
        if programs.elapsed() >= grace {
            let left = programs.left();
            is_known = left.is_some();
            left.as_ref().unwrap_or(&groups).iter().for_each(|group| programs.kill(*group));
            if is_known || programs.elapsed() >= longest {
                break;
            }
        } else if (groups.is_empty() || !is_known)
            && let Some(left) = programs.left()
        {
            // A shell may have started something while it was ending.
            is_known = true;
            if left.is_empty() && groups.is_empty() {
                break;
            }
            let new: Vec<_> = left.into_iter().filter(|group| !groups.contains(group)).collect();
            new.iter().for_each(|group| programs.hang_up(*group));
            groups.extend(new);
        }
        programs.rest(Duration::from_millis(20));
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
        let (shared, input) = Shared::new(pty.master, Some(Pid::from_child(&pty.child)), requests, spec.size);
        *lock(&shared.wake) = Some(wake);
        let shared = Arc::new(shared);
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
        let read = thread("reader", move || read_output(&reader, &woken));
        shared.has_reader.fetch_and(read.is_ok(), Ordering::SeqCst);
        read?;
        thread("writer", move || write_input(&shared, &woken_writer, &input))?;
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use rstest::rstest;

    use super::*;

    fn output_of(request: Option<Request>) -> Option<Vec<u8>> {
        match request {
            Some(Request::Output { bytes, .. }) => Some(bytes),
            _ => None,
        }
    }

    #[test]
    fn given_reader_that_is_late_when_the_queue_is_empty_then_its_output_is_still_waited_for() {
        // Given
        let (sender, requests) = mpsc::sync_channel(1);
        let looks = Cell::new(0);
        let is_late = || {
            looks.set(looks.get() + 1);
            // It arrives right after the look that found nothing more in the kernel.
            (looks.get() == 3).then(|| {
                sender
                    .send(Request::Output {
                        bytes: b"last words".to_vec(),
                        foreground: None,
                        after: None,
                        stable: true,
                        at: 0,
                    })
                    .unwrap()
            });
            looks.get() < 3
        };

        // When
        let next = next_request(&requests, Instant::now(), is_late);

        // Then
        assert_eq!(output_of(next).as_deref(), Some(b"last words".as_slice()));
    }

    #[test]
    fn given_terminal_that_a_job_keeps_open_when_nothing_more_comes_then_the_end_is_not_waited_for() {
        // Given
        let (_sender, requests) = mpsc::sync_channel(1);

        // When
        let next = next_request(&requests, Instant::now(), || false);

        // Then
        assert!(next.is_none());
    }

    /// Answers of the system, the last one again and again, and what it was told to do.
    struct Listed {
        answers: RefCell<Vec<Option<Vec<i32>>>>,
        done: RefCell<Vec<(&'static str, i32)>>,
        ends_when: &'static str,
        /// Only resting takes time.
        now: Cell<Duration>,
    }

    impl Listed {
        fn new(answers: Vec<Option<Vec<i32>>>, ends_when: &'static str) -> Self {
            Self { answers: RefCell::new(answers), done: RefCell::default(), ends_when, now: Cell::default() }
        }
    }

    impl Programs for Listed {
        fn left(&self) -> Option<Vec<Pid>> {
            let mut answers = self.answers.borrow_mut();
            let answer = if answers.len() > 1 { answers.remove(0) } else { answers[0].clone() };
            let is_alive = |group: &Pid| self.is_alive(*group);
            answer.map(|groups| groups.into_iter().filter_map(Pid::from_raw).filter(is_alive).collect())
        }

        fn is_alive(&self, group: Pid) -> bool {
            !self.done.borrow().contains(&(self.ends_when, group.as_raw_nonzero().get()))
        }

        fn hang_up(&self, group: Pid) {
            self.done.borrow_mut().push(("hang up", group.as_raw_nonzero().get()));
        }

        fn kill(&self, group: Pid) {
            self.done.borrow_mut().push(("kill", group.as_raw_nonzero().get()));
        }

        fn elapsed(&self) -> Duration {
            self.now.get()
        }

        fn rest(&self, time: Duration) {
            self.now.set(self.now.get() + time);
        }
    }

    #[rstest]
    #[case::known_soon(vec![None, None, Some(vec![7])], "hang up", 60_000, &[("hang up", 7)])]
    #[case::known_after_the_grace(vec![None, None, None, None, None, None, None, None, Some(vec![7])], "kill", 60, &[("kill", 7)])]
    #[case::nothing_there(vec![None, Some(vec![])], "kill", 60_000, &[])]
    fn given_system_that_does_not_list_programs_when_a_terminal_ends_then_it_is_asked_until_it_does(
        #[case] answers: Vec<Option<Vec<i32>>>,
        #[case] ends_when: &'static str,
        #[case] grace: u64,
        #[case] expected: &[(&str, i32)],
    ) {
        // Given
        let programs = Listed::new(answers, ends_when);

        // When
        end_all(&programs, Vec::new(), false, [Duration::from_millis(grace), Duration::from_secs(60)]);

        // Then
        assert_eq!(programs.done.into_inner(), expected);
    }

    #[rstest]
    #[case::listed_later(vec![None, Some(vec![7, 8])], &[("hang up", 8), ("kill", 7), ("kill", 8)])]
    #[case::never_listed(vec![None], &[("kill", 7)])]
    fn given_program_that_stays_when_the_system_does_not_list_the_others_then_none_is_forgotten(
        #[case] answers: Vec<Option<Vec<i32>>>,
        #[case] expected: &[(&str, i32)],
    ) {
        // Given
        let programs = Listed::new(answers, "kill");
        let known = vec![Pid::from_raw(7).unwrap()];

        // When
        end_all(&programs, known, false, [Duration::from_millis(100); 2]);

        // Then
        assert_eq!(programs.done.into_inner(), expected);
    }

    /// A terminal of a program that waits, which only `write` puts output into.
    fn unread(write: &str) -> (Shared, Child) {
        let command = ["sh", "-c", "printf %s \"$0\"; exec sleep 60", write].map(str::to_owned).to_vec();
        let size = GridSize { cols: 80, rows: 24 };
        let spec = TerminalSpec { command, cwd: "/".into(), env: Vec::new(), size, previous: None };
        let pty = pty::start(&spec).unwrap();
        (Shared::new(pty.master, None, mpsc::sync_channel(1).0, size).0, pty.child)
    }

    /// macOS keeps a program until somebody has read its output or closed the terminal.
    fn end(shared: Shared, child: &mut Child) {
        drop(shared);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[rstest]
    #[case::with_a_reader(true, true)]
    #[case::nobody_takes_it(false, false)]
    fn given_output_in_the_kernel_when_asked_then_it_is_waited_for_only_with_a_reader(
        #[case] has_reader: bool,
        #[case] expected: bool,
    ) {
        // Given
        let (shared, mut child) = unread("hello");
        poll(&mut [PollFd::new(&shared.master, PollFlags::IN)], None).unwrap();
        shared.has_reader.store(has_reader, Ordering::SeqCst);

        // When
        let has_output = shared.has_output();

        // Then
        end(shared, &mut child);
        assert_eq!(has_output, expected);
    }

    #[rstest]
    #[case::in_its_hands(true)]
    #[case::none_at_all(false)]
    fn given_no_output_in_the_kernel_when_asked_then_only_what_the_reader_holds_is_waited_for(#[case] reading: bool) {
        // Given
        let (shared, mut child) = unread("");
        shared.reading.store(reading, Ordering::SeqCst);

        // When
        let has_output = shared.has_output();

        // Then
        end(shared, &mut child);
        assert_eq!(has_output, reading);
    }

    #[test]
    fn given_bracketed_paste_when_part_written_then_only_the_missing_closing_bytes_are_returned() {
        // Given
        let bytes = b"\x1b[200~note\x1b[201~";
        let after_open = &bytes[6..];
        let inside_text = &bytes[10..];
        let partial_close = &bytes[bytes.len() - 3..];
        let plain = b"note";

        // When
        let opener_only = paste_close_after(bytes, after_open);
        let inside = paste_close_after(bytes, inside_text);
        let inside_close = paste_close_after(bytes, partial_close);
        let inside_open = paste_close_after(bytes, &bytes[3..]);
        let before_open = paste_close_after(bytes, bytes);
        let not_paste = paste_close_after(plain, b"te");
        let complete = paste_close_after(bytes, b"");

        // Then
        assert_eq!(opener_only.as_deref(), Some(b"\x1b[201~".as_slice()));
        assert_eq!(inside.as_deref(), Some(b"\x1b[201~".as_slice()));
        assert_eq!(inside_close.as_deref(), Some(b"01~".as_slice()));
        assert_eq!(inside_open.as_deref(), Some(b"00~\x1b[201~".as_slice()));
        assert_eq!(before_open, None);
        assert_eq!(not_paste, None);
        assert_eq!(complete, None);
    }

    struct Allowed(bool);

    impl Delivery for Allowed {
        fn allowed(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn given_cancelled_guarded_write_when_checked_then_it_stops_before_its_first_byte() {
        // Given
        let reply = Arc::new(Waiting::new());
        reply.cancel();

        // When
        let stop = stopped_timed_out(Some(&reply), None, Instant::now(), 6, 6);
        let part = stopped_timed_out(Some(&reply), None, Instant::now(), 6, 2);

        // Then
        assert!(matches!(stop, Some(Err(TerminalError::InputFull))));
        assert!(matches!(part, Some(Ok(Delivered::Partial))));
    }

    #[test]
    fn given_guarded_write_behind_another_when_the_writer_ends_then_nobody_waits_for_it() {
        // Given
        let (sender, queue) = std::sync::mpsc::channel();
        let receipt = Arc::new(Waiting::new());
        let reply = Some(Promise(receipt.clone()));
        sender.send(Queued { bytes: b"note".to_vec(), delivery: None, reply, deadline: None }).unwrap();

        // When
        drop(queue);

        // Then
        assert!(matches!(receipt.wait(std::time::Duration::ZERO), Some(Err(TerminalError::Ended))));
    }

    #[test]
    fn given_guarded_write_when_taking_it_back_then_it_is_told_whether_any_of_it_may_have_been_written() {
        // Given
        let (waiting, begun, blocked) = (Waiting::new(), Waiting::new(), Waiting::new());
        begun.begin();
        blocked.begin();
        blocked.pause();

        // When
        let nothing_written = [&waiting, &begun, &blocked].map(DeliveryReceipt::cancel);

        // Then
        assert_eq!(nothing_written, [true, false, true]);
        assert_eq!([&waiting, &begun, &blocked].map(Waiting::begin), [false, false, false]);
    }

    #[test]
    fn given_expired_guarded_write_when_checked_then_it_stops_before_its_first_byte() {
        // Given
        let now = Instant::now();

        // When
        let stop = stopped_timed_out(None, Some(now), now, 6, 6);
        let part = stopped_timed_out(None, Some(now), now, 6, 2);

        // Then
        assert!(matches!(stop, Some(Err(TerminalError::InputFull))));
        assert!(matches!(part, Some(Ok(Delivered::Partial))));
    }

    #[test]
    fn given_guard_check_outlives_deadline_when_checked_again_then_no_byte_is_written() {
        // Given
        let allowed: Arc<dyn Delivery> = Arc::new(Allowed(true));
        let (start, until) = (Instant::now(), Instant::now() + Duration::from_secs(5));

        // When
        let before =
            stopped_timed_out(None, Some(until), start, 6, 6).or_else(|| stopped_refused(Some(&allowed), 6, 6));
        let after = stopped_timed_out(None, Some(until), start + Duration::from_secs(6), 6, 6);

        // Then
        assert!(before.is_none());
        assert!(matches!(after, Some(Err(TerminalError::InputFull))));
    }

    #[test]
    fn given_delivery_guard_when_checked_then_refusal_is_rejected_and_allowed_proceeds() {
        // Given
        let denied: Arc<dyn Delivery> = Arc::new(Allowed(false));
        let allowed: Arc<dyn Delivery> = Arc::new(Allowed(true));
        let now = Instant::now();
        let until = now + Duration::from_secs(5);

        // When
        let leftover = stopped_timed_out(None, Some(until), now, 6, 6).or_else(|| stopped_refused(Some(&denied), 6, 6));
        let refused = stopped_refused(Some(&denied), 6, 6);
        let part = stopped_refused(Some(&denied), 6, 2);
        let go = stopped_timed_out(None, Some(until), now, 6, 6)
            .or_else(|| stopped_refused(Some(&allowed), 6, 6))
            .or_else(|| stopped_timed_out(None, Some(until), now, 6, 6));

        // Then
        assert!(leftover.is_some());
        assert!(matches!(refused, Some(Ok(Delivered::Rejected))));
        assert!(matches!(part, Some(Ok(Delivered::Partial))));
        assert!(go.is_none());
    }

    #[test]
    fn given_recoverable_write_outcome_when_deciding_the_writer_then_it_keeps_running() {
        // Given
        let recoverable =
            [Err(TerminalError::InputFull), Ok(Delivered::Partial), Ok(Delivered::Rejected), Ok(Delivered::All)];

        // When
        let keeps_running = recoverable.iter().all(|outcome| !stops_writer(outcome));
        let stops = stops_writer(&Err(TerminalError::Ended));

        // Then
        assert!(keeps_running);
        assert!(stops);
    }
}
