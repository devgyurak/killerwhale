//! In-memory ports whose timing a test controls.

#![allow(dead_code, reason = "each test binary uses a different subset")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use kw_app::ports::{
    Attachment, Change, Clock, Ids, NoticeSink, Screens, Store, StoreError, Terminal, TerminalError, TerminalSpec,
    Terminals,
};
use kw_core::id::SessionId;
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
}

struct FakeTerminal(Arc<Mutex<Option<Hook>>>);

impl Terminals for FakeTerminals {
    fn spawn(&self, spec: &TerminalSpec, notices: NoticeSink) -> Result<Arc<dyn Terminal>, TerminalError> {
        self.started.lock().unwrap().push(spec.clone());
        if let Some(hook) = self.while_starting.lock().unwrap().take() {
            hook(&notices);
        }
        self.sinks.lock().unwrap().push(notices);
        Ok(Arc::new(FakeTerminal(self.while_saving.clone())))
    }

    fn text_of(&self, screen: &[u8]) -> Result<String, TerminalError> {
        Ok(String::from_utf8_lossy(screen).into_owned())
    }
}

impl Terminal for FakeTerminal {
    fn attach(&self) -> Result<Attachment, TerminalError> {
        Err(TerminalError::Ended)
    }

    fn write(&self, _: &[u8]) -> Result<(), TerminalError> {
        Ok(())
    }

    fn resize(&self, _: GridSize) -> Result<(), TerminalError> {
        Ok(())
    }

    fn text(&self) -> Result<String, TerminalError> {
        Ok(String::new())
    }

    fn snapshot(&self) -> Result<Vec<u8>, TerminalError> {
        if let Some(hook) = self.0.lock().unwrap().take() {
            hook();
        }
        Ok(b"older".to_vec())
    }

    fn output_count(&self) -> u64 {
        1
    }

    fn foreground(&self) -> Option<u32> {
        None
    }

    fn terminate(&self) {}
}
