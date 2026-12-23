//! In-memory ports whose timing a test controls.

#![allow(dead_code, reason = "each test binary uses a different subset")]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use kw_app::ports::{
    Attachment, Change, Clock, Files, HeldFolder, Ids, NoticeSink, Process, Processes, Screens, Store, StoreError,
    Terminal, TerminalError, TerminalSpec, TerminalUse, Terminals,
};
use kw_core::id::SessionId;
use kw_core::path::CanonicalPath;
use kw_core::project::Millis;
use kw_core::session::GridSize;

#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<(String, String), String>>);

impl Store for MemoryStore {
    fn load(&self, kind: &str) -> Result<Vec<(String, String)>, StoreError> {
        let all = self.0.lock().unwrap();
        Ok(all.iter().filter(|((k, _), _)| k == kind).map(|((_, id), json)| (id.clone(), json.clone())).collect())
    }

    fn commit(&self, changes: &[Change]) -> Result<(), StoreError> {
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
pub struct SetClock(pub AtomicU64);

impl Clock for SetClock {
    fn now(&self) -> Millis {
        self.0.load(Ordering::SeqCst)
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

/// Processes a test makes up. `None` stands for a system that does not tell.
#[derive(Default)]
pub struct FakeProcesses(
    Mutex<Option<Vec<(Process, PathBuf, u32)>>>,
    Mutex<HashMap<u32, TerminalUse>>,
    Mutex<HashSet<u32>>,
);

impl FakeProcesses {
    pub fn clear(&self) {
        *self.0.lock().unwrap() = Some(Vec::new());
    }

    pub fn run(&self, pid: u32, parent: u32, session: u32, command: &str, cwd: &str) {
        let process = Process { pid, parent, interactive: true, command: command.into() };
        self.0.lock().unwrap().get_or_insert_default().push((process, cwd.into(), session));
    }

    /// A program of another user, whose folder the system does not tell.
    pub fn run_unreadable(&self, pid: u32, parent: u32, session: u32, command: &str) {
        self.run(pid, parent, session, command, "");
    }

    /// Still in the list, as one that ends right after the system made it.
    pub fn end_once_listed(&self, pid: u32) {
        self.2.lock().unwrap().insert(pid);
    }

    pub fn without_terminal(&self, pid: u32) {
        let mut all = self.0.lock().unwrap();
        all.iter_mut().flatten().filter(|(p, ..)| p.pid == pid).for_each(|(p, ..)| p.interactive = false);
    }

    /// What the terminal of a shell tells. Without this it waits at its prompt.
    pub fn use_terminal(&self, pid: u32, foreground: u32) {
        let now = TerminalUse { foreground, is_own: pid == foreground, reads_keys: false };
        self.1.lock().unwrap().insert(pid, now);
    }

    pub fn end(&self, pid: u32) {
        self.0.lock().unwrap().iter_mut().for_each(|all| all.retain(|(p, ..)| p.pid != pid));
    }

    pub fn fail(&self) {
        *self.0.lock().unwrap() = None;
    }

    fn find<T>(&self, pid: u32, get: impl Fn(&(Process, PathBuf, u32)) -> T) -> Option<T> {
        if self.2.lock().unwrap().contains(&pid) {
            return None;
        }
        self.0.lock().unwrap().iter().flatten().find(|(p, ..)| p.pid == pid).map(get)
    }
}

impl Processes for FakeProcesses {
    fn list(&self) -> std::io::Result<Vec<Process>> {
        let all = self.0.lock().unwrap();
        let all = all.as_ref().ok_or_else(|| std::io::Error::other("not told"))?;
        Ok(all.iter().map(|(process, ..)| process.clone()).collect())
    }

    fn cwd(&self, pid: u32) -> Option<PathBuf> {
        self.find(pid, |(_, cwd, _)| cwd.clone()).filter(|cwd| !cwd.as_os_str().is_empty())
    }

    fn session_of(&self, pid: u32) -> Option<u32> {
        self.find(pid, |(.., session)| *session)
    }

    fn terminal_of(&self, pid: u32) -> Option<TerminalUse> {
        let waiting = TerminalUse { foreground: pid, is_own: true, reads_keys: true };
        Some(self.1.lock().unwrap().get(&pid).copied().unwrap_or(waiting))
    }
}

type Hook = Box<dyn FnOnce() + Send>;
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
    pub typed: Arc<Mutex<Vec<u8>>>,
}

struct FakeTerminal {
    while_saving: Arc<Mutex<Option<Hook>>>,
    terminated: Arc<AtomicU64>,
    refuse_input: Arc<AtomicU64>,
    typed: Arc<Mutex<Vec<u8>>>,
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
            typed: self.typed.clone(),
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

    fn write(&self, bytes: &[u8]) -> Result<(), TerminalError> {
        let refused = self.refuse_input.load(Ordering::SeqCst);
        if refused > 0 {
            self.refuse_input.store(refused - 1, Ordering::SeqCst);
            return Err(TerminalError::InputFull);
        }
        self.typed.lock().unwrap().extend_from_slice(bytes);
        Ok(())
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
        1
    }

    fn leader(&self) -> Option<u32> {
        Some(LEADER)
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
