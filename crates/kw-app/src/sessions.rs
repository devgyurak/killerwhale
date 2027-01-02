//! Running terminals and the records of ended ones.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kw_core::agent::{Agent, may_be_asking};
use kw_core::id::{AgentId, SessionId, WorkspaceId};
use kw_core::path::CanonicalPath;
use kw_core::project::{Millis, Workspace};
use kw_core::removal::{Known, Working};
use kw_core::session::{
    Draft, GridSize, Session, SessionState, clears_line, is_bystander, is_ctrl_c, is_helper, is_interrupt, is_ours,
    is_shell, program,
};

use crate::agents::{AgentPorts, Agents, Place, TitleTry};
use crate::api::{Failure, FailureKind};
use crate::changes::Changes;
use crate::ports::{
    Attachment, Change, Clock, Delivered, Delivery, DeliveryReceipt, Files, HeldFolder, Ids, LiveSessions, Process,
    Processes, Screens, Store, StoreError, Terminal, TerminalError, TerminalEvent, TerminalNotice, TerminalSpec,
    Terminals,
};

const SESSION: &str = "session";

#[derive(Clone)]
pub struct SessionPorts {
    pub store: Arc<dyn Store>,
    pub screens: Arc<dyn Screens>,
    pub terminals: Arc<dyn Terminals>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn Ids>,
    pub processes: Arc<dyn Processes>,
    pub files: Arc<dyn Files>,
}

struct Live {
    terminal: Arc<dyn Terminal>,
    /// Output count at the last saved screen.
    saved_at: u64,
    /// How often somebody has typed something.
    typed: u64,
    /// A guarded paste is queued or being written; its bytes are reserved in the draft and automated sends stay out.
    pasting: bool,
    /// A partial paste left the input line unknown until the user clears it.
    unknown: bool,
    /// The draft before the reserved paste bytes, to roll back a rejected paste.
    paste_before: Draft,
    /// What the user typed while the reserved paste was in flight, to roll back a rejected paste.
    typed_during: Vec<u8>,
    /// Ctrl-C arrived while the reserved paste was in flight, so a partial result leaves the line cleared.
    paste_cancelled: bool,
    /// The folder it was started in. None when it could not be opened.
    folder: Option<Box<dyn HeldFolder>>,
    /// Somebody has ended it before the daemon did.
    is_stopped: bool,
}

/// What became of a guarded paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paste {
    All,
    Rejected,
    /// Some bytes may have reached the terminal; its input line is unknown until the user clears it.
    Partial,
}

#[derive(Default)]
struct Table {
    records: BTreeMap<SessionId, Session>,
    live: HashMap<SessionId, Live>,
    /// Workspace of the folder each terminal has moved to, as of the last `assign`. Removing it would pull the folder away.
    standing: HashMap<SessionId, WorkspaceId>,
    /// Terminals being started. They have a record and count as live already.
    starting: HashSet<SessionId>,
    /// Terminals in which somebody has typed text and not submitted it.
    drafts: HashMap<SessionId, Draft>,
    /// Workspaces being removed. No terminal may start there.
    closing: HashSet<WorkspaceId>,
    /// The daemon is ending. No terminal may start any more.
    shut: bool,
}

impl Table {
    /// Does the terminal belong to the workspace, or say that it has moved there? Any program can print that, so it counts
    /// only when the system does not tell where the programs are.
    fn is_at(&self, id: &SessionId, workspace: &WorkspaceId) -> bool {
        self.belongs(id, workspace) || self.standing.get(id) == Some(workspace)
    }

    /// Same, with what the system tells.
    fn is_in(&self, id: &SessionId, workspace: &Workspace, inside: Option<&Inside>) -> bool {
        match inside {
            Some(inside) => self.belongs(id, &workspace.id) || inside.terminals.contains(id),
            None => self.is_at(id, &workspace.id),
        }
    }

    fn belongs(&self, id: &SessionId, workspace: &WorkspaceId) -> bool {
        self.records.get(id).and_then(|session| session.workspace.as_ref()) == Some(workspace)
    }

    /// First processes of the terminals.
    fn leaders(&self) -> HashMap<u32, SessionId> {
        self.live.iter().filter_map(|(id, live)| Some((live.terminal.leader()?, id.clone()))).collect()
    }
}

/// Programs in a folder: terminals of ours, and processes elsewhere.
#[derive(Default)]
struct Inside {
    terminals: HashSet<SessionId>,
    /// Terminals with a program that hides its folder. They count, but are not ended for a folder they may not be in.
    unclear: HashSet<SessionId>,
    others: Vec<u32>,
}

pub struct Sessions {
    ports: SessionPorts,
    changes: Arc<Changes>,
    agents: Arc<Agents>,
    /// Added to the environment of every terminal.
    env: Vec<(String, String)>,
    table: Mutex<Table>,
}

/// While held, no terminal starts in the workspace.
pub struct Closing<'a> {
    sessions: &'a Sessions,
    workspace: WorkspaceId,
}

impl Drop for Closing<'_> {
    fn drop(&mut self) {
        self.sessions.table().closing.remove(&self.workspace);
    }
}

pub struct NewTerminal<'a> {
    /// None makes a new one.
    pub id: Option<SessionId>,
    pub workspace: Option<&'a Workspace>,
    pub dir: PathBuf,
    pub command: Vec<String>,
    /// Runs in the login shell first. Not repeated by a restart.
    pub first: Option<Vec<String>>,
    pub name: Option<String>,
    pub size: GridSize,
}

fn stored(e: StoreError) -> Failure {
    Failure::new(FailureKind::Unavailable, e.to_string())
}

/// Small enough to fit into the queue of a terminal once the program reads again.
const INPUT_PIECE: usize = 64 * 1024;
/// Programs get three seconds before they are killed.
const LONGEST_END: std::time::Duration = std::time::Duration::from_secs(10);
const INPUT_RETRY: std::time::Duration = std::time::Duration::from_millis(10);
/// How long a program may take to read what is pasted for somebody else than the user.
const SETTLING: Duration = Duration::from_secs(10);
/// How soon a note that was taken back is not written any more.
const STOP_LOOK: Duration = Duration::from_millis(20);

pub(crate) fn terminal_failure(e: TerminalError) -> Failure {
    let kind = match e {
        TerminalError::Ended | TerminalError::InputFull => FailureKind::Conflict,
        TerminalError::Spawn { .. } | TerminalError::Failed(_) => FailureKind::Unavailable,
    };
    Failure::new(kind, e.to_string())
}

fn not_found(id: &SessionId) -> Failure {
    Failure::new(FailureKind::NotFound, format!("no such session: {id}"))
}

fn ended(id: &SessionId) -> Failure {
    Failure::new(FailureKind::Conflict, format!("session {id} has ended"))
}

fn record(session: &Session) -> Result<Change, Failure> {
    let json = serde_json::to_string(session).map_err(|e| Failure::new(FailureKind::Unavailable, e.to_string()))?;
    Ok(Change::Put { kind: SESSION, id: session.id.to_string(), json })
}

/// A workspace that is in another place now.
#[derive(Debug, Clone)]
pub struct Move {
    pub workspace: WorkspaceId,
    pub from: CanonicalPath,
    pub to: CanonicalPath,
}

impl Move {
    pub(crate) fn rebased(&self, path: &Path) -> Option<PathBuf> {
        rebased(path, self.from.as_path(), self.to.as_path())
    }
}

/// Where something is now that was in a folder before that was moved.
fn rebased(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    // An empty rest would leave a slash at the end.
    path.strip_prefix(from).ok().map(|rest| if rest.as_os_str().is_empty() { to.into() } else { to.join(rest) })
}

/// The same for a folder above `from`, when one further up got a new name in its place.
fn above(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let (mut from, mut to) = (from, to);
    while from != path && from.file_name() == to.file_name() {
        (from, to) = (from.parent()?, to.parent()?);
    }
    let mut roots = (from, to);
    while roots.0.file_name() == roots.1.file_name() {
        roots = (roots.0.parent()?, roots.1.parent()?);
    }
    (from == path && roots.0.parent() == roots.1.parent()).then(|| to.into())
}

impl Sessions {
    /// Records that still say "running" belong to a daemon that is gone.
    pub fn open(
        ports: SessionPorts,
        agents: AgentPorts,
        changes: Arc<Changes>,
        env: Vec<(String, String)>,
    ) -> Result<Self, Failure> {
        let mut records = BTreeMap::new();
        let mut updates = Vec::new();
        for (id, json) in ports.store.load(SESSION).map_err(stored)? {
            let mut session: Session = serde_json::from_str(&json).map_err(|e| {
                Failure::new(FailureKind::Unavailable, format!("stored session {id} is unreadable: {e}"))
            })?;
            if session.interrupt() {
                updates.push(record(&session)?);
            }
            records.insert(session.id.clone(), session);
        }
        ports.store.commit(&updates).map_err(stored)?;
        let agents = Arc::new(Agents::open(agents, changes.clone(), &records.keys().cloned().collect())?);
        Ok(Self { ports, changes, agents, env, table: Mutex::new(Table { records, ..Table::default() }) })
    }

    pub fn agents(&self) -> &Arc<Agents> {
        &self.agents
    }

    /// Re-reads the title of each running terminal, after a scan may have added an agent while a title arrived.
    pub fn claim_titles(&self) {
        let sessions: Vec<_> = {
            let table = self.table();
            table
                .records
                .iter()
                .filter(|(id, session)| {
                    session.is_running() && !session.title.is_empty() && table.live.contains_key(*id)
                })
                .map(|(id, _)| {
                    let front = table.live.get(id).and_then(|live| live.terminal.foreground());
                    (id.clone(), front)
                })
                .collect()
        };
        for (id, front) in &sessions {
            self.agents.prefetch_terminals(id, &[*front]);
        }
        let table = self.table();
        let mut changed = false;
        for (id, session) in table
            .records
            .iter()
            .filter(|(id, session)| session.is_running() && !session.title.is_empty() && table.live.contains_key(*id))
        {
            changed |= self.agents.claim_title(id, &session.title, session.title_at, session.title_front);
        }
        drop(table);
        if changed {
            self.changes.announce();
        }
    }

    /// Where agents can be running.
    pub fn places(&self) -> Vec<Place> {
        let table = self.table();
        let place = |(id, live): (&SessionId, &Live)| {
            let session = table.records.get(id)?;
            Some(Place {
                session: id.clone(),
                leader: live.terminal.leader()?,
                title: session.title.clone(),
                title_at: session.title_at,
                title_front: session.title_front,
                foreground: live.terminal.foreground(),
            })
        };
        table.live.iter().filter_map(place).collect()
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn all(&self) -> Vec<Session> {
        let mut all: Vec<_> = self.table().records.values().cloned().collect();
        all.sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
        all
    }

    pub fn get(&self, id: &SessionId) -> Result<Session, Failure> {
        self.table().records.get(id).cloned().ok_or_else(|| not_found(id))
    }

    fn live(&self, id: &SessionId) -> Result<Arc<dyn Terminal>, Failure> {
        let table = self.table();
        if let Some(live) = table.live.get(id) {
            return Ok(live.terminal.clone());
        }
        Err(if table.records.contains_key(id) { ended(id) } else { not_found(id) })
    }

    /// Stops new terminals in a workspace until the result is dropped.
    pub fn close(&self, workspace: &WorkspaceId) -> Result<Closing<'_>, Failure> {
        if !self.table().closing.insert(workspace.clone()) {
            return Err(Failure::new(FailureKind::Conflict, "the workspace is already being removed"));
        }
        Ok(Closing { sessions: self, workspace: workspace.clone() })
    }

    /// A name for a new terminal.
    pub fn fresh_id(&self) -> SessionId {
        SessionId::new(format!("{}_{}", SessionId::PREFIX, self.ports.ids.fresh()))
    }

    pub fn create(self: &Arc<Self>, new: NewTerminal<'_>) -> Result<Session, Failure> {
        let session = Session {
            id: new.id.unwrap_or_else(|| self.fresh_id()),
            workspace: new.workspace.map(|w| w.id.clone()),
            start_dir: new.dir.clone(),
            cwd: new.dir,
            command: new.command,
            name: new.name,
            title: String::new(),
            title_at: 0,
            title_front: None,
            size: new.size.clamped(),
            started_at: self.ports.clock.now(),
            state: SessionState::Running,
        };
        self.start(session, new.workspace, None, new.first)
    }

    /// Runs the command again in `dir`. `workspace` is the owner of `dir` now.
    pub fn restart(
        self: &Arc<Self>,
        id: &SessionId,
        dir: PathBuf,
        workspace: Option<&Workspace>,
        size: Option<GridSize>,
        first: Option<Vec<String>>,
    ) -> Result<Session, Failure> {
        let mut session = self.get(id)?;
        if session.is_running() {
            return Err(Failure::new(FailureKind::Conflict, format!("session {id} is still running")));
        }
        session.workspace = workspace.map(|w| w.id.clone());
        // The start folder decides the owner, so it has to move along with it.
        session.start_dir.clone_from(&dir);
        session.cwd = dir;
        session.size = size.unwrap_or(session.size).clamped();
        session.started_at = self.ports.clock.now();
        session.title.clear();
        session.title_at = 0;
        session.title_front = None;
        session.state = SessionState::Running;
        // An unreadable screen only costs the old output.
        let previous = self.ports.screens.load(id).unwrap_or_default();
        self.start(session, workspace, previous, first)
    }

    fn start(
        self: &Arc<Self>,
        session: Session,
        workspace: Option<&Workspace>,
        previous: Option<Vec<u8>>,
        first: Option<Vec<String>>,
    ) -> Result<Session, Failure> {
        let id = session.id.clone();
        // From here on the record is what counts: the terminal may report something, or even end, before `spawn` returns,
        // and its folder may get another owner.
        let before = self.reserve(session.clone())?;
        let folder = self.ports.files.hold(&session.start_dir).ok();
        let started = self.spawn(&session, workspace, previous, first);
        let mut table = self.table();
        table.starting.remove(&id);
        let result = match started {
            Ok(terminal) => {
                let session = table.records.get(&id).cloned().unwrap_or(session);
                if table.shut {
                    // The daemon began to end meanwhile and has not seen this one.
                    terminal.terminate();
                }
                if session.is_running() {
                    table.live.insert(
                        id,
                        Live {
                            terminal,
                            saved_at: 0,
                            typed: 0,
                            pasting: false,
                            unknown: false,
                            paste_before: Draft::default(),
                            typed_during: Vec::new(),
                            paste_cancelled: false,
                            folder,
                            is_stopped: false,
                        },
                    );
                }
                Ok(session)
            }
            Err(failure) => {
                // A terminal that never ran leaves no trace.
                let undo = match before {
                    Some(before) => {
                        let undo = record(&before).ok();
                        table.records.insert(id, before);
                        undo
                    }
                    None => {
                        table.records.remove(&id);
                        Some(Change::Delete { kind: SESSION, id: id.to_string() })
                    }
                };
                // At worst the next daemon shows it as interrupted.
                let _ = self.ports.store.commit(undo.as_slice());
                Err(failure)
            }
        };
        drop(table);
        self.changes.announce();
        result
    }

    /// Puts the record in place and returns the one it replaces.
    fn reserve(&self, session: Session) -> Result<Option<Session>, Failure> {
        let mut table = self.table();
        if table.shut {
            return Err(Failure::new(FailureKind::Conflict, "the daemon is ending"));
        }
        if session.workspace.as_ref().is_some_and(|w| table.closing.contains(w)) {
            return Err(Failure::new(FailureKind::Conflict, "the workspace is being removed"));
        }
        if table.live.contains_key(&session.id) || table.starting.contains(&session.id) {
            return Err(Failure::new(FailureKind::Conflict, format!("session {} is still running", session.id)));
        }
        table.starting.insert(session.id.clone());
        Ok(table.records.insert(session.id.clone(), session))
    }

    fn spawn(
        self: &Arc<Self>,
        session: &Session,
        workspace: Option<&Workspace>,
        previous: Option<Vec<u8>>,
        first: Option<Vec<String>>,
    ) -> Result<Arc<dyn Terminal>, Failure> {
        // Recorded first: a terminal nobody knows about could not be counted or stopped after a crash.
        self.ports.store.commit(&[record(session)?]).map_err(stored)?;
        let mut env = self.env.clone();
        env.push(("KILLERWHALE_SESSION".into(), session.id.to_string()));
        if let Some(workspace) = workspace {
            env.push(("KILLERWHALE_WORKSPACE".into(), workspace.id.to_string()));
            env.push(("KILLERWHALE_WORKSPACE_PATH".into(), workspace.path.as_path().to_string_lossy().into_owned()));
            if let Some(port) = workspace.port_base {
                env.push(("KILLERWHALE_PORT".into(), port.to_string()));
            }
        }
        let spec = TerminalSpec {
            command: first.unwrap_or_else(|| session.command.clone()),
            cwd: session.cwd.clone(),
            env,
            size: session.size,
            previous,
        };
        let (weak, id) = (Arc::downgrade(self), session.id.clone());
        let sink = Box::new(move |notice| {
            if let Some(sessions) = weak.upgrade() {
                sessions.notice(&id, notice);
            }
        });
        self.ports.terminals.spawn(&spec, sink).map_err(terminal_failure)
    }

    fn notice(&self, id: &SessionId, notice: TerminalNotice) {
        if let TerminalNotice::ProgramAt { signal, foreground, after, stable } = &notice {
            let (signal, foreground, after, stable) = (*signal, *foreground, *after, *stable);
            if !self.table().records.contains_key(id) {
                return;
            }
            if stable {
                self.agents.heard_at(id, signal, foreground);
            } else {
                self.agents.heard_unsure(id, signal, foreground, after);
            }
            return;
        }
        if let TerminalNotice::TitleAt { foreground, after, .. } = &notice {
            let front = {
                let table = self.table();
                if !table.records.contains_key(id) {
                    return;
                }
                table.live.get(id).and_then(|live| live.terminal.foreground())
            };
            self.agents.prefetch_terminals(id, &[*foreground, *after, front]);
        }
        let now = self.ports.clock.now();
        let mut table = self.table();
        if let TerminalNotice::Exited { screen: Some(screen), .. } = &notice {
            // Under the lock, or a checkpoint taken earlier could be written over it. Without it the ended session shows
            // its last checkpoint.
            let _ = self.ports.screens.save(id, screen);
        }
        let is_stopped = table.live.get(id).is_some_and(|live| live.is_stopped);
        let is_cut_off = table.shut && !is_stopped;
        let leader = table.live.get(id).and_then(|live| live.terminal.leader());
        let Some(session) = table.records.get_mut(id) else { return };
        let mut keep = false;
        match notice {
            // Programs animate the title many times a second, so it is only stored with other changes.
            TerminalNotice::TitleAt { title, foreground, after, stable, at } => {
                if stable {
                    self.agents.titled_at(id, &title, foreground, leader, now, at);
                    session.title_front = foreground;
                } else {
                    let recovered = [foreground, after]
                        .into_iter()
                        .enumerate()
                        .filter_map(|(index, front)| front.map(|front| (index == 1, front)))
                        .find(|(after, front)| {
                            let trying = if *after { TitleTry::After { before: foreground } } else { TitleTry::First };
                            self.agents.titled_after(id, &title, *front, trying, now, at)
                        })
                        .map(|(_, front)| front);
                    if let Some(front) = recovered {
                        session.title_front = Some(front);
                    } else {
                        self.agents.titled_unknown(id);
                        session.title_front = None;
                    }
                }
                session.title = title;
                session.title_at = at;
            }
            TerminalNotice::Cwd(dir) => {
                keep = session.cwd != dir;
                session.cwd = dir;
            }
            // The terminal turns Title and Program into TitleAt and ProgramAt before passing them on.
            TerminalNotice::Title(_)
            | TerminalNotice::Bell
            | TerminalNotice::Notification { .. }
            | TerminalNotice::Program(_)
            | TerminalNotice::ProgramAt { .. } => return,
            TerminalNotice::Exited { code, .. } => {
                // One that ends with the daemon can go on in the next one.
                // Some shells end with an ordinary code when they are stopped, which would look like a result.
                let code = code.filter(|_| !is_stopped);
                session.state =
                    if is_cut_off { SessionState::Interrupted } else { SessionState::Exited { code, at: now } };
                keep = true;
            }
        }
        let session = session.clone();
        if !session.is_running() {
            table.live.remove(id);
            table.drafts.remove(id);
        }
        // Stored under the lock, so an older state cannot be written over a newer one.
        if keep && let Ok(change) = record(&session) {
            let _ = self.ports.store.commit(&[change]);
        }
        drop(table);
        self.changes.announce();
    }

    /// Current screen and what follows. For an ended session, its last screen.
    /// The way to type into the run of a terminal that is going on now.
    pub fn input(self: &Arc<Self>, id: &SessionId) -> Result<TerminalInput, Failure> {
        Ok(TerminalInput { sessions: self.clone(), id: id.clone(), terminal: self.live(id)? })
    }

    /// Without a way to type when the terminal has ended.
    pub fn attach(
        self: &Arc<Self>,
        id: &SessionId,
        size: Option<GridSize>,
    ) -> Result<(Attachment, Option<TerminalInput>), Failure> {
        match self.input(id) {
            Ok(input) => {
                if let Some(size) = size {
                    input.resize(size)?;
                }
                match input.terminal.attach() {
                    Ok(attachment) => return Ok((attachment, Some(input))),
                    Err(TerminalError::Ended) => {}
                    Err(e) => return Err(terminal_failure(e)),
                }
            }
            Err(e) if e.kind == FailureKind::NotFound => return Err(e),
            Err(_) => {}
        }
        let session = self.get(id)?;
        let snapshot = self.last_screen(id)?;
        let (sender, events) = std::sync::mpsc::sync_channel(1);
        let code = if let SessionState::Exited { code, .. } = session.state { code } else { None };
        let _ = sender.send(TerminalEvent::Exited(code));
        Ok((Attachment { size: session.size, snapshot, events }, None))
    }

    pub fn write(self: &Arc<Self>, id: &SessionId, bytes: &[u8]) -> Result<(), Failure> {
        self.input(id)?.write_whole(bytes)
    }

    pub(crate) fn wait(&self, time: std::time::Duration) {
        self.ports.clock.wait(time);
    }

    /// Everything typed goes through here. What is known about the input line changes together with it, so that nobody
    /// decides on something that is about to change. False when `only_if` says no and nothing was typed. With such a
    /// condition it is our own Enter, which does not count as typing, and never answers a question.
    fn type_in(
        self: &Arc<Self>,
        id: &SessionId,
        terminal: &Arc<dyn Terminal>,
        bytes: &[u8],
        only_if: Option<KeyCheck<'_>>,
    ) -> Result<bool, TerminalError> {
        // Ownership is checked without the sessions lock; the guard below rechecks ownership, process and folder under it.
        if let Some(guard) = only_if.as_ref() {
            match (&guard.target.worktree, guard.verified_cwd) {
                (Some(worktree), Some(path)) => {
                    if !worktree.owner.still_owner(&worktree.workspace, path) {
                        return Ok(false);
                    }
                }
                (Some(_), None) => return Ok(false),
                (None, _) => {}
            }
        }
        // What answers a question is no draft. The group is read before the key, so a child that ends from it still names its agent.
        let front = terminal.foreground();
        let target = self.agents.id_at(id, front);
        let mut table = self.table();
        let mut draft = table.drafts.get(id).cloned().unwrap_or_default();
        // The terminal may have been restarted, and the line of the new one is another.
        let Some(live) = table.live.get_mut(id).filter(|live| Arc::ptr_eq(&live.terminal, terminal)) else {
            return Err(TerminalError::Ended);
        };
        let is_answer = match only_if.as_ref() {
            Some(guard) => {
                let now_front = terminal.foreground();
                if !guard_allows(&self.agents, &guard.target, now_front, guard.verified_cwd)
                    || !(guard.allows)(live, &draft)
                {
                    return Ok(false);
                }
                if let (Some(worktree), Some(path)) = (&guard.target.worktree, guard.verified_cwd)
                    && !worktree.owner.still_owner(&worktree.workspace, path)
                {
                    return Ok(false);
                }
                false
            }
            // Another one can be in the background of the same terminal, and ask something there.
            None => {
                target.as_ref().and_then(|target| self.agents.get(target).ok()).is_some_and(|agent| agent.is_asking())
            }
        };
        match &only_if {
            None => terminal.write(bytes)?,
            Some(guard) => {
                let Some(delivery) = self.delivery(terminal.clone(), &guard.target, guard.verified_cwd, false, false)
                else {
                    return Ok(false);
                };
                for key in bytes {
                    if !terminal.press_guarded(*key, delivery.clone())? {
                        return Ok(false);
                    }
                }
            }
        }
        live.typed += u64::from(only_if.is_none());
        let was_empty = draft.is_empty();
        draft.type_in(bytes);
        if was_empty && is_answer {
            draft.forget_text();
        }
        // A draft that was deleted says nothing: it knows only what arrived for certain, and only the beginning of that.
        let is_cleared = only_if.is_none() && clears_line(bytes);
        if is_cleared {
            live.unknown = false;
        }
        if only_if.is_none() && live.pasting {
            live.typed_during.extend_from_slice(bytes);
            live.paste_cancelled |= is_cleared;
        }
        if draft == Draft::default() {
            table.drafts.remove(id);
        } else {
            table.drafts.insert(id.clone(), draft);
        }
        drop(table);
        if is_interrupt(bytes)
            && let Some(target) = target.as_ref()
        {
            self.agents.interrupt_agent(target, is_ctrl_c(bytes));
        }
        Ok(true)
    }

    /// Text typed now would be mixed with what somebody is writing, or a partial paste left the line unknown.
    pub fn has_draft(&self, id: &SessionId) -> bool {
        let table = self.table();
        table.live.get(id).is_some_and(|live| live.unknown || live.pasting)
            || table.drafts.get(id).is_some_and(|draft| !draft.is_empty())
    }

    /// Did a partial paste leave the input line unknown?
    pub fn input_unknown(&self, id: &SessionId) -> bool {
        self.table().live.get(id).is_some_and(|live| live.unknown)
    }

    /// Pastes bytes only while the target agent, foreground process, worktree, and line are still as checked. The
    /// delivery guard is checked by the terminal writer before writing, the sessions lock is released while waiting for
    /// its result, the paste bytes are reserved in the draft while in flight so user typing stays after them, and a
    /// rejected paste rolls the reservation back.
    #[expect(
        clippy::too_many_arguments,
        reason = "the sessions lock, terminal, target, verified folder, count, bytes, wake hook and cancellation"
    )]
    pub(crate) fn paste_untouched(
        self: &Arc<Self>,
        id: &SessionId,
        terminal: &Arc<dyn Terminal>,
        target: &Target<'_>,
        verified_cwd: Option<&Path>,
        typed: u64,
        bytes: &[u8],
        when_queued: impl FnOnce(),
        stop: &dyn Fn() -> bool,
    ) -> Result<Paste, TerminalError> {
        let receipt = {
            let mut table = self.table();
            let now_front = terminal.foreground();
            let bound = guard_allows(&self.agents, target, now_front, verified_cwd);
            let draft = table.drafts.get(id).cloned().unwrap_or_default();
            let Some(delivery) = self.delivery(terminal.clone(), target, verified_cwd, target.needs_paste, true) else {
                return Ok(Paste::Rejected);
            };
            let Some(live) = table.live.get(id).filter(|live| Arc::ptr_eq(&live.terminal, terminal)) else {
                return Err(TerminalError::Ended);
            };
            if !bound || live.typed != typed || !draft.is_empty() || live.pasting || live.unknown {
                return Ok(Paste::Rejected);
            }
            let receipt = terminal.write_guarded(bytes, delivery)?;
            let Some(live) = table.live.get_mut(id).filter(|live| Arc::ptr_eq(&live.terminal, terminal)) else {
                receipt.cancel();
                return Err(TerminalError::Ended);
            };
            live.pasting = true;
            live.paste_before = draft.clone();
            live.typed_during.clear();
            live.paste_cancelled = false;
            let mut reserved = draft;
            reserved.type_in(bytes);
            if reserved == Draft::default() {
                table.drafts.remove(id);
            } else {
                table.drafts.insert(id.clone(), reserved);
            }
            receipt
        };
        when_queued();
        let outcome = settle(receipt.as_ref(), stop);
        let mut table = self.table();
        let Some(live) = table.live.get_mut(id).filter(|live| Arc::ptr_eq(&live.terminal, terminal)) else {
            return Err(TerminalError::Ended);
        };
        live.pasting = false;
        let rejected = matches!(outcome, Some(Ok(Delivered::Rejected)) | Some(Err(TerminalError::InputFull)));
        if matches!(outcome, None | Some(Ok(Delivered::Partial))) {
            live.unknown = !live.paste_cancelled;
            live.paste_cancelled = false;
            live.paste_before = Draft::default();
            live.typed_during.clear();
            return Ok(Paste::Partial);
        }
        if rejected {
            live.paste_cancelled = false;
            let mut back = std::mem::take(&mut live.paste_before);
            let during = std::mem::take(&mut live.typed_during);
            back.type_in(&during);
            if back == Draft::default() {
                table.drafts.remove(id);
            } else {
                table.drafts.insert(id.clone(), back);
            }
            return Ok(Paste::Rejected);
        }
        if let Some(Err(e)) = outcome {
            live.paste_cancelled = false;
            live.paste_before = Draft::default();
            live.typed_during.clear();
            return Err(e);
        }
        live.typed += 1;
        live.paste_cancelled = false;
        live.paste_before = Draft::default();
        live.typed_during.clear();
        drop(table);
        if is_interrupt(bytes) {
            let target = self.agents.id_at(id, terminal.foreground());
            if let Some(target) = target.as_ref() {
                self.agents.interrupt_agent(target, is_ctrl_c(bytes));
            }
        }
        Ok(Paste::All)
    }

    fn delivery(
        self: &Arc<Self>,
        terminal: Arc<dyn Terminal>,
        target: &Target<'_>,
        verified_cwd: Option<&Path>,
        needs_paste: bool,
        check_owner: bool,
    ) -> Option<Arc<dyn Delivery>> {
        let agent = self.agents.get(target.agent).ok()?;
        let harness = if target.worktree.is_some() { Some(self.agents.live_process(&agent)?) } else { None };
        Some(Arc::new(BoundDelivery {
            sessions: self.clone(),
            terminal,
            agent: target.agent.clone(),
            front: target.front,
            harness,
            worktree: target.worktree.clone().map(|worktree| (worktree, verified_cwd.map(Path::to_path_buf))),
            check_owner,
            checks_asking: target.checks_asking,
            needs_paste,
        }))
    }

    /// The terminal as it runs now. It stays that one when somebody starts the session again.
    pub(crate) fn running_terminal(&self, id: &SessionId) -> Option<Arc<dyn Terminal>> {
        self.live(id).ok()
    }

    /// The daemon is ending, and its terminals end because of that.
    pub fn is_shut(&self) -> bool {
        self.table().shut
    }

    pub fn resize(self: &Arc<Self>, id: &SessionId, size: GridSize) -> Result<(), Failure> {
        self.input(id)?.resize(size)
    }

    /// Empty when the session ended before a screen was saved.
    fn last_screen(&self, id: &SessionId) -> Result<Vec<u8>, Failure> {
        let screen = self.ports.screens.load(id).map_err(|e| {
            Failure::new(FailureKind::Unavailable, format!("the screen of session {id} is unreadable: {e}"))
        })?;
        Ok(screen.unwrap_or_default())
    }

    /// Screen and scrollback. For an ended session, as it was at the end.
    pub fn text(&self, id: &SessionId) -> Result<String, Failure> {
        match self.live(id).map(|terminal| terminal.text()) {
            Ok(Err(TerminalError::Ended)) => {}
            Ok(result) => return result.map_err(terminal_failure),
            Err(e) if e.kind == FailureKind::NotFound => return Err(e),
            Err(_) => {}
        }
        let screen = self.last_screen(id)?;
        if screen.is_empty() {
            Ok(String::new())
        } else {
            self.ports.terminals.text_of(&screen).map_err(terminal_failure)
        }
    }

    /// Returns once the program was told to end. The record changes when it did.
    pub fn stop(&self, id: &SessionId) -> Result<(), Failure> {
        let terminal = self.live(id)?;
        {
            let mut table = self.table();
            // The daemon ends them all when it does, and then the next one can go on with them.
            let is_shut = table.shut;
            if let Some(live) = table.live.get_mut(id) {
                live.is_stopped |= !is_shut;
            }
        }
        terminal.terminate();
        Ok(())
    }

    /// Ends a terminal and drops its record. Without `force` only when nothing would be lost.
    pub fn close_terminal(&self, id: &SessionId, force: bool) -> Result<(), Failure> {
        let live = self.table().live.get(id).map(|live| live.terminal.clone());
        if let Some(terminal) = live {
            if !force && !terminal.leader().is_some_and(|leader| self.is_idle(leader)) {
                return Err(Failure::new(FailureKind::Conflict, format!("something runs in terminal {id}")));
            }
            terminal.terminate();
            self.await_end(id);
        }
        self.forget(id)
    }

    /// Ends a terminal only when its shell is idle and nobody has typed in it, for automatic launch cleanup. The input
    /// guard is held through the final check and termination so typing started meanwhile is not cut off. One that has
    /// ended by itself stays with its last output, and so does one that was started again since `started_at`.
    pub fn close_terminal_untouched(&self, id: &SessionId, started_at: Millis) -> Result<(), Failure> {
        let (terminal, typed) = {
            let table = self.table();
            let is_same = table.records.get(id).is_some_and(|session| session.started_at == started_at);
            let Some(live) = table.live.get(id).filter(|_| is_same) else {
                return Err(Failure::new(FailureKind::Conflict, format!("terminal {id} has ended by itself")));
            };
            let typed = live.typed > 0 || table.drafts.get(id).is_some_and(|draft| !draft.is_empty());
            (live.terminal.clone(), typed)
        };
        let is_untouched = |table: &Table, terminal: &Arc<dyn Terminal>| {
            let Some(live) = table.live.get(id).filter(|live| Arc::ptr_eq(&live.terminal, terminal)) else {
                return false;
            };
            live.typed == 0
                && !live.pasting
                && !live.unknown
                && !table.drafts.get(id).is_some_and(|draft| !draft.is_empty())
        };
        let Some(leader) = terminal.leader() else {
            return Err(Failure::new(FailureKind::Conflict, format!("terminal {id} has work or typed input")));
        };
        if typed || !self.is_idle(leader) {
            return Err(Failure::new(FailureKind::Conflict, format!("terminal {id} has work or typed input")));
        }
        {
            let table = self.table();
            // Something can have begun since the processes were looked at, and this takes no time.
            if !is_untouched(&table, &terminal) || terminal.foreground() != Some(leader) {
                return Err(Failure::new(FailureKind::Conflict, format!("terminal {id} has work or typed input")));
            }
            terminal.terminate();
        }
        self.await_end(id);
        self.forget(id)
    }

    fn await_end(&self, id: &SessionId) {
        let until = std::time::Instant::now() + LONGEST_END;
        while self.table().live.contains_key(id) && std::time::Instant::now() < until {
            std::thread::sleep(INPUT_RETRY);
        }
    }

    /// Ends the program of a terminal, which stays.
    pub fn stop_and_wait(&self, id: &SessionId) -> Result<(), Failure> {
        self.stop(id)?;
        self.await_end(id);
        if self.table().live.contains_key(id) {
            return Err(Failure::new(FailureKind::Conflict, format!("what runs in terminal {id} does not end")));
        }
        Ok(())
    }

    /// Names of the programs that end with a terminal and are neither its agent, nor what has started that, nor what works
    /// for it. None when the system does not tell.
    pub fn beside(&self, id: &SessionId, agent: Option<u32>) -> Option<Vec<String>> {
        let leader = self.table().live.get(id)?.terminal.leader()?;
        let agent = agent?;
        let all = self.ports.processes.list().ok()?;
        let parents: HashMap<_, _> = all.iter().map(|process| (process.pid, process.parent)).collect();
        let above = |pid: u32| std::iter::successors(parents.get(&pid).copied(), |pid| parents.get(pid).copied());
        let above_agent: Vec<_> = above(agent).take(MAX_ANCESTORS).collect();
        let others = all.iter().filter(|process| {
            let is_its = process.pid == agent || above(process.pid).take(MAX_ANCESTORS).any(|pid| pid == agent);
            let is_known = is_its || process.pid == leader || above_agent.contains(&process.pid);
            !is_known && self.ports.processes.session_of(process.pid) == Some(leader)
        });
        let name = |process: &Process| program(&process.arguments).to_owned();
        Some(others.map(name).collect::<std::collections::BTreeSet<_>>().into_iter().collect())
    }

    /// Does this shell wait at its prompt, with nothing in the background? No when the system does not tell.
    fn is_idle(&self, leader: u32) -> bool {
        let processes = &self.ports.processes;
        let waits = processes.terminal_of(leader).is_some_and(|now| now.is_own && now.reads_keys);
        let is_alone = |running: Vec<Process>| {
            running.iter().all(|process| match process.pid == leader {
                true => is_shell(&process.arguments),
                false => match processes.session_of(process.pid) {
                    Some(other) => other != leader,
                    // A program without a terminal cannot be in ours. One that has a terminal might be, unless it has
                    // gone since the list was taken.
                    None => {
                        let has_gone = |now: Vec<Process>| now.iter().all(|other| other.pid != process.pid);
                        !process.interactive || processes.list().is_ok_and(has_gone)
                    }
                },
            })
        };
        waits && processes.list().is_ok_and(is_alone)
    }

    /// Ends the terminals of a workspace, those with a program in its folder, and those that are just starting, and waits
    /// until nothing runs there. Programs outside our terminals are not ended. The error names what is left. Returns how
    /// many terminals may still be there, because they have a program that hides its folder.
    pub fn end_all_in(&self, workspace: &Workspace, timeout: std::time::Duration) -> Result<u32, Vec<u32>> {
        let until = std::time::Instant::now() + timeout;
        let (mut told, mut wanted) = (HashSet::new(), None);
        let mut were_ours = false;
        loop {
            // When the system does not tell, the user has confirmed that, and our own terminals still count.
            let found = self.inside(workspace);
            let of_agents = self.with_agents_of(workspace);
            let left: Vec<_> = {
                let table = self.table();
                let ids = table.live.keys().chain(&table.starting);
                let ours = ids.filter(|id| table.is_in(id, workspace, found.as_ref()) || of_agents.contains(*id));
                ours.map(|id| (id.clone(), table.live.get(id).map(|live| live.terminal.clone()))).collect()
            };
            let inside = found.unwrap_or_default();
            // One that ended during the look is not in the table any more, but its last programs may still be there.
            let was_seen = !inside.terminals.is_empty();
            were_ours |= was_seen;
            let mut pids = inside.others;
            // The user has confirmed the end of those that were there, and not of one that comes meanwhile.
            let is_new = |id: &SessionId| wanted.as_ref().is_some_and(|wanted: &HashSet<_>| !wanted.contains(id));
            if left.iter().any(|(id, _)| is_new(id)) {
                let new = left.iter().filter(|(id, _)| is_new(id));
                pids.extend(new.filter_map(|(_, terminal)| terminal.as_ref()?.leader()));
                return Err(pids);
            }
            wanted.get_or_insert_with(|| left.iter().map(|(id, _)| id.clone()).collect());
            for (id, terminal) in &left {
                let Some(terminal) = terminal else { continue };
                pids.extend(terminal.leader());
                if told.insert(id.clone()) {
                    terminal.terminate();
                }
            }
            if left.is_empty() && pids.is_empty() && !was_seen {
                return Ok(u32::try_from(inside.unclear.len()).unwrap_or(u32::MAX));
            }
            if std::time::Instant::now() >= until || (left.is_empty() && told.is_empty() && !were_ours) {
                return Err(pids);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// Would `end_all_in` end this terminal?
    pub fn is_in(&self, id: &SessionId, workspace: &Workspace) -> bool {
        let inside = self.inside(workspace);
        self.with_agents_of(workspace).contains(id) || self.table().is_in(id, workspace, inside.as_ref())
    }

    /// Terminals with an agent that belongs to a workspace. They count for it also when they have moved elsewhere for now.
    fn with_agents_of(&self, workspace: &Workspace) -> HashSet<SessionId> {
        let Known::Yes(agents) = self.agents.living_in(&workspace.id) else { return HashSet::new() };
        agents.into_iter().filter_map(|agent| agent.session).collect()
    }

    /// What runs in the folder of a workspace. None when the system does not tell. Programs can go on in one that is gone.
    fn inside(&self, workspace: &Workspace) -> Option<Inside> {
        let leaders = self.table().leaders();
        let processes = &self.ports.processes;
        let running = processes.list().ok()?;
        let parents: HashMap<_, _> = running.iter().map(|process| (process.pid, process)).collect();
        // The folder of another user's program is secret, as after `sudo`. It was started from the folder of a parent.
        let started_in = |pid: u32| {
            let line = std::iter::successors(Some(pid), |pid| parents.get(pid).map(|process| process.parent));
            line.take(MAX_ANCESTORS).find_map(|pid| processes.cwd(pid))
        };
        // At its prompt, or it waits for the `kw` that asks us.
        let waits = |pid: u32| {
            processes.terminal_of(pid).is_some_and(|now| {
                (now.is_own && now.reads_keys) || parents.get(&now.foreground).is_some_and(|p| is_ours(&p.arguments))
            })
        };
        let is_ours_to_ask = |process: &Process| {
            let line = std::iter::successors(Some(process), |process| parents.get(&process.parent).copied());
            is_helper(process.interactive, line.take(MAX_ANCESTORS).map(|process| process.arguments.as_slice()))
        };
        let is_harmless = |process: &Process, parent: Option<&[String]>| {
            is_ours_to_ask(process)
                || is_bystander(&process.arguments, process.interactive, parent)
                    && (is_ours(&process.arguments) || waits(process.pid))
        };
        let is_inside = |dir: PathBuf| CanonicalPath::new(dir).is_ok_and(|dir| workspace.holds(&dir));
        let mut inside = Inside::default();
        for process in &running {
            let parent = parents.get(&process.parent).map(|parent| parent.arguments.as_slice());
            let terminal = processes.session_of(process.pid).and_then(|leader| leaders.get(&leader));
            let here = processes.cwd(process.pid).map(is_inside);
            match (terminal, here) {
                // It has ended since they were listed. A terminal where something is built starts many short ones.
                (_, None) if processes.session_of(process.pid).is_none() => {}
                (Some(terminal), Some(true)) => drop(inside.terminals.insert(terminal.clone())),
                // Of another user. It may be anywhere.
                (Some(terminal), None) => drop(inside.unclear.insert(terminal.clone())),
                (None, here)
                    if here.or_else(|| started_in(process.pid).map(is_inside)) == Some(true)
                        && !is_harmless(process, parent) =>
                {
                    inside.others.push(process.pid);
                }
                _ => {}
            }
        }
        Some(inside)
    }

    /// Programs of a workspace that do not run in one of our terminals, so we do not end them.
    pub fn outsiders(&self, workspace: &Workspace) -> BTreeSet<u32> {
        let agents = self.agents.living_in(&workspace.id);
        let agents = if let Known::Yes(agents) = agents { agents } else { Vec::new() };
        outside(self.inside(workspace).unwrap_or_default().others, &agents)
    }

    /// Workspaces were moved. Terminals that run know where their folder is, the others go along with the workspace. All
    /// moves are applied at once: one may lead to where another begins.
    pub fn follow(&self, moves: &[Move]) {
        if moves.is_empty() {
            return;
        }
        let is_there = |dir: &Path| self.ports.files.is_dir(dir);
        // The innermost one that holds the folder.
        let of = |dir: &Path| {
            let holding = moves.iter().filter(|of| dir.starts_with(of.from.as_path()));
            holding.max_by_key(|of| of.from.as_path().components().count())
        };
        let mut table = self.table();
        let mut updates = Vec::new();
        let Table { records, live, .. } = &mut *table;
        for session in records.values_mut() {
            let is_held = live.get(&session.id).is_some_and(|live| live.folder.is_some());
            let own = moves.iter().find(|of| session.workspace.as_ref() == Some(&of.workspace));
            // Something else may have been made in the old place, and terminals may have been started there since then.
            let start = own
                .and_then(|own| own.rebased(&session.start_dir))
                .or_else(|| {
                    of(&session.start_dir).filter(|_| !is_there(&session.start_dir))?.rebased(&session.start_dir)
                })
                .filter(|_| !is_held);
            // One that is held was moved along only if that folder is in the new place.
            let held = live.get(&session.id).and_then(|live| live.folder.as_ref()?.path());
            let went_along =
                |own: &&Move| held.as_ref().map_or(start.is_some(), |now| now.starts_with(own.to.as_path()));
            let along = |dir: &Path| {
                let own = own.filter(went_along).and_then(|own| own.rebased(dir));
                own.or_else(|| of(dir).filter(|_| !is_there(dir))?.rebased(dir))
            };
            // A shell reports the way it went, which may lead through links such as `/tmp` on macOS.
            let real = || self.ports.files.canonicalize_lossy(&session.cwd).ok();
            let cwd = along(&session.cwd).or_else(|| along(real()?.as_path()));
            if start.is_some() || cwd.is_some() {
                session.start_dir = start.unwrap_or_else(|| session.start_dir.clone());
                session.cwd = cwd.unwrap_or_else(|| session.cwd.clone());
                updates.extend(record(session).ok());
            }
        }
        let _ = self.ports.store.commit(&updates);
    }

    /// Applies the current owner of each session's folders: `started` for the one it was started in, which has no links,
    /// and `current` for the one it reports. They return None when they cannot tell. A folder that was moved to another
    /// workspace, or along with its own, takes its terminals with it.
    pub fn assign(
        &self,
        started: impl Fn(&Path) -> Option<Option<WorkspaceId>>,
        current: impl Fn(&Path) -> Option<Option<WorkspaceId>>,
    ) {
        let mut table = self.table();
        let mut updates = Vec::new();
        let Table { records, standing, live, .. } = &mut *table;
        for session in records.values_mut() {
            let folder = live.get(&session.id).and_then(|live| live.folder.as_ref());
            let moved = folder.and_then(|folder| folder.path()).filter(|path| *path != session.start_dir);
            if let Some(path) = moved
                && matches!(started(&path), Some(Some(_)))
            {
                let cwd = rebased(&session.cwd, &session.start_dir, &path);
                // When the old one is still a part of the same worktree, only the folder it was started in went elsewhere,
                // and one outside of the worktree did not move along with it.
                let was_inside = standing.get(&session.id) == session.workspace.as_ref();
                let has_moved = || {
                    let is_same = current(&session.cwd).is_some_and(|owner| owner == session.workspace);
                    was_inside && !is_same || !self.ports.files.is_dir(&session.cwd)
                };
                let above = || above(&session.cwd, &session.start_dir, &path).filter(|_| has_moved());
                if let Some(cwd) = cwd.or_else(above) {
                    session.cwd = cwd;
                }
                session.start_dir = path;
                updates.extend(record(session).ok());
            }
            match current(&session.cwd) {
                Some(Some(workspace)) => drop(standing.insert(session.id.clone(), workspace)),
                Some(None) => drop(standing.remove(&session.id)),
                None => {}
            }
            let Some(workspace) = started(&session.start_dir) else { continue };
            if session.workspace != workspace {
                session.workspace = workspace;
                updates.extend(record(session).ok());
            }
        }
        // Worked out again on every start, so a failed write only delays it.
        let _ = self.ports.store.commit(&updates);
    }

    pub fn rename(&self, id: &SessionId, name: Option<String>) -> Result<Session, Failure> {
        let mut table = self.table();
        let session = table.records.get_mut(id).ok_or_else(|| not_found(id))?;
        let renamed = Session { name: name.filter(|n| !n.trim().is_empty()), ..session.clone() };
        self.ports.store.commit(&[record(&renamed)?]).map_err(stored)?;
        *session = renamed.clone();
        drop(table);
        self.changes.announce();
        Ok(renamed)
    }

    pub fn forget(&self, id: &SessionId) -> Result<(), Failure> {
        let mut table = self.table();
        if table.live.contains_key(id) || table.starting.contains(id) {
            return Err(Failure::new(FailureKind::Conflict, format!("session {id} is still running; stop it first")));
        }
        if !table.records.contains_key(id) {
            return Err(not_found(id));
        }
        let gone = Change::Delete { kind: SESSION, id: id.to_string() };
        self.ports.store.commit(&[gone]).map_err(stored)?;
        table.records.remove(id);
        table.standing.remove(id);
        drop(table);
        // A leftover file is harmless and never shown.
        let _ = self.ports.screens.delete(id);
        self.agents.forget(id);
        self.changes.announce();
        Ok(())
    }

    pub fn running(&self) -> usize {
        let table = self.table();
        table.live.len() + table.starting.len()
    }

    /// Lets no new terminal start, for good. Refused with the number of terminals that would end, unless forced.
    pub fn shut(&self, force: bool) -> Result<(), usize> {
        let mut table = self.table();
        let running = table.live.len() + table.starting.len();
        if running > 0 && !force {
            return Err(running);
        }
        table.shut = true;
        self.agents.leave();
        Ok(())
    }

    /// Saves the screens that changed since the last call, for a daemon that dies without warning.
    pub fn checkpoint(&self) {
        let due: Vec<_> = {
            let table = self.table();
            let changed = table.live.iter().filter(|(_, live)| live.terminal.output_count() != live.saved_at);
            changed.map(|(id, live)| (id.clone(), live.terminal.clone())).collect()
        };
        for (id, terminal) in due {
            let count = terminal.output_count();
            let Ok(screen) = terminal.snapshot() else { continue };
            let mut table = self.table();
            // It may have ended or been restarted meanwhile, and then has a newer screen.
            if let Some(live) = table.live.get_mut(&id)
                && Arc::ptr_eq(&live.terminal, &terminal)
                && self.ports.screens.save(&id, &screen).is_ok()
            {
                live.saved_at = count;
            }
        }
    }
}

/// Guards against a circle in a list that was read while processes came and went.
const MAX_ANCESTORS: usize = 32;

fn outside(programs: Vec<u32>, agents: &[Agent]) -> BTreeSet<u32> {
    let agents = agents.iter().filter(|agent| agent.session.is_none()).filter_map(|agent| agent.pid);
    programs.into_iter().chain(agents).collect()
}

/// Decides by the terminal and what is on its input line.
type LineCheck<'a> = &'a dyn Fn(&Live, &Draft) -> bool;

/// Resolves the workspace a live folder belongs to by git-aware ownership.
pub trait WorkspaceOracle: Send + Sync {
    fn owner(&self, dir: &Path) -> Option<WorkspaceId>;
    /// Cheap recheck against cached ownership and the folder's identity, without running git, for the terminal writer.
    fn still_owner(&self, workspace: &WorkspaceId, dir: &Path) -> bool {
        self.owner(dir).as_ref() == Some(workspace)
    }
}

struct OwnerFn<F>(F);

impl<F: Fn(&Path) -> Option<WorkspaceId> + Send + Sync> WorkspaceOracle for OwnerFn<F> {
    fn owner(&self, dir: &Path) -> Option<WorkspaceId> {
        (self.0)(dir)
    }
}

/// The worktree a review note belongs to, and how a live folder resolves to its owner.
#[derive(Clone)]
pub struct WorktreeCheck {
    pub workspace: WorkspaceId,
    pub owner: Arc<dyn WorkspaceOracle>,
}

impl WorktreeCheck {
    pub fn new(workspace: WorkspaceId, owner: impl Fn(&Path) -> Option<WorkspaceId> + Send + Sync + 'static) -> Self {
        Self { workspace, owner: Arc::new(OwnerFn(owner)) }
    }
}

/// The agent, foreground group, and worktree a guarded write is bound to.
#[derive(Clone)]
pub struct Target<'a> {
    pub agent: &'a AgentId,
    /// Foreground process group checked before the key; the terminal must still have it in front.
    pub front: u32,
    pub worktree: Option<WorktreeCheck>,
    /// Refuse an agent that may be asking something, as `ready` did.
    pub checks_asking: bool,
    /// The paste needs bracketed paste mode, checked again by the queued writer.
    pub needs_paste: bool,
}

struct KeyCheck<'a> {
    target: Target<'a>,
    verified_cwd: Option<&'a Path>,
    allows: LineCheck<'a>,
}

/// Checks the bound agent under the sessions lock, right before the write or Enter. The worktree ownership was resolved
/// outside the lock; here only the same live folder and process may still be there.
fn guard_allows(agents: &Agents, target: &Target<'_>, now_front: Option<u32>, verified_cwd: Option<&Path>) -> bool {
    if now_front != Some(target.front) {
        return false;
    }
    let Ok(agent) = agents.get(target.agent) else { return false };
    if !agent.is_alive() || agent.is_asking() {
        return false;
    }
    if target.checks_asking && may_be_asking(&agent) {
        return false;
    }
    if !agents.is_in_front(&agent, now_front) {
        return false;
    }
    match (&target.worktree, verified_cwd, agents.live_cwd(&agent)) {
        (Some(_), Some(verified), Some(now)) => verified == now,
        (Some(_), _, _) => false,
        (None, _, _) => true,
    }
}

/// Binds queued bytes to the verified recipient even after the sessions lock is released.
struct BoundDelivery {
    sessions: Arc<Sessions>,
    terminal: Arc<dyn Terminal>,
    agent: AgentId,
    front: u32,
    /// The harness process and start time the write belongs to; None for a prompt that does not need a verified harness.
    harness: Option<(u32, Option<u64>)>,
    /// No check, or the worktree rule with the verified folder path (None when it could not be verified).
    worktree: Option<(WorktreeCheck, Option<PathBuf>)>,
    /// Whether the cached ownership is checked here as well; the guard of Enter resolves it before the sessions lock.
    check_owner: bool,
    checks_asking: bool,
    needs_paste: bool,
}

/// Waits for what becomes of a guarded write, and takes it back when nobody wants it any more or the program does not read.
/// None when it is not known how much was written.
fn settle(receipt: &dyn DeliveryReceipt, stop: &dyn Fn() -> bool) -> Option<Result<Delivered, TerminalError>> {
    let until = Instant::now() + SETTLING;
    loop {
        if let Some(outcome) = receipt.wait(STOP_LOOK) {
            return Some(outcome);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || stop() {
            // Some of it may have been written, and then the writer still has to close the paste and tell.
            return if receipt.cancel() { Some(Ok(Delivered::Rejected)) } else { receipt.wait(left) };
        }
    }
}

impl Delivery for BoundDelivery {
    fn allowed(&self) -> bool {
        let agents = self.sessions.agents();
        let Ok(agent) = agents.get(&self.agent) else { return false };
        if !agent.is_alive() || agent.is_asking() {
            return false;
        }
        if self.checks_asking && may_be_asking(&agent) {
            return false;
        }
        if self.needs_paste && !self.terminal.bracketed_paste().unwrap_or(false) {
            return false;
        }
        if self.harness.is_some_and(|harness| agents.live_process(&agent) != Some(harness)) {
            return false;
        }
        if self.terminal.foreground() != Some(self.front) || !agents.is_in_front(&agent, Some(self.front)) {
            return false;
        }
        match &self.worktree {
            Some((worktree, Some(path))) => {
                agents.live_cwd(&agent).as_ref() == Some(path)
                    && (!self.check_owner || worktree.owner.still_owner(&worktree.workspace, path))
            }
            Some(_) => false,
            None => true,
        }
    }
}

/// Input for one run of a terminal. After a restart it does not reach the new program: whoever types has not seen it.
pub struct TerminalInput {
    sessions: Arc<Sessions>,
    id: SessionId,
    terminal: Arc<dyn Terminal>,
}

impl TerminalInput {
    /// All of it, or nothing when the program has not read what it got before and there is no room for it.
    pub fn write_whole(&self, bytes: &[u8]) -> Result<(), Failure> {
        self.sessions.type_in(&self.id, &self.terminal, bytes, None).map(drop).map_err(terminal_failure)
    }

    /// Resolves the live folder against the target's worktree outside the sessions lock.
    fn verified_cwd(&self, target: &Target<'_>) -> Option<Option<PathBuf>> {
        let Some(worktree) = target.worktree.as_ref() else { return Some(None) };
        let agent = self.sessions.agents().get(target.agent).ok()?;
        let cwd = self.sessions.agents().live_cwd(&agent)?;
        let owner = worktree.owner.owner(&cwd)?;
        (owner == worktree.workspace).then_some(Some(cwd))
    }

    /// Puts a prompt on the line only while the target agent, foreground process, and worktree are still there, the line
    /// is still empty, and nobody typed since `typed`, telling whether all, none, or only part may have been written.
    pub fn paste_untouched_status(&self, target: &Target<'_>, typed: u64, bytes: &[u8]) -> Result<Paste, Failure> {
        self.paste_untouched_status_when(target, typed, bytes, || {}, &|| false)
    }

    /// The same, calling `when_queued` once the bytes are queued and before waiting for the writer. What the writer has
    /// not written when `stop` says so is not written any more.
    pub fn paste_untouched_status_when(
        &self,
        target: &Target<'_>,
        typed: u64,
        bytes: &[u8],
        when_queued: impl FnOnce(),
        stop: &dyn Fn() -> bool,
    ) -> Result<Paste, Failure> {
        let Some(verified) = self.verified_cwd(target) else { return Ok(Paste::Rejected) };
        self.sessions
            .paste_untouched(&self.id, &self.terminal, target, verified.as_deref(), typed, bytes, when_queued, stop)
            .map_err(terminal_failure)
    }

    pub fn paste_untouched(&self, target: &Target<'_>, typed: u64, bytes: &[u8]) -> Result<bool, Failure> {
        Ok(self.paste_untouched_status(target, typed, bytes)? == Paste::All)
    }

    /// For somebody who types or pastes: waits while the program does not read, so that nothing in the middle is missing.
    /// Gives up when `wanted` says so.
    pub fn write_all(&self, bytes: &[u8], wanted: impl Fn() -> bool) -> Result<(), Failure> {
        for piece in bytes.chunks(INPUT_PIECE) {
            loop {
                match self.sessions.type_in(&self.id, &self.terminal, piece, None) {
                    Err(TerminalError::InputFull) if wanted() => std::thread::sleep(INPUT_RETRY),
                    other => break other.map(drop).map_err(terminal_failure)?,
                }
            }
        }
        Ok(())
    }

    pub fn session(&self) -> &SessionId {
        &self.id
    }

    /// Process group that reads what is typed.
    pub fn foreground(&self) -> Option<u32> {
        self.terminal.foreground()
    }

    /// Does the program in front take bracketed paste?
    pub fn bracketed_paste(&self) -> Result<bool, Failure> {
        self.terminal.bracketed_paste().map_err(terminal_failure)
    }

    pub fn is_same_run(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.terminal, &other.terminal)
    }

    /// How often somebody has typed something into this run.
    pub fn typing_count(&self) -> u64 {
        self.sessions.table().live.get(&self.id).map_or(0, |live| live.typed)
    }

    /// Grows with every piece of output.
    pub fn output_count(&self) -> u64 {
        self.terminal.output_count()
    }

    /// Presses Enter, unless the agent asks something, somebody has typed something since that count, or something else is on the input line than
    /// `line` allows. Tells whether it did. It does not count as typing. The program has it when this returns.
    pub fn submit_untouched(
        &self,
        target: &Target<'_>,
        count: u64,
        line: impl Fn(&Draft) -> bool,
    ) -> Result<bool, TerminalError> {
        let Some(verified) = self.verified_cwd(target) else { return Ok(false) };
        let is_untouched = |live: &Live, draft: &Draft| live.typed == count && line(draft);
        let guard = KeyCheck { target: target.clone(), verified_cwd: verified.as_deref(), allows: &is_untouched };
        self.sessions.type_in(&self.id, &self.terminal, b"\r", Some(guard))
    }

    pub fn resize(&self, size: GridSize) -> Result<(), Failure> {
        self.terminal.resize(size).map_err(terminal_failure)?;
        let mut table = self.sessions.table();
        let is_current = table.live.get(&self.id).is_some_and(|live| Arc::ptr_eq(&live.terminal, &self.terminal));
        if let Some(session) = table.records.get_mut(&self.id).filter(|_| is_current) {
            session.size = size.clamped();
        }
        Ok(())
    }
}

impl LiveSessions for Sessions {
    /// Goes by where the programs really are, too: a shell does not say so when it changes the folder, and a server may
    /// have outlived the terminal it was started in.
    fn count_in(&self, workspace: &Workspace) -> Known<Working> {
        let Some(inside) = self.inside(workspace) else { return Known::Unknown };
        let mut terminals: HashSet<_> = inside.terminals.union(&inside.unclear).cloned().collect();
        {
            let table = self.table();
            let ids = table.live.keys().chain(&table.starting);
            terminals.extend(ids.filter(|id| table.belongs(id, &workspace.id)).cloned());
        }
        // They count also when they have moved elsewhere for now.
        let Known::Yes(agents) = self.agents.living_in(&workspace.id) else { return Known::Unknown };
        let outside = outside(inside.others, &agents);
        terminals.extend(agents.into_iter().filter_map(|agent| agent.session));
        let count = |number: usize| u32::try_from(number).unwrap_or(u32::MAX);
        Known::Yes(Working { terminals: count(terminals.len()), outside: count(outside.len()) })
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::between_both("/a/trees/fix/packages", "/a/trees/new/packages/web", Some("/a/trees/new/packages"))]
    #[case::the_renamed_one("/a/trees/fix", "/a/trees/new/packages/web", Some("/a/trees/new"))]
    #[case::above_all("/a/trees", "/a/trees/new/packages/web", None)]
    #[case::beside_it("/a/trees/fix/docs", "/a/trees/new/packages/web", None)]
    #[case::only_the_last_one_moved_away("/a/trees/fix/packages", "/b/web", None)]
    fn given_folder_above_the_one_that_was_followed_when_a_folder_was_renamed_then_it_went_along(
        #[case] path: &str,
        #[case] to: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let from = Path::new("/a/trees/fix/packages/web");

        // When
        let now = above(Path::new(path), from, Path::new(to));

        // Then
        assert_eq!(now.as_deref(), expected.map(Path::new));
    }
}
