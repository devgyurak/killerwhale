//! Coding agents: finds them, follows what they do, and remembers them so that they can be resumed.
//!
//! An agent is its process. Which terminal it is in follows from the terminal session of that process, and which
//! workspace it is in from the folder it was started in. Neither comes from an environment variable or from a comparison
//! with the root of a workspace, so an agent started in any subfolder, by any shell, is recognized.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::agent::{Agent, AgentKind, Signal, Source, Status, read_hook, read_title, recognize};
use kw_core::id::{AgentId, SessionId, WorkspaceId};
use kw_core::limits::Limits;
use kw_core::removal::Known;
use serde::Serialize;
use serde_json::Value;

use crate::api::{Failure, FailureKind};
use crate::changes::Changes;
use crate::ports::{Change, Clock, Ids, Process, Processes, Store, StoreError};

const AGENT: &str = "agent";
const LIMITS: &str = "limits";
/// Longest chain of parent processes looked at.
const ANCESTORS: usize = 64;

#[derive(Clone)]
pub struct AgentPorts {
    pub store: Arc<dyn Store>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn Ids>,
    pub processes: Arc<dyn Processes>,
}

/// A running terminal, as far as agents are concerned.
#[derive(Debug, Clone)]
pub struct Place {
    pub session: SessionId,
    /// The first process of the terminal, which leads its terminal session.
    pub leader: u32,
    pub title: String,
}

/// The workspace that owns a folder.
pub type Owner<'a> = &'a dyn Fn(&Path) -> Option<WorkspaceId>;

#[derive(Default)]
struct Table {
    records: BTreeMap<AgentId, Agent>,
    /// Processes looked at before. Those that belong to an agent lead to its process, the others are of no interest.
    seen: HashMap<u32, Option<u32>>,
    /// Status a program sent before its agent was found.
    early: HashMap<SessionId, Signal>,
    limits: BTreeMap<AgentKind, Limits>,
    /// The last look at the processes failed.
    unverified: bool,
}

impl Table {
    fn alive(&self) -> impl Iterator<Item = &Agent> {
        self.records.values().filter(|agent| agent.is_alive())
    }

    fn by_pid(&mut self, pid: u32) -> Option<&mut Agent> {
        let pid = self.seen.get(&pid).copied().flatten().unwrap_or(pid);
        self.records.values_mut().find(|agent| agent.is_alive() && agent.pid == Some(pid))
    }

    /// The agent a terminal shows: the one started last.
    fn in_session(&mut self, session: &SessionId) -> Option<&mut Agent> {
        let own = self.records.values_mut().filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session));
        own.max_by_key(|agent| agent.started_at)
    }
}

pub struct Agents {
    ports: AgentPorts,
    changes: Arc<Changes>,
    table: Mutex<Table>,
    /// One look at the processes at a time.
    scanning: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn put(kind: &'static str, id: &str, value: &impl Serialize) -> Option<Change> {
    Some(Change::Put { kind, id: id.to_owned(), json: serde_json::to_string(value).ok()? })
}

/// Without the prompt, which stays in memory.
fn record(agent: &Agent) -> Option<Change> {
    put(AGENT, agent.id.as_str(), &Agent { task: None, ..agent.clone() })
}

/// What a process has to do with agents.
#[derive(Debug, PartialEq, Eq)]
enum Family {
    /// It belongs to the agent with this process.
    Of(u32, AgentKind),
    /// It belongs to an agent that another agent started.
    Nested,
    None,
}

/// Looks from a process up through its parents. `leaders` are the first processes of our terminals: what is above them is
/// whoever started killerwhale, which may be an agent too.
fn family(processes: &HashMap<u32, &Process>, leaders: &HashSet<u32>, pid: u32) -> Family {
    let mut chain = Vec::new();
    let mut next = processes.get(&pid);
    while let Some(process) = next.filter(|_| chain.len() < ANCESTORS) {
        chain.push((process.pid, recognize(&process.command)));
        next =
            processes.get(&process.parent).filter(|_| !leaders.contains(&process.pid) && process.parent != process.pid);
    }
    let Some(first) = chain.iter().position(|(_, kind)| kind.is_some()) else { return Family::None };
    let kind = chain[first].1;
    // Agents installed as a script start their real program as a child, which is the same agent.
    let same = chain[first..].iter().take_while(|(_, other)| *other == kind).count();
    let top = first + same - 1;
    match kind {
        Some(kind) if chain[top + 1..].iter().all(|(_, other)| other.is_none()) => Family::Of(chain[top].0, kind),
        _ => Family::Nested,
    }
}

impl Agents {
    /// `sessions` are the terminals that still have a record.
    pub fn open(ports: AgentPorts, changes: Arc<Changes>, sessions: &HashSet<SessionId>) -> Result<Self, Failure> {
        let failed = |e: StoreError| Failure::new(FailureKind::Unavailable, e.to_string());
        let mut table = Table::default();
        let mut updates = Vec::new();
        for (id, json) in ports.store.load(AGENT).map_err(failed)? {
            // Losing one is better than not starting: it only serves to resume a conversation.
            let agent = serde_json::from_str::<Agent>(&json).ok();
            let Some(mut agent) = agent.filter(|a| a.session.as_ref().is_some_and(|s| sessions.contains(s))) else {
                updates.push(Change::Delete { kind: AGENT, id });
                continue;
            };
            if agent.is_alive() {
                (agent.ended_at, agent.cut_off) = (Some(ports.clock.now()), true);
                updates.extend(record(&agent));
            }
            table.records.insert(agent.id.clone(), agent);
        }
        for (_, json) in ports.store.load(LIMITS).map_err(failed)? {
            // Asked for again soon.
            if let Ok(limits) = serde_json::from_str::<Limits>(&json) {
                table.limits.insert(limits.kind, limits);
            }
        }
        ports.store.commit(&updates).map_err(failed)?;
        Ok(Self { ports, changes, table: Mutex::new(table), scanning: Mutex::new(()) })
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        lock(&self.table)
    }

    /// A failed write costs at most the chance to resume this agent after a restart of the daemon.
    fn save(&self, changes: impl IntoIterator<Item = Change>) {
        let changes: Vec<_> = changes.into_iter().collect();
        if !changes.is_empty() {
            let _ = self.ports.store.commit(&changes);
        }
    }

    pub fn all(&self) -> Vec<Agent> {
        let mut all: Vec<_> = self.table().records.values().cloned().collect();
        all.sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
        all
    }

    pub fn get(&self, id: &AgentId) -> Result<Agent, Failure> {
        let found = self.table().records.get(id).cloned();
        found.ok_or_else(|| Failure::new(FailureKind::NotFound, format!("no such agent: {id}")))
    }

    pub fn any_alive(&self) -> bool {
        self.table().alive().next().is_some()
    }

    /// An event from a hook of the agent whose process is `pid`.
    pub fn report(&self, kind: AgentKind, pid: u32, event: &Value, places: &[Place], owner: Owner<'_>) {
        if !self.is_known(pid) && !self.look_up(kind, pid, event, places, owner) {
            return;
        }
        let now = self.ports.clock.now();
        let mut table = self.table();
        let Some(agent) = table.by_pid(pid) else { return };
        // The agent's own kind: some run the hooks of others as well.
        let Some(report) = read_hook(agent.kind, event) else { return };
        let mut changed = false;
        let moved = report.conversation.is_some() && agent.conversation != report.conversation;
        if moved {
            agent.conversation = report.conversation;
            changed = true;
        }
        if report.task.is_some() {
            changed |= agent.task != report.task;
            agent.task = report.task;
        }
        if let Some(signal) = report.signal {
            changed |= agent.status.apply(signal, Source::Hook, now);
        }
        let update = record(agent).filter(|_| moved);
        self.save(update);
        drop(table);
        if changed {
            self.changes.announce();
        }
    }

    fn is_known(&self, pid: u32) -> bool {
        self.table().by_pid(pid).is_some()
    }

    /// Finds the agent a hook speaks for. False when it is none of ours.
    fn look_up(&self, kind: AgentKind, pid: u32, event: &Value, places: &[Place], owner: Owner<'_>) -> bool {
        if self.table().seen.get(&pid) == Some(&None) {
            return false;
        }
        let Ok(processes) = self.ports.processes.list() else { return false };
        let by_pid: HashMap<_, _> = processes.iter().map(|process| (process.pid, process)).collect();
        let leaders = places.iter().map(|place| place.leader).collect();
        let (root, kind) = match family(&by_pid, &leaders, pid) {
            Family::Of(root, kind) => (root, kind),
            // Started through a program we do not know. It has our hook, so it is the agent it says it is.
            Family::None => (pid, kind),
            Family::Nested => {
                self.table().seen.insert(pid, None);
                return false;
            }
        };
        let Some(process) = by_pid.get(&root) else { return false };
        let said = event.get("cwd").and_then(Value::as_str).map(PathBuf::from);
        let met = self.is_known(root) || self.meet(process, kind, said, places, owner);
        self.table().seen.insert(pid, met.then_some(root));
        met
    }

    /// Registers an agent found running. False when it is of no interest: outside our terminals only agents in a known
    /// workspace that somebody sits in front of count.
    fn meet(
        &self,
        process: &Process,
        kind: AgentKind,
        said: Option<PathBuf>,
        places: &[Place],
        owner: Owner<'_>,
    ) -> bool {
        let session = self.ports.processes.session_of(process.pid);
        let place = session.and_then(|leader| places.iter().find(|place| place.leader == leader));
        if place.is_none() && !process.interactive {
            return false;
        }
        let Some(cwd) = self.ports.processes.cwd(process.pid).or(said) else { return false };
        let workspace = owner(&cwd);
        if place.is_none() && workspace.is_none() {
            return false;
        }
        let now = self.ports.clock.now();
        let mut agent = Agent {
            id: AgentId::new(format!("{}_{}", AgentId::PREFIX, self.ports.ids.fresh())),
            kind,
            session: place.map(|place| place.session.clone()),
            workspace,
            cwd,
            conversation: None,
            pid: Some(process.pid),
            task: None,
            status: Status::found(now),
            started_at: now,
            ended_at: None,
            cut_off: false,
        };
        let mut table = self.table();
        if table.by_pid(process.pid).is_some() {
            return true;
        }
        let mut changes = Vec::new();
        if let Some(place) = place {
            if let Some(signal) = read_title(kind, &place.title) {
                agent.status.apply(signal, Source::Title, now);
            }
            if let Some(signal) = table.early.remove(&place.session) {
                agent.status.apply(signal, Source::Program, now);
            }
            // Only the last agent of a terminal can be resumed.
            table.records.retain(|id, old| {
                let replaced = !old.is_alive() && old.session == agent.session;
                changes.extend(replaced.then(|| Change::Delete { kind: AGENT, id: id.to_string() }));
                !replaced
            });
        }
        changes.extend(record(&agent));
        table.records.insert(agent.id.clone(), agent);
        self.save(changes);
        drop(table);
        self.changes.announce();
        true
    }

    /// Looks at the running processes: finds new agents, and ends the ones that are gone.
    pub fn scan(&self, places: &[Place], owner: Owner<'_>) {
        let _one = lock(&self.scanning);
        // Taken first: an agent met after the list was made is not in it, and not gone either.
        let tracked: Vec<_> = self.table().alive().map(|agent| (agent.id.clone(), agent.pid, agent.kind)).collect();
        let Ok(processes) = self.ports.processes.list() else {
            self.table().unverified = true;
            return;
        };
        let by_pid: HashMap<_, _> = processes.iter().map(|process| (process.pid, process)).collect();
        let is_gone = |pid: Option<u32>, kind| match pid.and_then(|pid| by_pid.get(&pid)) {
            Some(process) => recognize(&process.command).is_some_and(|now| now != kind),
            None => true,
        };
        let gone = tracked.into_iter().filter(|(_, pid, kind)| is_gone(*pid, *kind)).map(|(id, ..)| id);
        self.finish(&gone.collect::<Vec<_>>());

        let leaders = places.iter().map(|place| place.leader).collect();
        for process in processes.iter().filter(|process| recognize(&process.command).is_some()) {
            if self.is_known(process.pid) || self.table().seen.contains_key(&process.pid) {
                continue;
            }
            let found = match family(&by_pid, &leaders, process.pid) {
                Family::Of(root, kind) => by_pid.get(&root).map(|root| (*root, kind)),
                Family::Nested | Family::None => None,
            };
            let met =
                found.filter(|(root, kind)| self.is_known(root.pid) || self.meet(root, *kind, None, places, owner));
            self.table().seen.insert(process.pid, met.map(|(root, _)| root.pid));
        }

        let now = self.ports.clock.now();
        let mut table = self.table();
        table.unverified = false;
        table.seen.retain(|pid, _| by_pid.contains_key(pid));
        let mut settled = false;
        for agent in table.records.values_mut().filter(|agent| agent.is_alive()) {
            settled |= agent.status.settle(now);
        }
        drop(table);
        if settled {
            self.changes.announce();
        }
    }

    fn finish(&self, gone: &[AgentId]) {
        if gone.is_empty() {
            return;
        }
        let now = self.ports.clock.now();
        let mut table = self.table();
        let mut changes = Vec::new();
        for id in gone {
            match table.records.get_mut(id) {
                Some(agent) if agent.session.is_some() => {
                    agent.ended_at = Some(now);
                    changes.extend(record(agent));
                }
                // Outside our terminals there is nothing to start again.
                _ => {
                    table.records.remove(id);
                    changes.push(Change::Delete { kind: AGENT, id: id.to_string() });
                }
            }
        }
        self.save(changes);
        drop(table);
        self.changes.announce();
    }

    /// Applies the current owner of each agent's folder. `owner` returns None when it cannot tell.
    pub fn assign(&self, owner: impl Fn(&Path) -> Option<Option<WorkspaceId>>) {
        let mut table = self.table();
        // What was in no workspace may be in one now.
        table.seen.retain(|_, root| root.is_some());
        let mut changes = Vec::new();
        table.records.retain(|id, agent| {
            let Some(workspace) = owner(&agent.cwd) else { return true };
            if agent.workspace != workspace {
                agent.workspace = workspace;
                changes.extend(record(agent));
            }
            let keep = agent.session.is_some() || agent.workspace.is_some();
            changes.extend((!keep).then(|| Change::Delete { kind: AGENT, id: id.to_string() }));
            keep
        });
        self.save(changes);
    }

    /// The program in a terminal reported its status, or changed the title.
    pub fn heard(&self, session: &SessionId, signal: Signal) {
        let now = self.ports.clock.now();
        let mut table = self.table();
        let changed = match table.in_session(session) {
            Some(agent) => agent.status.apply(signal, Source::Program, now),
            None => {
                table.early.insert(session.clone(), signal);
                false
            }
        };
        drop(table);
        if changed {
            self.changes.announce();
        }
    }

    pub fn titled(&self, session: &SessionId, title: &str) {
        let now = self.ports.clock.now();
        // The caller announces the new title anyway.
        if let Some(agent) = self.table().in_session(session)
            && let Some(signal) = read_title(agent.kind, title)
        {
            agent.status.apply(signal, Source::Title, now);
        }
    }

    /// The user looked at the result.
    pub fn see(&self, id: &AgentId) -> Result<(), Failure> {
        let mut table = self.table();
        let agent = table.records.get_mut(id);
        let agent = agent.ok_or_else(|| Failure::new(FailureKind::NotFound, format!("no such agent: {id}")))?;
        let changed = agent.status.see();
        drop(table);
        if changed {
            self.changes.announce();
        }
        Ok(())
    }

    /// Drops what belongs to a terminal whose record is gone.
    pub fn forget(&self, session: &SessionId) {
        let mut table = self.table();
        table.early.remove(session);
        let mut changes = Vec::new();
        table.records.retain(|id, agent| {
            let theirs = agent.session.as_ref() == Some(session);
            changes.extend(theirs.then(|| Change::Delete { kind: AGENT, id: id.to_string() }));
            !theirs
        });
        self.save(changes);
    }

    /// The agent that was running in a terminal when the daemon went away.
    pub fn cut_off_in(&self, session: &SessionId) -> Option<Agent> {
        let table = self.table();
        let own = table.records.values().filter(|agent| agent.cut_off && agent.session.as_ref() == Some(session));
        own.max_by_key(|agent| agent.started_at).cloned()
    }

    /// Living agents in a workspace, except those in the given terminals.
    pub fn count_in(&self, workspace: &WorkspaceId, counted: &HashSet<SessionId>) -> Known<u32> {
        let table = self.table();
        if table.unverified {
            return Known::Unknown;
        }
        let here = |agent: &&Agent| {
            agent.workspace.as_ref() == Some(workspace) && agent.session.as_ref().is_none_or(|s| !counted.contains(s))
        };
        Known::Yes(u32::try_from(table.alive().filter(here).count()).unwrap_or(u32::MAX))
    }

    pub fn limits(&self) -> Vec<Limits> {
        self.table().limits.values().cloned().collect()
    }

    pub fn limit(&self, new: Limits) {
        let mut table = self.table();
        let changed = match table.limits.get_mut(&new.kind) {
            Some(known) => known.merge(new.clone()),
            None => table.limits.insert(new.kind, new.clone()).is_none(),
        };
        let update = table.limits.get(&new.kind).filter(|_| changed).and_then(|l| put(LIMITS, l.kind.id(), l));
        self.save(update);
        drop(table);
        if changed {
            self.changes.announce();
        }
    }

    pub fn status_line(&self, status: &Value) {
        if let Some(limits) = Limits::from_claude_status(status, self.ports.clock.now()) {
            self.limit(limits);
        }
    }

    pub fn now(&self) -> kw_core::project::Millis {
        self.ports.clock.now()
    }
}
