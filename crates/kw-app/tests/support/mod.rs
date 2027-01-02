//! In-memory ports whose timing a test controls.

#![allow(dead_code, reason = "each test binary uses a different subset")]

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

use kw_app::ports::{
    Attachment, Change, Clock, Delivered, Delivery, DeliveryReceipt, Files, HeldFolder, Ids, NoticeSink, Process,
    Processes, Screens, Store, StoreError, Terminal, TerminalError, TerminalSpec, TerminalUse, Terminals,
};
use kw_core::id::SessionId;
use kw_core::path::CanonicalPath;
use kw_core::project::Millis;
use kw_core::session::GridSize;

#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<(String, String), String>>, pub AtomicBool);

impl Store for MemoryStore {
    fn load(&self, kind: &str) -> Result<Vec<(String, String)>, StoreError> {
        let all = self.0.lock().unwrap();
        Ok(all.iter().filter(|((k, _), _)| k == kind).map(|((_, id), json)| (id.clone(), json.clone())).collect())
    }

    fn commit(&self, changes: &[Change]) -> Result<(), StoreError> {
        if self.1.load(Ordering::Relaxed) {
            return Err(StoreError::Unavailable("the disk is full".into()));
        }
        let mut all = self.0.lock().unwrap();
        for change in changes {
            match change {
                Change::Put { kind, id, json } => drop(all.insert(((*kind).into(), id.clone()), json.clone())),
                Change::Delete { kind, id } => drop(all.remove(&((*kind).into(), id.clone()))),
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct MemoryScreens(Mutex<HashMap<SessionId, Vec<u8>>>);

impl Screens for MemoryScreens {
    fn save(&self, session: &SessionId, screen: &[u8]) -> std::io::Result<()> {
        self.0.lock().unwrap().insert(session.clone(), screen.to_vec());
        Ok(())
    }

    fn load(&self, session: &SessionId) -> std::io::Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().get(session).cloned())
    }

    fn delete(&self, session: &SessionId) -> std::io::Result<()> {
        self.0.lock().unwrap().remove(session);
        Ok(())
    }
}

/// Time as the test sets it.
#[derive(Default)]
pub struct SetClock(pub AtomicU64, pub Mutex<Option<Hook>>);

impl Clock for SetClock {
    fn now(&self) -> Millis {
        self.0.load(Ordering::SeqCst)
    }

    /// Something can happen meanwhile, which it does once.
    fn wait(&self, _: Duration) {
        let hook = self.1.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
    }
}

#[derive(Default)]
pub struct Counter(AtomicU64);

impl Ids for Counter {
    fn fresh(&self) -> String {
        self.0.fetch_add(1, Ordering::SeqCst).to_string()
    }
}

/// First process of every fake terminal.
pub const LEADER: u32 = 100;

#[derive(Clone)]
struct Made {
    process: Process,
    cwd: PathBuf,
    session: u32,
    group: u32,
    started: u64,
}

/// Processes a test makes up. `None` stands for a system that does not tell.
#[derive(Default)]
pub struct FakeProcesses(
    Mutex<Option<Vec<Made>>>,
    AtomicU64,
    AtomicU64,
    Mutex<HashMap<u32, TerminalUse>>,
    Mutex<HashSet<u32>>,
    Mutex<VecDeque<Hook>>,
    Mutex<HashSet<u32>>,
);

impl FakeProcesses {
    pub fn clear(&self) {
        *self.0.lock().unwrap() = Some(Vec::new());
    }

    /// `command` is split at spaces. The program leads a process group.
    pub fn run(&self, pid: u32, parent: u32, session: u32, command: &str, cwd: &str) {
        let arguments = command.split(' ').map(str::to_owned).collect();
        let process = Process { pid, parent, interactive: true, arguments };
        let started = self.1.fetch_add(1, Ordering::SeqCst);
        let made = Made { process, cwd: cwd.into(), session, group: pid, started };
        self.0.lock().unwrap().get_or_insert_default().push(made);
    }

    /// Puts a program into the process group of another one, as a script without job control does.
    pub fn join(&self, pid: u32, group: u32) {
        self.change(pid, |made| made.group = group);
    }

    fn change(&self, pid: u32, change: impl Fn(&mut Made)) {
        self.0.lock().unwrap().iter_mut().flatten().filter(|made| made.process.pid == pid).for_each(change);
    }

    /// The program changes its folder. An empty one stands for a system that does not tell.
    pub fn move_to(&self, pid: u32, cwd: &str) {
        self.change(pid, |made| made.cwd = cwd.into());
    }

    /// The program replaces itself by another one, as `exec` does.
    pub fn become_program(&self, pid: u32, command: &str) {
        self.change(pid, |made| made.process.arguments = command.split(' ').map(str::to_owned).collect());
    }

    /// A program of another user, whose folder the system does not tell.
    pub fn run_unreadable(&self, pid: u32, parent: u32, session: u32, command: &str) {
        self.run(pid, parent, session, command, "");
    }

    /// Still in the list, as one that ends right after the system made it.
    pub fn end_once_listed(&self, pid: u32) {
        self.4.lock().unwrap().insert(pid);
    }

    pub fn without_terminal(&self, pid: u32) {
        self.change(pid, |made| made.process.interactive = false);
    }

    /// The system does not tell when this program started, as for another user's process.
    pub fn hide_started(&self, pid: u32) {
        self.6.lock().unwrap().insert(pid);
    }

    /// The program that started it has ended.
    pub fn orphan(&self, pid: u32) {
        self.change(pid, |made| made.process.parent = 1);
    }

    /// How often the processes were listed.
    pub fn lists(&self) -> u64 {
        self.2.load(Ordering::SeqCst)
    }

    /// What the terminal of a shell tells. Without this it waits at its prompt.
    pub fn use_terminal(&self, pid: u32, foreground: u32) {
        let now = TerminalUse { foreground, is_own: pid == foreground, reads_keys: false };
        self.3.lock().unwrap().insert(pid, now);
    }

    /// Runs after one of the next looks at the processes. Each look takes one of these.
    pub fn after_listing(&self, hook: impl FnOnce() + Send + 'static) {
        self.5.lock().unwrap().push_back(Box::new(hook));
    }

    pub fn end(&self, pid: u32) {
        self.0.lock().unwrap().iter_mut().for_each(|all| all.retain(|made| made.process.pid != pid));
    }

    pub fn fail(&self) {
        *self.0.lock().unwrap() = None;
    }

    fn find<T>(&self, pid: u32, get: impl Fn(&Made) -> T) -> Option<T> {
        if self.4.lock().unwrap().contains(&pid) {
            return None;
        }
        self.0.lock().unwrap().iter().flatten().find(|made| made.process.pid == pid).map(get)
    }
}

impl Processes for FakeProcesses {
    fn list(&self) -> std::io::Result<Vec<Process>> {
        self.2.fetch_add(1, Ordering::SeqCst);
        let all: Option<Vec<_>> =
            self.0.lock().unwrap().as_ref().map(|all| all.iter().map(|made| made.process.clone()).collect());
        let hook = self.5.lock().unwrap().pop_front();
        if let Some(hook) = hook {
            hook();
        }
        all.ok_or_else(|| std::io::Error::other("not told"))
    }

    fn cwd(&self, pid: u32) -> Option<PathBuf> {
        self.find(pid, |made| made.cwd.clone()).filter(|cwd| !cwd.as_os_str().is_empty())
    }

    fn session_of(&self, pid: u32) -> Option<u32> {
        self.find(pid, |made| made.session)
    }

    fn group_of(&self, pid: u32) -> Option<u32> {
        self.find(pid, |made| made.group)
    }

    fn parent_of(&self, pid: u32) -> Option<u32> {
        self.find(pid, |made| made.process.parent)
    }

    fn started(&self, pid: u32) -> Option<u64> {
        if self.6.lock().unwrap().contains(&pid) {
            return None;
        }
        self.find(pid, |made| made.started)
    }

    fn began(&self, pid: u32) -> Option<SystemTime> {
        self.find(pid, |made| SystemTime::UNIX_EPOCH + Duration::from_secs(made.started))
    }

    fn terminal_of(&self, pid: u32) -> Option<TerminalUse> {
        let waiting = TerminalUse { foreground: pid, is_own: true, reads_keys: true };
        Some(self.3.lock().unwrap().get(&pid).copied().unwrap_or(waiting))
    }
}

pub type Hook = Box<dyn FnOnce() + Send>;
type StartHook = Box<dyn FnOnce(&NoticeSink) + Send>;

/// Terminals that run nothing.
#[derive(Default)]
pub struct FakeTerminals {
    /// Runs while a terminal is starting, before `spawn` returns.
    pub while_starting: Mutex<Option<StartHook>>,
    /// Runs while the next snapshot is taken.
    pub while_saving: Arc<Mutex<Option<Hook>>>,
    pub sinks: Arc<Mutex<Vec<NoticeSink>>>,
    pub started: Mutex<Vec<TerminalSpec>>,
    /// How many were told to end.
    pub terminated: Arc<AtomicU64>,
    /// How many of the next writes find the queue full.
    pub refuse_input: Arc<AtomicU64>,
    /// The program in front does not take bracketed paste.
    pub no_paste: Arc<AtomicBool>,
    pub typed: Arc<Mutex<Vec<u8>>>,
    /// Process group in front of every terminal.
    pub front: Arc<AtomicU32>,
    /// Runs the next time somebody asks which program is in front.
    pub while_looking: Arc<Mutex<Option<Hook>>>,
    /// How much the programs have written.
    pub output: Arc<AtomicU64>,
    /// Guarded writes wait in `guarded` until the test settles them.
    pub defer_guarded: Arc<AtomicBool>,
    /// Guarded writes queued while `defer_guarded` is on.
    pub guarded: Arc<Mutex<VecDeque<HeldGuarded>>>,
}

/// A guarded write that a test releases when it chooses.
pub struct HeldGuarded {
    bytes: Vec<u8>,
    delivery: Arc<dyn Delivery>,
    receipt: Arc<HeldReceipt>,
    typed: Arc<Mutex<Vec<u8>>>,
}

impl HeldGuarded {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Checks the guard now and writes all or nothing, as the terminal writer does when it reaches the write.
    pub fn settle(&self) {
        if self.receipt.is_cancelled.load(Ordering::SeqCst) {
            self.receipt.set(Err(TerminalError::InputFull));
        } else if self.delivery.allowed() {
            self.typed.lock().unwrap().extend_from_slice(&self.bytes);
            self.receipt.set(Ok(Delivered::All));
        } else {
            self.receipt.set(Ok(Delivered::Rejected));
        }
    }

    /// Writes only the first `written` bytes before the program stops reading.
    pub fn settle_partly(&self, written: usize) {
        let written = written.min(self.bytes.len());
        self.typed.lock().unwrap().extend_from_slice(&self.bytes[..written]);
        self.receipt.set(Ok(Delivered::Partial));
    }

    /// Settles with a timeout before any byte was written.
    pub fn settle_full(&self) {
        self.receipt.set(Err(TerminalError::InputFull));
    }
}

struct HeldReceipt {
    outcome: Mutex<Option<Result<Delivered, TerminalError>>>,
    ready: Condvar,
    is_cancelled: AtomicBool,
}

impl HeldReceipt {
    fn new(outcome: Option<Result<Delivered, TerminalError>>) -> Self {
        Self { outcome: Mutex::new(outcome), ready: Condvar::new(), is_cancelled: AtomicBool::new(false) }
    }

    fn set(&self, outcome: Result<Delivered, TerminalError>) {
        *self.outcome.lock().unwrap() = Some(outcome);
        self.ready.notify_all();
    }
}

impl DeliveryReceipt for HeldReceipt {
    fn wait(&self, timeout: Duration) -> Option<Result<Delivered, TerminalError>> {
        let slot = self.outcome.lock().unwrap();
        let (slot, _) = self.ready.wait_timeout_while(slot, timeout, |outcome| outcome.is_none()).unwrap();
        slot.clone()
    }

    fn cancel(&self) -> bool {
        let outcome = self.outcome.lock().unwrap();
        self.is_cancelled.store(true, Ordering::SeqCst);
        outcome.is_none()
    }
}

struct FakeTerminal {
    front: Arc<AtomicU32>,
    while_looking: Arc<Mutex<Option<Hook>>>,
    output: Arc<AtomicU64>,
    while_saving: Arc<Mutex<Option<Hook>>>,
    terminated: Arc<AtomicU64>,
    refuse_input: Arc<AtomicU64>,
    no_paste: Arc<AtomicBool>,
    typed: Arc<Mutex<Vec<u8>>>,
    defer_guarded: Arc<AtomicBool>,
    guarded: Arc<Mutex<VecDeque<HeldGuarded>>>,
}

impl Terminals for FakeTerminals {
    fn spawn(&self, spec: &TerminalSpec, notices: NoticeSink) -> Result<Arc<dyn Terminal>, TerminalError> {
        self.started.lock().unwrap().push(spec.clone());
        if let Some(hook) = self.while_starting.lock().unwrap().take() {
            hook(&notices);
        }
        self.sinks.lock().unwrap().push(notices);
        Ok(Arc::new(FakeTerminal {
            while_saving: self.while_saving.clone(),
            terminated: self.terminated.clone(),
            refuse_input: self.refuse_input.clone(),
            no_paste: self.no_paste.clone(),
            typed: self.typed.clone(),
            front: self.front.clone(),
            while_looking: self.while_looking.clone(),
            output: self.output.clone(),
            defer_guarded: self.defer_guarded.clone(),
            guarded: self.guarded.clone(),
        }))
    }

    fn text_of(&self, screen: &[u8]) -> Result<String, TerminalError> {
        Ok(String::from_utf8_lossy(screen).into_owned())
    }
}

impl Terminal for FakeTerminal {
    fn attach(&self) -> Result<Attachment, TerminalError> {
        Err(TerminalError::Ended)
    }

    fn bracketed_paste(&self) -> Result<bool, TerminalError> {
        Ok(!self.no_paste.load(Ordering::SeqCst))
    }

    fn write(&self, bytes: &[u8]) -> Result<(), TerminalError> {
        let refused = self.refuse_input.load(Ordering::SeqCst);
        if refused > 0 {
            self.refuse_input.store(refused - 1, Ordering::SeqCst);
            return Err(TerminalError::InputFull);
        }
        self.typed.lock().unwrap().extend_from_slice(bytes);
        Ok(())
    }

    fn write_guarded(
        &self,
        bytes: &[u8],
        delivery: Arc<dyn Delivery>,
    ) -> Result<Arc<dyn DeliveryReceipt>, TerminalError> {
        if self.defer_guarded.load(Ordering::SeqCst) {
            let receipt = Arc::new(HeldReceipt::new(None));
            self.guarded.lock().unwrap().push_back(HeldGuarded {
                bytes: bytes.to_vec(),
                delivery,
                receipt: receipt.clone(),
                typed: self.typed.clone(),
            });
            return Ok(receipt);
        }
        if !delivery.allowed() {
            return Ok(Arc::new(HeldReceipt::new(Some(Ok(Delivered::Rejected)))));
        }
        let outcome = self.write(bytes).map(|()| Delivered::All);
        Ok(Arc::new(HeldReceipt::new(Some(outcome))))
    }

    fn press(&self, key: u8) -> Result<(), TerminalError> {
        self.write(&[key])
    }

    fn resize(&self, _: GridSize) -> Result<(), TerminalError> {
        Ok(())
    }

    fn text(&self) -> Result<String, TerminalError> {
        Ok(String::new())
    }

    fn snapshot(&self) -> Result<Vec<u8>, TerminalError> {
        if let Some(hook) = self.while_saving.lock().unwrap().take() {
            hook();
        }
        Ok(b"older".to_vec())
    }

    fn output_count(&self) -> u64 {
        1 + self.output.load(Ordering::SeqCst)
    }

    fn leader(&self) -> Option<u32> {
        Some(LEADER)
    }

    fn foreground(&self) -> Option<u32> {
        let hook = self.while_looking.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        Some(self.front.load(Ordering::SeqCst))
    }

    fn terminate(&self) {
        self.terminated.fetch_add(1, Ordering::SeqCst);
    }
}

/// Waits until something another thread does has happened.
pub fn eventually(mut happened: impl FnMut() -> bool) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !happened() {
        assert!(std::time::Instant::now() < until, "it never happened");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Folders that are elsewhere by now. Nothing else of the file system is used.
#[derive(Default)]
pub struct MovedFolders(pub Arc<Mutex<HashMap<PathBuf, PathBuf>>>);

struct Moved(Arc<Mutex<HashMap<PathBuf, PathBuf>>>, PathBuf);

impl HeldFolder for Moved {
    fn path(&self) -> Option<PathBuf> {
        Some(self.0.lock().unwrap().get(&self.1).unwrap_or(&self.1).clone())
    }
}

impl Files for MovedFolders {
    fn canonicalize(&self, path: &Path) -> std::io::Result<CanonicalPath> {
        Ok(CanonicalPath::new(path).unwrap())
    }
    fn canonicalize_lossy(&self, path: &Path) -> std::io::Result<CanonicalPath> {
        self.canonicalize(path)
    }
    fn ignores_case(&self, _: &Path) -> bool {
        false
    }
    fn identity(&self, _: &Path) -> Option<String> {
        None
    }
    fn is_dir(&self, _: &Path) -> bool {
        true
    }
    fn may_exist(&self, _: &Path) -> bool {
        true
    }
    fn create_dir_all(&self, _: &Path) -> std::io::Result<()> {
        Ok(())
    }
    fn hold(&self, path: &Path) -> std::io::Result<Box<dyn HeldFolder>> {
        Ok(Box::new(Moved(self.0.clone(), path.to_path_buf())))
    }
}
