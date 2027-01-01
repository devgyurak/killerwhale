//! Coding agents: finds them, follows what they do, and remembers them so that they can be resumed.
//!
//! An agent is its process. Which terminal it is in follows from the terminal session of that process, and which
//! workspace it is in from the folder it was started in. Neither comes from an environment variable or from a comparison
//! with the root of a workspace, so an agent started in any subfolder, by any shell, is recognized.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use kw_core::agent::{
    Activity, Agent, AgentKind, Crew, CrewEvent, Origin, Outcome, Program, Signal, Source, Status, cut_off_in,
    folder_matches, is_script, looks_like_shell_title, read_hook, read_title_in_folders, recognize, runs_once,
    summary_with, title_has_brand, title_has_distinct_mark, title_has_own_mark,
};
use kw_core::id::{AgentId, SessionId, WorkspaceId};
use kw_core::limits::{Limits, Untold};
use kw_core::project::{Millis, Workspace};
use kw_core::removal::Known;
use kw_core::session::is_shell;
use serde::Serialize;
use serde_json::Value;

use crate::api::{Failure, FailureKind};
use crate::changes::Changes;
use crate::ports::{Change, Clock, Ids, Process, Processes, Store, StoreError, TerminalUse};
use crate::sessions::Move;

const AGENT: &str = "agent";
const LIMITS: &str = "limits";
/// How often to look up an owner again that has changed meanwhile.
const OWNER_TRIES: usize = 5;
/// How many looks in a row ask for a workspace that cannot be told. Later only one in so many does.
const EAGER_TRIES: u32 = 15;
/// Longest chain of parent processes looked at.
const ANCESTORS: usize = 64;

/// How long an agent may take to end after its daemon has.
const LOOKS_FOR_ITS_END: u32 = 30;
/// More lost agents of closed terminals than that are not remembered.
const MOST_LOST: usize = 64;
const BETWEEN_LOOKS: std::time::Duration = std::time::Duration::from_millis(100);

/// How long a status report waits for its process group to be seen in front.
const EARLY_FOR: Millis = 30_000;

type Early = (Signal, Option<u32>, Millis, Option<AgentId>, bool);

#[derive(Clone)]
struct ShellLeader {
    seen_at: Millis,
    started: Option<u64>,
    title: String,
}

/// Which sampled group an unstable title is tried for, and the other group that was sampled with it.
#[derive(Clone, Copy)]
pub enum TitleTry {
    First,
    After { before: Option<u32> },
}

#[derive(Clone)]
struct HeldTitle {
    title: String,
    title_at: Millis,
    front: u32,
    owner: AgentId,
}

fn front_belongs_to(processes: &dyn Processes, front: u32, agent: &Agent) -> bool {
    let Some(pid) = agent.pid else { return false };
    if processes.group_of(pid) == Some(front) {
        return true;
    }
    let mut current = front;
    for _ in 0..64 {
        if current == pid {
            return true;
        }
        let Some(parent) = processes.parent_of(current) else { return false };
        if parent == current || parent <= 1 {
            return false;
        }
        current = parent;
    }
    false
}

fn leader_readable(processes: &dyn Processes, front: u32) -> bool {
    processes.group_of(front).is_some() || processes.parent_of(front).is_some()
}

fn program_name(argument: &str) -> &str {
    Path::new(argument).file_name().and_then(|name| name.to_str()).unwrap_or(argument)
}

fn is_relay(arguments: &[String]) -> bool {
    let Some(first) = arguments.first() else { return false };
    let name = program_name(first).to_ascii_lowercase();
    if matches!(name.as_str(), "script" | "asciinema" | "unbuffer") {
        return true;
    }
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let interpreter =
        matches!(base, "sh" | "bash" | "zsh" | "python" | "perl" | "ruby" | "node" | "tclsh" | "wish" | "expect");
    interpreter
        && arguments.iter().skip(1).find(|argument| !argument.starts_with('-')).is_some_and(|argument| {
            argument.starts_with('/')
                && matches!(program_name(argument).to_ascii_lowercase().as_str(), "script" | "asciinema" | "unbuffer")
        })
}

fn proxy_descendant(processes: &dyn Processes, snapshot: &[Process], agent: &Agent, front: u32) -> bool {
    let Some(pid) = agent.pid else { return false };
    if agent.pid_since.is_some_and(|since| processes.started(pid) != Some(since)) {
        return false;
    }
    let Some(agent_session) = processes.session_of(pid) else { return false };
    let Some(front_session) = processes.session_of(front) else { return false };
    if agent_session == front_session {
        return false;
    }
    let has_relay =
        snapshot.iter().any(|process| is_relay(&process.arguments) && processes.group_of(process.pid) == Some(front));
    if !has_relay {
        return false;
    }
    // A relayed agent is in front only while its own terminal's foreground group is its group.
    let own_group = processes.group_of(pid);
    if own_group.is_none() || processes.terminal_of(pid).is_none_or(|terminal| Some(terminal.foreground) != own_group) {
        return false;
    }
    let mut current = pid;
    for _ in 0..64 {
        let Some(parent) = processes.parent_of(current) else { return false };
        if parent == current || parent <= 1 {
            return false;
        }
        if processes.group_of(parent) == Some(front) {
            return true;
        }
        current = parent;
    }
    false
}

fn front_touches(processes: &dyn Processes, front: u32, agent: &Agent, members: &[Process]) -> bool {
    let started = agent.pid.and_then(|pid| processes.started(pid));
    // The agent has ended, and the system gave its number to another program.
    if agent.pid_since.is_some_and(|since| started.is_some_and(|now| now != since)) {
        return false;
    }
    if front_belongs_to(processes, front, agent) || proxy_descendant(processes, members, agent, front) {
        return true;
    }
    if leader_readable(processes, front) {
        return false;
    }
    let Some(agent_pid) = agent.pid else { return false };
    for process in members.iter().filter(|process| processes.group_of(process.pid) == Some(front)) {
        let mut pid = process.pid;
        for _ in 0..64 {
            if pid == agent_pid {
                return agent.pid_since.is_none_or(|since| processes.started(pid) == Some(since));
            }
            let Some(parent) = processes.parent_of(pid) else { break };
            if parent == pid || parent <= 1 {
                break;
            }
            pid = parent;
        }
    }
    false
}

fn own_group_in_front(processes: &dyn Processes, agent: &Agent, front: u32) -> bool {
    let Some(pid) = agent.pid else { return false };
    processes.group_of(pid) == Some(front) && agent.pid_since.is_none_or(|since| processes.started(pid) == Some(since))
}

fn same_kind_descendant_in_front(
    processes: &dyn Processes,
    snapshot: &[Process],
    groups: &HashMap<u32, Vec<u32>>,
    agent: &Agent,
    front: u32,
) -> bool {
    let Some(root) = agent.pid else { return false };
    if agent.pid_since.is_some_and(|since| processes.started(root) != Some(since)) {
        return false;
    }
    let Some(members) = groups.get(&front) else { return false };
    for process in snapshot.iter().filter(|process| process.pid != root && members.contains(&process.pid)) {
        if recognize(&process.arguments) != Some(agent.kind) {
            continue;
        }
        let mut pid = process.pid;
        for _ in 0..64 {
            let Some(parent) = processes.parent_of(pid) else { break };
            if parent == root {
                return true;
            }
            if parent == pid || parent <= 1 {
                break;
            }
            pid = parent;
        }
    }
    false
}

fn title_front_matches(
    processes: &dyn Processes,
    snapshot: &[Process],
    groups: &HashMap<u32, Vec<u32>>,
    agent: &Agent,
    front: u32,
    title: &str,
) -> bool {
    // A program that clears the title says nothing about itself.
    if title.trim().is_empty() {
        return false;
    }
    let live = agent.pid.is_some_and(|pid| agent.pid_since.is_none_or(|since| processes.started(pid) == Some(since)));
    own_group_in_front(processes, agent, front)
        || same_kind_descendant_in_front(processes, snapshot, groups, agent, front)
        || live
            && (title_has_distinct_mark(agent.kind, title)
                && in_front_with_groups(processes, snapshot, groups, agent, front)
                || proxy_descendant(processes, snapshot, agent, front))
}

fn in_front_with_groups(
    processes: &dyn Processes,
    snapshot: &[Process],
    groups: &HashMap<u32, Vec<u32>>,
    agent: &Agent,
    front: u32,
) -> bool {
    let Some(pid) = agent.pid else { return false };
    if agent.pid_since.is_some_and(|since| processes.started(pid) != Some(since)) {
        return false;
    }
    if front_belongs_to(processes, front, agent) || proxy_descendant(processes, snapshot, agent, front) {
        return true;
    }
    if leader_readable(processes, front) {
        return false;
    }
    let Some(members) = groups.get(&front) else { return false };
    for process in snapshot.iter().filter(|process| members.contains(&process.pid)) {
        let mut current = process.pid;
        for _ in 0..64 {
            if current == pid {
                return true;
            }
            let Some(parent) = processes.parent_of(current) else { break };
            if parent == current || parent <= 1 {
                break;
            }
            current = parent;
        }
    }
    false
}

fn in_front_of(processes: &dyn Processes, agent: &Agent, front: u32, members: &[Process]) -> bool {
    let Some(pid) = agent.pid else { return false };
    if agent.pid_since.is_some_and(|since| processes.started(pid) != Some(since)) {
        return false;
    }
    front_touches(processes, front, agent, members)
}

fn id_in_front(
    table: &Table,
    processes: &dyn Processes,
    session: &SessionId,
    front: Option<u32>,
    members: &[Process],
) -> Option<AgentId> {
    let Some(front) = front else {
        return table
            .records
            .values()
            .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session))
            .max_by_key(|agent| agent.started_at)
            .map(|agent| agent.id.clone());
    };
    let living = |agent: &&Agent| agent.is_alive() && agent.session.as_ref() == Some(session);
    let touched = table
        .records
        .values()
        .filter(living)
        .filter(|agent| front_touches(processes, front, agent, members))
        .max_by_key(|agent| agent.started_at)
        .map(|agent| agent.id.clone());
    if touched.is_some() {
        return touched;
    }
    if members.is_empty() && !leader_readable(processes, front) {
        return table
            .records
            .values()
            .filter(living)
            .filter(|agent| agent.in_front)
            .max_by_key(|agent| agent.started_at)
            .map(|agent| agent.id.clone());
    }
    None
}

fn attached_place<'a>(processes: &dyn Processes, lookup: &'a Lookup<'_>, pid: u32) -> Option<&'a Place> {
    if let Some(leader) = processes.session_of(pid)
        && let Some(place) = lookup.places.iter().find(|place| place.leader == leader)
    {
        return Some(place);
    }
    if lookup.relays.is_empty() {
        return None;
    }
    // The first program of the terminal that a relay makes is a child of the relay. Another application that was started
    // behind the relay has terminals of its own.
    let mut inside = pid;
    for _ in 0..8 {
        let relay = processes.parent_of(processes.session_of(inside)?)?;
        if let Some(place) = lookup.relays.get(&relay) {
            return Some(place);
        }
        if !lookup.by_pid.get(&relay).is_some_and(|process| is_relay(&process.arguments)) {
            return None;
        }
        inside = relay;
    }
    None
}

struct Lookup<'a> {
    places: &'a [Place],
    by_pid: &'a HashMap<u32, &'a Process>,
    relays: HashMap<u32, Place>,
}

fn folder_names(workspaces: &HashMap<WorkspaceId, PathBuf>, agent: &Agent) -> Vec<String> {
    let path = agent.cwd.as_path();
    if let Some(root) = agent.workspace.as_ref().and_then(|id| workspaces.get(id))
        && path.starts_with(root)
    {
        let mut names = Vec::new();
        for ancestor in path.ancestors() {
            if let Some(name) = ancestor.file_name().and_then(|name| name.to_str()) {
                names.push(name.to_owned());
            }
            if ancestor == root.as_path() {
                break;
            }
        }
        if !names.is_empty() {
            return names;
        }
    }
    path.file_name().and_then(|name| name.to_str()).map(|name| vec![name.to_owned()]).unwrap_or_default()
}

fn agent_folders(agent: &Agent) -> Vec<String> {
    if agent.folders.is_empty() {
        agent.cwd.file_name().and_then(|name| name.to_str()).map(|name| vec![name.to_owned()]).unwrap_or_default()
    } else {
        agent.folders.clone()
    }
}

fn title_matches_folder(agent: &Agent, title: &str) -> bool {
    let title = title.trim();
    agent_folders(agent).iter().any(|folder| folder_matches(title, folder))
}

/// Claude writes its own activity mark on every title; the others rest with a plain name.
fn title_may_be_unmarked(kind: AgentKind) -> bool {
    kind != AgentKind::Claude
}

fn read_agent_title(agent: &Agent, title: &str) -> Option<Signal> {
    let folders = agent_folders(agent);
    let names: Vec<&str> = folders.iter().map(String::as_str).collect();
    read_title_in_folders(agent.kind, title, &names)
}

fn marked_title(agent: &Agent, title: &str) -> Option<(AgentId, String)> {
    if !title_has_own_mark(agent.kind, title) {
        return None;
    }
    let folders = agent_folders(agent);
    let names: Vec<&str> = folders.iter().map(String::as_str).collect();
    let text = summary_with(agent.kind, title, &names).unwrap_or_else(|| title.trim().to_owned());
    Some((agent.id.clone(), text))
}

struct TitleClaim<'a> {
    title: &'a str,
    title_at: Millis,
    front: Option<u32>,
    fresh: bool,
}

type TerminalCache = HashMap<u32, (Option<u64>, Option<TerminalUse>)>;

struct CachedProcesses<'a> {
    inner: &'a dyn Processes,
    cached: &'a TerminalCache,
}

impl Processes for CachedProcesses<'_> {
    fn list(&self) -> std::io::Result<Vec<Process>> {
        self.inner.list()
    }
    fn cwd(&self, pid: u32) -> Option<PathBuf> {
        self.inner.cwd(pid)
    }
    fn session_of(&self, pid: u32) -> Option<u32> {
        self.inner.session_of(pid)
    }
    fn group_of(&self, pid: u32) -> Option<u32> {
        self.inner.group_of(pid)
    }
    fn parent_of(&self, pid: u32) -> Option<u32> {
        self.inner.parent_of(pid)
    }
    fn started(&self, pid: u32) -> Option<u64> {
        self.inner.started(pid)
    }
    fn began(&self, pid: u32) -> Option<SystemTime> {
        self.inner.began(pid)
    }
    fn terminal_of(&self, pid: u32) -> Option<TerminalUse> {
        let (started, terminal) = self.cached.get(&pid)?;
        (self.inner.started(pid) == *started).then_some(*terminal)?
    }
}

fn make_lookup<'a>(
    processes: &dyn Processes,
    places: &'a [Place],
    by_pid: &'a HashMap<u32, &'a Process>,
) -> Lookup<'a> {
    let candidates: Vec<u32> =
        by_pid.values().filter(|process| is_relay(&process.arguments)).map(|process| process.pid).collect();
    let mut relays = HashMap::new();
    if !candidates.is_empty() {
        for place in places {
            let Some(front) = place.foreground else { continue };
            for pid in &candidates {
                if processes.group_of(*pid) == Some(front) {
                    relays.insert(*pid, place.clone());
                }
            }
        }
    }
    Lookup { places, by_pid, relays }
}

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
    /// When the terminal title was last set.
    pub title_at: Millis,
    /// Process group in front of the terminal when the title was last set.
    pub title_front: Option<u32>,
    /// Process group in front of the terminal now.
    pub foreground: Option<u32>,
}

/// The terminals that run now. Asked for only after the processes were listed: an agent in that list may be in a terminal
/// that did not exist a moment before.
pub type Places<'a> = &'a dyn Fn() -> Vec<Place>;

/// The workspace that owns a folder, or None when it cannot be told right now.
pub type Owner<'a> = &'a dyn Fn(&Path) -> Option<Option<WorkspaceId>>;

/// A process that was looked at before.
#[derive(Clone, Copy)]
struct Seen {
    /// Tells it from a later process with the same number. None when the system does not say.
    started: Option<u64>,
    /// Process of the agent it belongs to. None when it is of no interest.
    root: Option<u32>,
}

/// What came of looking at a process.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Met {
    Yes,
    /// Of no interest for as long as it runs.
    No,
    /// Not everything could be found out. Another look may tell.
    Later,
}

/// Which process is the agent.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Body {
    pid: u32,
    started: Option<u64>,
    /// Stands for its command line, which is another one after an `exec`.
    command: u64,
    /// It has shown that it is the agent, so what it starts is something else.
    is_settled: bool,
}

impl Body {
    /// Is it still that process?
    fn is_there(&self, processes: &dyn Processes) -> bool {
        processes.started(self.pid) == self.started
    }
}

#[derive(Default)]
struct Table {
    records: BTreeMap<AgentId, Agent>,
    seen: HashMap<u32, Seen>,
    /// The process of the agent itself, for those a script started. By the process they are known by.
    itself: HashMap<u32, Body>,
    /// Agents whose workspace could not be told yet, and how often that was tried.
    unplaced: HashMap<AgentId, u32>,
    /// The same for programs that agents started, by their names among the subagents.
    strays: HashMap<String, u32>,
    /// How often the owners were applied to all agents.
    assigned: u64,
    /// Terminal leaders last seen running a shell, with when they were last seen and their title, so an exec knows old
    /// titles.
    shell_leaders: HashMap<u32, ShellLeader>,
    /// Processes from the last successful scan, for foreground groups whose leader has ended.
    last_processes: Vec<Process>,
    /// Process groups of those processes, by group number.
    last_groups: HashMap<u32, Vec<u32>>,
    /// When an agent last moved into the foreground, to hold unmarked titles after a shell-to-agent change.
    front_since: HashMap<AgentId, Millis>,
    /// Unmarked title held for 100 ms after a return to the foreground, by session.
    held_titles: HashMap<SessionId, HeldTitle>,
    /// Agents attached through a transparent relay.
    proxied: HashSet<AgentId>,
    /// The agent and stripped text of the last marked title per session, to keep a resting title with the same name.
    marked_titles: HashMap<SessionId, (AgentId, String)>,
    /// Workspace roots, for folder names up to the workspace.
    workspaces: HashMap<WorkspaceId, PathBuf>,
    /// Changes to terminal titles, to keep a scan from writing a foreground group that was refreshed meanwhile.
    title_versions: HashMap<SessionId, u64>,
    /// Status a program sent before its agent was found, with its group, time and possible sender.
    early: HashMap<SessionId, Early>,
    limits: BTreeMap<AgentKind, Limits>,
    /// Why the last question about them had no answer.
    untold: BTreeMap<AgentKind, String>,
    /// Nobody has looked at the processes yet, or the last look failed.
    unverified: bool,
    /// Agents an earlier daemon has lost, and whose terminal is closed since. They may still run.
    lost: Vec<Agent>,
    /// The daemon is ending, and the agents in its terminals with it. The next one can continue them.
    is_leaving: bool,
}

impl Table {
    fn alive(&self) -> impl Iterator<Item = &Agent> {
        self.records.values().filter(|agent| agent.is_alive())
    }

    fn by_pid(&mut self, pid: u32) -> Option<&mut Agent> {
        let pid = self.seen.get(&pid).and_then(|seen| seen.root).unwrap_or(pid);
        self.records.values_mut().find(|agent| agent.is_alive() && agent.pid == Some(pid))
    }

    /// The agent a terminal shows: the one in front, otherwise the one started last.
    fn in_session(&mut self, session: &SessionId) -> Option<&mut Agent> {
        let own = self.records.values_mut().filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session));
        own.max_by_key(|agent| (agent.in_front, agent.started_at))
    }

    fn in_session_at(
        &mut self,
        session: &SessionId,
        front: Option<u32>,
        processes: &dyn Processes,
        members: &[Process],
    ) -> Option<&mut Agent> {
        let Some(front) = front else { return self.in_session(session) };
        let living: Vec<_> =
            self.records.values().filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session)).collect();
        if living.is_empty() {
            return None;
        }
        let id = living
            .iter()
            .filter(|agent| front_touches(processes, front, agent, members))
            .max_by_key(|agent| agent.started_at)
            .map(|agent| agent.id.clone())?;
        self.records.get_mut(&id)
    }

    fn apply_early_if_in_front(
        &mut self,
        processes: &dyn Processes,
        members: &[Process],
        session: &SessionId,
        now: Millis,
    ) -> bool {
        let Some((signal, at_front, at, for_agent, broadcast)) = self.early.get(session).cloned() else {
            return false;
        };
        if now.saturating_sub(at) >= EARLY_FOR {
            self.early.remove(session);
            return false;
        }
        let id = self
            .records
            .values()
            .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session) && agent.in_front)
            .filter(|agent| match (at_front, &for_agent) {
                (Some(front), _) => front_touches(processes, front, agent, members),
                (None, Some(expected)) => *expected == agent.id,
                (None, None) => broadcast,
            })
            .filter(|agent| at >= agent.status.updated || agent.status.source == Source::Process)
            .max_by_key(|agent| agent.started_at)
            .map(|agent| agent.id.clone());
        let Some(id) = id else { return false };
        self.early.remove(session);
        self.records.get_mut(&id).is_some_and(|agent| agent.status.apply(signal, Source::Program, now))
    }

    /// Notes that an agent is in this terminal.
    fn enter(
        &mut self,
        agent: &mut Agent,
        place: &Place,
        now: Millis,
        group: Option<u32>,
        processes: &dyn Processes,
        proxy: bool,
    ) -> Vec<Change> {
        agent.session = Some(place.session.clone());
        agent.in_front = place.foreground.is_some_and(|front| {
            in_front_with_groups(processes, &self.last_processes, &self.last_groups, agent, front)
        });
        let title_in_front = {
            let snapshot = &self.last_processes;
            let groups = &self.last_groups;
            place
                .title_front
                .is_some_and(|front| title_front_matches(processes, snapshot, groups, agent, front, &place.title))
        };
        let known_content = self
            .marked_titles
            .get(&place.session)
            .is_some_and(|(id, text)| *id == agent.id && text == place.title.trim());
        let owns_title = !place.title.is_empty()
            && (title_is_owned(
                agent.kind,
                &TitleCheck {
                    title: &place.title,
                    title_at: place.title_at,
                    in_front: title_in_front,
                    began_at: agent.began_at,
                    fresh: false,
                    known_start: agent.pid_since.is_some(),
                    known_content,
                },
            ) || agent.pid_since.is_none() && title_has_own_mark(agent.kind, &place.title) && title_in_front);
        if owns_title {
            self.records
                .values_mut()
                .filter(|other| other.session == agent.session)
                .for_each(|other| other.title_owner = false);
        }
        agent.title_owner = owns_title;
        let timely = title_in_front && !place.title.is_empty() && place.title_at >= agent.began_at;
        // One of a shell that has become the agent before anybody saw it tells nothing about the agent.
        let settled = title_has_own_mark(agent.kind, &place.title)
            || place.title_at >= agent.began_at.saturating_add(OWN_TITLE_DELAY)
                && (!looks_like_shell_title(agent.kind, &place.title) || title_matches_folder(agent, &place.title));
        if owns_title || timely && settled {
            agent.title_applied_at = place.title_at;
            if let Some(signal) = read_agent_title(agent, &place.title) {
                agent.status.apply(signal, Source::Title, now);
            }
            if let Some(entry) = marked_title(agent, &place.title) {
                self.marked_titles.insert(place.session.clone(), entry);
            }
            agent.title_seen = known_content && !title_has_own_mark(agent.kind, &place.title);
        }
        if let Some((signal, at_front, at, for_agent, broadcast)) = self.early.remove(&place.session) {
            let belongs = match (at_front, &for_agent) {
                (Some(front), _) => Some(front) == group || front_touches(processes, front, agent, &[]),
                (None, Some(expected)) => *expected == agent.id,
                (None, None) => broadcast,
            };
            if belongs && now.saturating_sub(at) < EARLY_FOR {
                agent.status.apply(signal, Source::Program, now);
            } else if now.saturating_sub(at) < EARLY_FOR {
                self.early.insert(place.session.clone(), (signal, at_front, at, for_agent, broadcast));
            }
        }
        // Only the last agent of a terminal can be resumed.
        let mut changes = Vec::new();
        self.records.retain(|id, old| {
            let replaced = !old.is_alive() && old.session == agent.session && (!proxy || self.proxied.contains(id));
            changes.extend(replaced.then(|| Change::Delete { kind: AGENT, id: id.to_string() }));
            !replaced
        });
        self.proxied.retain(|id| self.records.contains_key(id));
        if proxy {
            self.proxied.insert(agent.id.clone());
        } else {
            self.proxied.remove(&agent.id);
        }
        changes
    }

    fn apply_held_titles(&mut self, processes: &dyn Processes, now: Millis) -> bool {
        let sessions: Vec<_> = self.held_titles.keys().cloned().collect();
        let mut changed = false;
        for session in sessions {
            let Some(held) = self.held_titles.get(&session).cloned() else { continue };
            let chosen = self
                .records
                .values()
                .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(&session) && agent.in_front)
                .filter(|agent| {
                    if agent.id != held.owner {
                        return false;
                    }
                    let start = agent.began_at.max(self.front_since.get(&agent.id).copied().unwrap_or(0));
                    let matched = title_front_matches(
                        processes,
                        &self.last_processes,
                        &self.last_groups,
                        agent,
                        held.front,
                        &held.title,
                    );
                    now >= start.saturating_add(OWN_TITLE_DELAY)
                        && held.title_at >= agent.began_at.saturating_add(OWN_TITLE_DELAY)
                        && title_may_be_unmarked(agent.kind)
                        && !title_has_own_mark(agent.kind, &held.title)
                        && (!looks_like_shell_title(agent.kind, &held.title)
                            || title_matches_folder(agent, &held.title))
                        && matched
                })
                .max_by_key(|agent| agent.started_at)
                .map(|agent| agent.id.clone());
            let Some(id) = chosen else {
                let waits = self.records.get(&held.owner).is_some_and(|agent| agent.is_alive() && agent.in_front);
                if !waits {
                    self.held_titles.remove(&session);
                }
                continue;
            };
            self.held_titles.remove(&session);
            for agent in self.records.values_mut().filter(|agent| agent.session.as_ref() == Some(&session)) {
                let owner = agent.id == id;
                changed |= agent.title_owner != owner;
                agent.title_owner = owner;
            }
            if let Some(agent) = self.records.get_mut(&id) {
                if agent.title_applied_at != held.title_at
                    && let Some(signal) = read_agent_title(agent, &held.title)
                {
                    changed |= agent.status.apply(signal, Source::Title, now);
                }
                let known_same = self
                    .marked_titles
                    .get(&session)
                    .is_some_and(|(owner, text)| *owner == id && text == held.title.trim());
                agent.title_seen = known_same && !title_has_own_mark(agent.kind, &held.title);
                agent.title_applied_at = held.title_at;
            }
        }
        changed
    }

    /// Forgets processes that lead to an agent without a living record, or it would never be found again.
    fn prune(&mut self) {
        let alive: HashSet<_> = self.alive().filter_map(|agent| agent.pid).collect();
        self.seen.retain(|_, seen| seen.root.is_none_or(|root| alive.contains(&root)));
        let Self { records, unplaced, front_since, .. } = self;
        unplaced.retain(|id, _| records.contains_key(id));
        front_since.retain(|id, _| records.contains_key(id));
    }
}

pub struct Agents {
    ports: AgentPorts,
    changes: Arc<Changes>,
    table: Mutex<Table>,
    /// One look at the processes at a time.
    scanning: Mutex<()>,
    /// How many looks have begun.
    scans: AtomicU64,
    arrivals: Arrivals,
    /// Conversations that agents have left.
    left: Mutex<Vec<(AgentId, String)>>,
    /// Terminal foreground groups read outside the table lock, by session and process.
    terminals: Mutex<HashMap<SessionId, TerminalCache>>,
}

/// Lets the events of one process through in the order they came. The first one may wait for git, and would otherwise be
/// applied after what the agent did next.
#[derive(Default)]
struct Arrivals {
    count: AtomicU64,
    /// By process, the events that are not applied yet.
    waiting: Mutex<HashMap<u32, VecDeque<u64>>>,
    changed: Condvar,
}

struct Turn<'a> {
    arrivals: &'a Arrivals,
    pid: u32,
}

impl Arrivals {
    fn turn(&self, pid: u32) -> Turn<'_> {
        let mut waiting = lock(&self.waiting);
        let own = self.count.fetch_add(1, Ordering::Relaxed);
        waiting.entry(pid).or_default().push_back(own);
        let is_later = |waiting: &mut HashMap<u32, VecDeque<u64>>| {
            waiting.get(&pid).and_then(VecDeque::front).is_some_and(|first| *first != own)
        };
        drop(self.changed.wait_while(waiting, is_later).unwrap_or_else(PoisonError::into_inner));
        Turn { arrivals: self, pid }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut waiting = lock(&self.arrivals.waiting);
        if let Some(events) = waiting.get_mut(&self.pid) {
            events.pop_front();
            if events.is_empty() {
                waiting.remove(&self.pid);
            }
        }
        self.arrivals.changed.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn put(kind: &'static str, id: &str, value: &impl Serialize) -> Option<Change> {
    Some(Change::Put { kind, id: id.to_owned(), json: serde_json::to_string(value).ok()? })
}

/// A title written in the first moments after the process began may still be the shell's launch line.
const OWN_TITLE_DELAY: Millis = 100;

struct TitleCheck<'a> {
    title: &'a str,
    title_at: Millis,
    in_front: bool,
    began_at: Millis,
    fresh: bool,
    known_start: bool,
    known_content: bool,
}

fn title_is_owned(kind: AgentKind, check: &TitleCheck<'_>) -> bool {
    let marked = title_has_own_mark(kind, check.title);
    if !title_may_be_unmarked(kind) && !marked && !check.known_content {
        return false;
    }
    let matches = check.in_front
        && (check.title_at >= check.began_at || marked && (check.fresh || !check.known_start) || check.known_content);
    matches
        && (check.known_content || !(!marked && looks_like_shell_title(kind, check.title)))
        && (marked || check.known_content || check.title_at >= check.began_at.saturating_add(OWN_TITLE_DELAY))
}

/// Without the prompts, which stay in memory.
fn record(agent: &Agent) -> Option<Change> {
    put(
        AGENT,
        agent.id.as_str(),
        &Agent {
            task: None,
            crew: Crew::default(),
            title_owner: false,
            in_front: false,
            title_applied_at: 0,
            title_seen: false,
            ..agent.clone()
        },
    )
}

/// Counts another try. git may never answer in a folder, as in a repository of somebody else. Then it is asked less and
/// less.
fn is_due(tries: &mut u32) -> bool {
    *tries += 1;
    *tries <= EAGER_TRIES || (*tries).is_multiple_of(EAGER_TRIES)
}

/// What only an agent that runs can change.
#[derive(Debug, PartialEq, Eq)]
struct Sign {
    conversation: Option<String>,
    hooked: bool,
}

impl Sign {
    fn of(agent: &Agent) -> Self {
        Self { conversation: agent.conversation.clone(), hooked: agent.status.hooked }
    }
}

type Signs = HashMap<AgentId, Sign>;

/// Finds the conversation of the agent with this process and its start, given the one it had before.
type Conversations<'a> = &'a dyn Fn(AgentKind, u32, SystemTime, Option<&str>) -> Option<String>;

/// What a process has to do with agents.
#[derive(Debug, PartialEq, Eq)]
enum Family {
    /// It belongs to the agent with this process.
    Of(u32, AgentKind),
    /// It belongs to an agent that another agent started.
    Nested {
        /// The agent at the top.
        root: u32,
        program: Program,
    },
    None,
}

/// Where to stop looking for parents. A terminal may have started a moment ago and not be known yet, but all of them are
/// children of this process.
fn tops(places: &[Place]) -> HashSet<u32> {
    places.iter().map(|place| place.leader).chain([std::process::id()]).collect()
}

/// Could a process and its parent be one agent? One that an agent starts for a task gets a process group of its own.
fn is_one_program(host: &dyn Processes, pid: u32, parent: u32) -> bool {
    host.group_of(pid).zip(host.group_of(parent)).is_none_or(|(own, above)| own == above)
}

/// Takes out the programs we do not know through which a shell script started its agent, like `caffeinate -i claude`. No
/// agent is written for a shell. What the agent itself starts for a task has a process group of its own.
fn drop_wrappers(host: &dyn Processes, processes: &HashMap<u32, &Process>, chain: &mut Vec<(u32, Option<AgentKind>)>) {
    let mut at = 1;
    while at < chain.len() {
        let length = chain[at..].iter().take_while(|(_, kind)| kind.is_none()).count();
        if length > 0
            && let ((own, Some(kind)), Some((above, kind_above))) = (chain[at - 1], chain.get(at + length).copied())
        {
            let is_shell_script = processes.get(&above).is_some_and(|script| is_shell(&script.arguments));
            // One that only prints an answer may have been started for the agent as well.
            let prints = processes.get(&own).is_some_and(|own| runs_once(kind, &own.arguments));
            if kind_above == Some(kind) && is_shell_script && !prints && is_one_program(host, own, above) {
                chain.drain(at..at + length);
            }
        }
        at += 1;
    }
}

/// Looks from a process up through its parents. `leaders` are the first processes of our terminals: what is above them is
/// whoever started killerwhale, which may be an agent too.
fn family(host: &dyn Processes, processes: &HashMap<u32, &Process>, leaders: &HashSet<u32>, pid: u32) -> Family {
    let mut chain = Vec::new();
    let mut next = processes.get(&pid);
    while let Some(process) = next.filter(|_| chain.len() < ANCESTORS) {
        chain.push((process.pid, recognize(&process.arguments)));
        next =
            processes.get(&process.parent).filter(|_| !leaders.contains(&process.pid) && process.parent != process.pid);
    }
    // Agents installed as a script start their real program as a child, which is the same agent.
    let is_same = |(pid, kind): &(u32, Option<AgentKind>), (above, kind_above): &(u32, Option<AgentKind>)| {
        kind == kind_above && (kind.is_none() || is_one_program(host, *pid, *above))
    };
    drop_wrappers(host, processes, &mut chain);
    let same = chain.chunk_by(is_same);
    let agents: Vec<_> = same.filter_map(|same| same.last()).filter_map(|(pid, kind)| Some((*pid, (*kind)?))).collect();
    match agents.as_slice() {
        [] => Family::None,
        [(pid, kind)] => Family::Of(*pid, *kind),
        [(pid, kind), above @ .., (root, _)] => {
            let parent = above.first().map(|(pid, _)| (*pid, host.started(*pid)));
            let program = Program { pid: *pid, started: host.started(*pid), parent, kind: kind.label() };
            Family::Nested { root: *root, program }
        }
    }
}

/// The process that is the agent, as a hook of `pid` tells. A script that only starts the agent has no hooks, so it is the
/// one that speaks, unless it was itself started by the agent. None when that is open: what prints a single answer may
/// have been started by the agent or by a script.
fn speaking<'a>(processes: &HashMap<u32, &'a Process>, root: u32, pid: u32, kind: AgentKind) -> Option<&'a Process> {
    let line = std::iter::successors(processes.get(&pid), |process| processes.get(&process.parent)).take(ANCESTORS);
    let mut line: Vec<_> = line.copied().collect();
    line.truncate(line.iter().position(|process| process.pid == root)? + 1);
    // A shell of the agent may run the hook.
    let nearest = line.iter().find(|process| !is_shell(&process.arguments)).copied();
    line.retain(|process| process.pid == root || recognize(&process.arguments) == Some(kind));
    if line.len() == 1 && nearest.is_some() && is_shell(&line[0].arguments) {
        // The agent runs under a name that we do not know. Shells have no hooks.
        return nearest;
    }
    let is_agent = |process: &&&Process| !runs_once(kind, &process.arguments);
    let program = line.iter().rev().filter(is_agent).find(|process| !is_script(&process.arguments));
    program.or_else(|| line.first().filter(is_agent)).copied()
}

/// Does a hook of `pid` speak for a program that the agent has started to print one answer? Its conversation and the end
/// of its turn are not those of the agent.
fn is_run_of(processes: &HashMap<u32, &Process>, agent: &Process, pid: u32, kind: AgentKind) -> bool {
    let line = std::iter::successors(processes.get(&pid), |process| processes.get(&process.parent)).take(ANCESTORS);
    let speaks = line.into_iter().find(|process| recognize(&process.arguments) == Some(kind));
    speaks.is_some_and(|run| runs_once(kind, &run.arguments) && is_below(processes, run.pid, agent.pid))
}

/// Is one of these processes somewhere below the other one?
fn is_below(processes: &HashMap<u32, &Process>, pid: u32, other: u32) -> bool {
    let line = std::iter::successors(processes.get(&pid), |process| processes.get(&process.parent)).take(ANCESTORS);
    line.skip(1).any(|process| process.pid == other)
}

/// The process that is the agent itself, below the scripts that started it. They may have started it in another folder.
fn itself<'a>(
    host: &dyn Processes,
    processes: &HashMap<u32, &'a Process>,
    root: &'a Process,
    kind: AgentKind,
) -> &'a Process {
    let mut process = root;
    // Whether `other` comes next below it. A shell script may start it through programs we do not know.
    let is_started_by = |other: &Process, process: &Process| {
        if !is_shell(&process.arguments) {
            return other.parent == process.pid;
        }
        let line = std::iter::successors(processes.get(&other.parent), |above| processes.get(&above.parent));
        let next = line.take(ANCESTORS).find(|above| recognize(&above.arguments).is_some());
        next.is_some_and(|next| next.pid == process.pid)
    };
    for _ in 0..ANCESTORS {
        if !is_script(&process.arguments) {
            break;
        }
        let is_next = |other: &&&Process| {
            other.interactive
                && recognize(&other.arguments) == Some(kind)
                && is_started_by(other, process)
                && is_one_program(host, other.pid, process.pid)
                // An agent that runs as a script asks others something this way.
                && !runs_once(kind, &other.arguments)
        };
        let mut next = processes.values().filter(is_next);
        // Of several nobody knows which one it is.
        let (Some(only), None) = (next.next(), next.next()) else { break };
        process = only;
    }
    process
}

/// Does this script of a shell only have an answer printed right now? No agent is written for a shell, so there is nobody to
/// talk to until it starts one. Of a script for another interpreter this is not known: it may be the agent.
fn prints_only(processes: &HashMap<u32, &Process>, root: &Process, kind: AgentKind) -> bool {
    let is_started = |process: &&Process| {
        recognize(&process.arguments) == Some(kind)
            && !is_shell(&process.arguments)
            && is_below(processes, process.pid, root.pid)
    };
    let mut started = processes.values().copied().filter(is_started).peekable();
    is_shell(&root.arguments) && started.peek().is_some() && started.all(|process| runs_once(kind, &process.arguments))
}

impl Agents {
    /// `sessions` are the terminals that still have a record.
    pub fn open(ports: AgentPorts, changes: Arc<Changes>, sessions: &HashSet<SessionId>) -> Result<Self, Failure> {
        let failed = |e: StoreError| Failure::new(FailureKind::Unavailable, e.to_string());
        let mut table = Table { unverified: true, ..Table::default() };
        let (mut updates, now) = (Vec::new(), ports.clock.now());
        for (id, json) in ports.store.load(AGENT).map_err(failed)? {
            // Losing one is better than not starting: it only serves to resume a conversation.
            let agent = serde_json::from_str::<Agent>(&json).ok();
            let Some(mut agent) = agent.filter(|a| a.session.as_ref().is_some_and(|s| sessions.contains(s))) else {
                updates.push(Change::Delete { kind: AGENT, id });
                continue;
            };
            if agent.is_alive() {
                (agent.ended_at, agent.cut_off) = (Some(now), true);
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
        Ok(Self {
            ports,
            changes,
            table: Mutex::new(table),
            scanning: Mutex::new(()),
            scans: AtomicU64::new(0),
            arrivals: Arrivals::default(),
            left: Mutex::default(),
            terminals: Mutex::default(),
        })
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        lock(&self.table)
    }

    /// Reads the terminal state of agents in a session without holding either table lock.
    /// `fronts` are all groups that may have been in front.
    pub fn prefetch_terminals(&self, session: &SessionId, fronts: &[Option<u32>]) {
        let (targets, relays): (Vec<(u32, Option<u64>)>, Vec<u32>) = {
            let table = self.table();
            let targets: Vec<(u32, Option<u64>)> = table
                .records
                .values()
                .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session))
                .filter_map(|agent| Some((agent.pid?, agent.pid_since)))
                .collect();
            if targets.is_empty() {
                drop(table);
                lock(&self.terminals).remove(session);
                return;
            }
            let relays = table
                .last_processes
                .iter()
                .filter(|process| is_relay(&process.arguments))
                .map(|process| process.pid)
                .collect();
            (targets, relays)
        };
        let relayed = relays.iter().any(|pid| {
            let group = self.ports.processes.group_of(*pid);
            group.is_some() && fronts.contains(&group)
        });
        // What an earlier look read stays, because a title that was read with it may be on its way.
        if !relayed {
            return;
        }
        let mut fresh = HashMap::new();
        for (pid, started) in targets {
            fresh.insert(pid, (started, self.ports.processes.terminal_of(pid)));
        }
        lock(&self.terminals).insert(session.clone(), fresh);
    }

    fn prefetch_process(&self, session: &SessionId, pid: u32, started: Option<u64>) {
        let terminal = self.ports.processes.terminal_of(pid);
        lock(&self.terminals).entry(session.clone()).or_default().insert(pid, (started, terminal));
    }

    fn cached(&self, session: &SessionId) -> TerminalCache {
        lock(&self.terminals).get(session).cloned().unwrap_or_default()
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

    /// An event from a hook of the agent whose process is `pid`. Gives the agent as it was right after that, because its next
    /// event may come at once.
    pub fn report(
        &self,
        kind: AgentKind,
        pid: u32,
        event: &Value,
        places: Places<'_>,
        owner: Owner<'_>,
    ) -> Option<Agent> {
        let _turn = self.arrivals.turn(pid);
        self.forget_reused(pid);
        let is_known = self.is_known(pid);
        // Which of the processes speaks does not matter once that is settled.
        if (!is_known || self.is_open(pid)) && !self.look_up(kind, pid, event, places, owner) && !is_known {
            return None;
        }
        let now = self.ports.clock.now();
        let mut table = self.table();
        let agent = table.by_pid(pid)?;
        // The agent's own kind: some run the hooks of others as well.
        let origin = Origin { conversation: agent.conversation.as_deref(), crew: Some(&agent.crew) };
        let report = read_hook(agent.kind, event, origin)?;
        let mut changed = false;
        let moved = report.conversation.is_some() && agent.conversation != report.conversation;
        if moved {
            let before = std::mem::replace(&mut agent.conversation, report.conversation);
            let id = agent.id.clone();
            lock(&self.left).extend(before.map(|before| (id, before)));
            changed = true;
        }
        if report.task.is_some() {
            // An element that we do not know may be from the agent itself, while a question is still open.
            if !report.task.as_ref().is_some_and(|task| task.starts_with('<')) {
                agent.status.prompted();
            }
            changed |= agent.task != report.task;
            agent.task = report.task;
        }
        if report.subagents_ended {
            changed |= agent.status.subagents_ended(now);
        }
        if agent.kind == AgentKind::Grok
            && matches!(
                report.signal,
                Some(Signal::Unlisted { outcome: Outcome::Interrupted | Outcome::Failed })
                    | Some(Signal::Finished { outcome: Outcome::Failed, .. })
            )
            && agent.crew.alive_subagents() > 0
        {
            agent.status.mark_waiting_on_subagents();
        }
        if let Some(id) = report.background_stopped_id.as_deref() {
            changed |= agent.status.background_ended(Some(id));
        }
        if report.background_ended {
            for id in &report.background_ended_ids {
                changed |= agent.status.background_ended(Some(id));
            }
        }
        let child_finished = matches!(report.signal, Some(Signal::ChildFinished { .. }));
        if child_finished && !report.background_ids.is_empty() {
            agent.status.set_background_tasks(&report.background_ids);
        }
        if let Some(signal) = report.signal {
            changed |= agent.status.apply_call(signal, &report.call, Source::Hook, now);
        }
        if agent.kind == AgentKind::Grok
            && matches!(
                report.signal,
                Some(Signal::Unlisted { outcome: Outcome::Interrupted | Outcome::Failed })
                    | Some(Signal::Finished { outcome: Outcome::Failed, .. })
            )
            && agent.crew.alive_subagents() > 0
        {
            agent.status.mark_waiting_on_subagents();
        }
        if !child_finished && !report.background_ids.is_empty() {
            agent.status.set_background_tasks(&report.background_ids);
        }
        if report.background_subagents_only {
            agent.status.mark_waiting_on_subagents();
        }
        if !report.grok_shell_ids.is_empty() || report.grok_subagents || report.grok_unknown_tasks {
            agent.status.set_grok_tasks(&report.grok_shell_ids, report.grok_subagents, report.grok_unknown_tasks);
        }
        if report.starts_background {
            agent.status.note_background_started(report.background_started_id.as_deref());
        }
        if let Some(task) = report.grok_started_task.as_deref() {
            agent.status.grok_task_started(task);
        }
        if let Some(message) = report.grok_task_message.as_deref() {
            changed |= agent.status.grok_task_completed(message, now);
        }
        if let Some(change) = report.tool
            && (!report.call.is_plugin()
                || agent.status.activity == Activity::Working
                || matches!(change, kw_core::agent::ToolChange::Finished))
        {
            agent.status.note_tool(change, &report.call, now);
        }
        if report.is_limited {
            agent.limited = Some(agent.status.since);
        }
        if let Some(event) = report.crew {
            if let CrewEvent::Started { id, .. } = &event {
                agent.status.subagent_started(id);
            }
            changed |= agent.crew.apply(event.within(agent.conversation.as_deref()), now);
            if agent.kind == AgentKind::Grok && agent.crew.has_subagents() && agent.crew.alive_subagents() == 0 {
                changed |= agent.status.subagents_ended(now);
            }
        }
        let update = record(agent).filter(|_| moved);
        let now_known = agent.clone();
        self.save(update);
        drop(table);
        if changed {
            self.changes.announce();
        }
        Some(now_known)
    }

    /// Conversations that agents have left since the last time somebody asked.
    pub fn take_left(&self) -> Vec<(AgentId, String)> {
        std::mem::take(&mut *lock(&self.left))
    }

    fn is_known(&self, pid: u32) -> bool {
        self.table().by_pid(pid).is_some()
    }

    /// Is it not sure yet which process is the agent that this one belongs to?
    fn is_open(&self, pid: u32) -> bool {
        let mut table = self.table();
        let root = table.by_pid(pid).and_then(|agent| agent.pid);
        let body = root.and_then(|root| table.itself.get(&root));
        body.is_some_and(|body| !body.is_settled || Some(pid) == root && body.pid != pid)
    }

    /// Finds the agent a hook speaks for. False when it is none of ours.
    fn look_up(&self, kind: AgentKind, pid: u32, event: &Value, places: Places<'_>, owner: Owner<'_>) -> bool {
        if self.table().seen.get(&pid).is_some_and(|seen| seen.root.is_none()) {
            return false;
        }
        let started = self.ports.processes.started(pid);
        let before = self.signs();
        let Ok(processes) = self.ports.processes.list() else { return false };
        self.remember_processes(&processes);
        let by_pid: HashMap<_, _> = processes.iter().map(|process| (process.pid, process)).collect();
        let places = places();
        for place in &places {
            self.prefetch_terminals(&place.session, &[place.foreground]);
        }
        let leaders = tops(&places);
        let (root, kind) = match family(self.ports.processes.as_ref(), &by_pid, &leaders, pid) {
            Family::Of(root, kind) => (root, kind),
            // Somebody tries the hook by hand. The shell may still become an agent.
            Family::None if by_pid.get(&pid).is_some_and(|process| is_shell(&process.arguments)) => return false,
            // Started through a program we do not know. It has our hook, so it is the agent it says it is.
            Family::None => (pid, kind),
            Family::Nested { .. } => {
                self.table().seen.insert(pid, Seen { started, root: None });
                return false;
            }
        };
        let Some(process) = by_pid.get(&root) else { return false };
        let speaker = speaking(&by_pid, root, pid, kind);
        let is_under_script = speaker.is_some_and(|speaker| speaker.pid != root);
        if !is_under_script && self.left_to_print(&by_pid, process, kind, &before) {
            if by_pid.get(&pid).is_some_and(|process| runs_once(kind, &process.arguments)) {
                // It will report more.
                self.remember(pid, started, Met::No, root);
            }
            return false;
        }
        let said = event.get("cwd").and_then(Value::as_str).map(PathBuf::from);
        let own = speaker.unwrap_or_else(|| itself(self.ports.processes.as_ref(), &by_pid, process, kind));
        let met = if self.is_known(root) {
            Met::Yes
        } else {
            let lookup = make_lookup(self.ports.processes.as_ref(), &places, &by_pid);
            self.meet(process, own, kind, said, &lookup, owner)
        };
        let known = self.table().itself.get(&root).copied();
        // One that was started by the agent may have spoken before it.
        let is_news = |known: Body| !known.is_settled || is_below(&by_pid, known.pid, own.pid);
        if speaker.is_some() && known.is_some_and(is_news) {
            self.take_folder(root, known, Body { is_settled: true, ..self.body(process, own) }, owner);
        }
        // It has shown that there is an agent, and has nothing else to say about it.
        if speaker.is_some_and(|agent| is_run_of(&by_pid, agent, pid, kind)) {
            self.table().seen.insert(pid, Seen { started, root: None });
            return false;
        }
        self.remember(pid, started, met, root);
        met == Met::Yes
    }

    fn remember(&self, pid: u32, started: Option<u64>, met: Met, root: u32) {
        if met != Met::Later {
            self.table().seen.insert(pid, Seen { started, root: (met == Met::Yes).then_some(root) });
        }
    }

    /// Is this number used by another process than the one we know by it?
    fn is_reused(&self, pid: u32) -> bool {
        let known = self.table().seen.get(&pid).and_then(|seen| seen.started);
        known.is_some_and(|known| self.ports.processes.started(pid).is_some_and(|now| now != known))
    }

    /// Ends the agent that had this number if it belongs to another process now.
    fn forget_reused(&self, pid: u32) {
        let root = self.table().seen.get(&pid).and_then(|seen| seen.root);
        for pid in [Some(pid), root].into_iter().flatten().filter(|pid| self.is_reused(*pid)) {
            let gone = self.table().alive().find(|agent| agent.pid == Some(pid)).map(|agent| agent.id.clone());
            self.finish(gone.as_slice());
            self.table().seen.remove(&pid);
        }
    }

    /// The table, and the owner of a folder as of now. Finding it can run git and can assign the agents anew, both of
    /// which must not happen under the lock. None when it cannot be told, or when the workspaces keep changing.
    fn table_with_owner(&self, dir: &Path, owner: Owner<'_>) -> (MutexGuard<'_, Table>, Option<Option<WorkspaceId>>) {
        for _ in 0..OWNER_TRIES {
            let before = self.table().assigned;
            let found = owner(dir);
            let table = self.table();
            // An `assign` that comes later sees what is recorded now. Who cannot tell may need a minute to say so, and
            // events of the agent wait meanwhile, so it is asked again later.
            if table.assigned == before || found.is_none() {
                return (table, found);
            }
        }
        (self.table(), None)
    }

    fn body(&self, root: &Process, own: &Process) -> Body {
        let mut command = DefaultHasher::new();
        own.arguments.hash(&mut command);
        let started = self.ports.processes.started(own.pid);
        Body { pid: own.pid, started, command: command.finish(), is_settled: !is_script(&root.arguments) }
    }

    /// The script `root` may have started the agent itself by now, may be between two of them, or may have become it.
    fn went_on(&self, root: &Process, own: &Process, owner: Owner<'_>) {
        let Some(known) = self.table().itself.get(&root.pid).copied() else { return };
        let body = self.body(root, own);
        let is_over = !known.is_there(self.ports.processes.as_ref());
        if known != body && (!known.is_settled || is_over) {
            self.take_folder(root.pid, Some(known), body, owner);
        }
    }

    /// What each agent has told of itself so far.
    fn signs(&self) -> Signs {
        self.table().alive().map(|agent| (agent.id.clone(), Sign::of(agent))).collect()
    }

    /// A script that only prints an answer now is no agent, also when it was taken for one before. `before` was taken
    /// before the processes were listed: an agent that has spoken since then runs, whatever that list says.
    fn left_to_print(
        &self,
        processes: &HashMap<u32, &Process>,
        root: &Process,
        kind: AgentKind,
        before: &Signs,
    ) -> bool {
        if !prints_only(processes, root, kind) {
            return false;
        }
        let mut table = self.table();
        // The agent that has spoken still runs, under whatever name.
        let body = table.itself.get(&root.pid).copied();
        if body
            .is_some_and(|body| body.is_settled && body.pid != root.pid && body.is_there(self.ports.processes.as_ref()))
        {
            return false;
        }
        if table.by_pid(root.pid).is_some_and(|agent| before.get(&agent.id) != Some(&Sign::of(agent))) {
            return true;
        }
        table.seen.remove(&root.pid);
        let known = table.by_pid(root.pid).map(|agent| (agent.id.clone(), agent.conversation.is_some()));
        if let Some((id, false)) = &known {
            // There never was an agent that could be resumed.
            table.records.remove(id);
        }
        drop(table);
        self.finish(known.map(|(id, _)| id).as_slice());
        true
    }

    /// The agent belongs to the folder this process is in. Without an answer it is asked again at the next look. `known` is
    /// what was known before. When something else has been found out since then, that counts.
    fn take_folder(&self, root: u32, known: Option<Body>, body: Body, owner: Owner<'_>) {
        let Some(cwd) = self.ports.processes.cwd(body.pid) else { return };
        let mut table = self.table();
        if table.itself.get(&root).copied() == known && table.by_pid(root).is_none_or(|agent| agent.cwd == cwd) {
            // Nothing to ask git for, which may take a minute.
            table.itself.insert(root, body);
            return;
        }
        drop(table);
        let (mut table, workspace) = self.table_with_owner(&cwd, owner);
        if table.itself.get(&root).copied() != known {
            return;
        }
        table.itself.insert(root, body);
        let roots = table.workspaces.clone();
        let Some(agent) = table.by_pid(root).filter(|agent| agent.cwd != cwd) else { return };
        agent.cwd = cwd;
        let id = agent.id.clone();
        if let Some(workspace) = workspace {
            agent.workspace = workspace;
            agent.folders = folder_names(&roots, agent);
            let update = record(agent);
            table.unplaced.remove(&id);
            self.save(update);
        } else {
            agent.folders = folder_names(&roots, agent);
            self.save(record(agent));
            table.unplaced.insert(id, 0);
        }
        drop(table);
        self.changes.announce();
    }

    /// Registers an agent found running. Outside our terminals only agents that somebody sits in front of count.
    /// `own` is the process of the agent itself, if a script started it.
    fn meet(
        &self,
        process: &Process,
        own: &Process,
        kind: AgentKind,
        said: Option<PathBuf>,
        lookup: &Lookup<'_>,
        owner: Owner<'_>,
    ) -> Met {
        let (places, _by_pid) = (lookup.places, lookup.by_pid);
        // Nobody can talk to it.
        if runs_once(kind, &process.arguments) {
            return Met::No;
        }
        let started = self.ports.processes.started(process.pid);
        let session = self.ports.processes.session_of(process.pid);
        let direct = session.and_then(|leader| places.iter().find(|place| place.leader == leader));
        let place = direct.or_else(|| {
            process.interactive.then(|| attached_place(self.ports.processes.as_ref(), lookup, process.pid)).flatten()
        });
        let proxy = direct.is_none() && place.is_some();
        if place.is_none() && !process.interactive {
            return Met::No;
        }
        let Some(cwd) = self.ports.processes.cwd(own.pid).or(said) else { return Met::Later };
        let now = self.ports.clock.now();
        let began_at = self
            .ports
            .processes
            .began(process.pid)
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|elapsed| Millis::try_from(elapsed.as_millis()).ok())
            .unwrap_or(now);
        let own_place = self
            .ports
            .processes
            .session_of(process.pid)
            .and_then(|leader| places.iter().find(|place| place.leader == leader))
            .or(place);
        let mut agent = Agent {
            id: AgentId::new(format!("{}_{}", AgentId::PREFIX, self.ports.ids.fresh())),
            kind,
            session: None,
            workspace: None,
            cwd,
            conversation: None,
            pid: Some(process.pid),
            pid_since: self.ports.processes.started(process.pid),
            task: None,
            status: Status::found(now),
            started_at: now,
            began_at,
            title_owner: false,
            in_front: false,
            title_applied_at: 0,
            folders: Vec::new(),
            title_seen: false,
            ended_at: None,
            cut_off: false,
            limited: None,
            crew: Crew::default(),
        };
        if proxy && let Some(place) = place {
            self.prefetch_process(&place.session, process.pid, agent.pid_since);
        }
        let cached = place.map(|place| self.cached(&place.session)).unwrap_or_default();
        let view = CachedProcesses { inner: self.ports.processes.as_ref(), cached: &cached };
        let (mut table, workspace) = self.table_with_owner(&agent.cwd, owner);
        if table.by_pid(process.pid).is_some() {
            return Met::Yes;
        }
        match workspace {
            Some(workspace) => agent.workspace = workspace,
            None => drop(table.unplaced.insert(agent.id.clone(), 0)),
        }
        agent.folders = folder_names(&table.workspaces, &agent);
        if let Some(shell) = table.shell_leaders.get(&process.pid).filter(|shell| shell.started == started)
            && let Some(place) = own_place
        {
            let (title, title_at) = (place.title.as_str(), place.title_at);
            // Without a mark only a folder or a sign of the agent tells it from what the shell wrote right before.
            let old = !title_has_own_mark(kind, title)
                && (title == shell.title
                    || title_at <= shell.seen_at
                    || !(title_matches_folder(&agent, title)
                        || title_has_brand(kind, title) && !looks_like_shell_title(kind, title)));
            agent.began_at = began_at.max(if old { now } else { shell.seen_at.saturating_sub(OWN_TITLE_DELAY) });
        }
        table.seen.insert(process.pid, Seen { started, root: Some(process.pid) });
        table.itself.insert(process.pid, self.body(process, own));
        let group = self.ports.processes.group_of(process.pid);
        let mut changes =
            place.map(|place| table.enter(&mut agent, place, now, group, &view, proxy)).unwrap_or_default();
        changes.extend(record(&agent));
        table.front_since.insert(agent.id.clone(), agent.began_at);
        table.records.insert(agent.id.clone(), agent);
        self.save(changes);
        drop(table);
        self.changes.announce();
        Met::Yes
    }

    /// A terminal is known only a moment after its first process runs, and an agent may be found in between.
    fn settle_in(&self, lookup: &Lookup<'_>) {
        let outside: Vec<(u32, Option<u64>)> =
            self.table().alive().filter(|a| a.session.is_none()).filter_map(|a| Some((a.pid?, a.pid_since))).collect();
        let processes = self.ports.processes.as_ref();
        for (pid, started) in outside {
            let Some(place) = attached_place(processes, lookup, pid) else { continue };
            let proxy = processes.session_of(pid) != Some(place.leader);
            self.prefetch_process(&place.session, pid, started);
            let cached = self.cached(&place.session);
            let view = CachedProcesses { inner: processes, cached: &cached };
            let now = self.ports.clock.now();
            let mut table = self.table();
            let Some(mut agent) = table.by_pid(pid).cloned() else { continue };
            let group = processes.group_of(pid);
            let mut changes = table.enter(&mut agent, place, now, group, &view, proxy);
            changes.extend(record(&agent));
            let since = agent.began_at;
            table.front_since.entry(agent.id.clone()).or_insert(since);
            table.records.insert(agent.id.clone(), agent);
            self.save(changes);
            drop(table);
            self.changes.announce();
        }
    }

    /// Agents that the user has started without our hooks do not tell their conversation. `find` may know it all the same.
    pub fn follow_silent(&self, find: Conversations<'_>) {
        let table = self.table();
        let silent = table.alive().filter(|agent| !agent.status.hooked).filter_map(|agent| {
            let root = agent.pid?;
            let pid = table.itself.get(&root).map_or(root, |own| own.pid);
            Some((agent.id.clone(), agent.kind, pid, agent.conversation.clone()))
        });
        let silent: Vec<_> = silent.collect();
        drop(table);
        for (id, kind, pid, known) in silent {
            let found = self.ports.processes.began(pid).and_then(|began| find(kind, pid, began, known.as_deref()));
            let Some(found) = found.filter(|found| known.as_ref() != Some(found)) else { continue };
            let mut table = self.table();
            // It may have ended or spoken meanwhile.
            let is_silent = |agent: &&mut Agent| agent.is_alive() && !agent.status.hooked;
            let Some(agent) = table.records.get_mut(&id).filter(is_silent) else { continue };
            let before = agent.conversation.replace(found);
            let update = record(agent);
            lock(&self.left).extend(before.map(|before| (id, before)));
            self.save(update);
            drop(table);
            self.changes.announce();
        }
    }

    /// Asks again for the workspace of agents for which it could not be told.
    fn place(&self, owner: Owner<'_>) {
        let mut table = self.table();
        let Table { records, unplaced, .. } = &mut *table;
        let mut wanted = Vec::new();
        for (id, tries) in unplaced {
            let is_due = is_due(tries);
            wanted.extend(records.get(id).filter(|_| is_due).map(|agent| (id.clone(), agent.cwd.clone())));
        }
        drop(table);
        for (id, cwd) in wanted {
            let (mut table, workspace) = self.table_with_owner(&cwd, owner);
            let Some(workspace) = workspace else { continue };
            table.unplaced.remove(&id);
            let roots = table.workspaces.clone();
            let update = table.records.get_mut(&id).filter(|agent| agent.workspace != workspace).and_then(|agent| {
                agent.workspace = workspace;
                agent.folders = folder_names(&roots, agent);
                record(agent)
            });
            let changed = update.is_some();
            self.save(update);
            drop(table);
            if changed {
                self.changes.announce();
            }
        }
    }

    /// Looks at the running processes: finds new agents, and ends the ones that are gone.
    pub fn scan(&self, places: Places<'_>, owner: Owner<'_>) {
        let asked = self.scans.load(Ordering::SeqCst);
        let _one = lock(&self.scanning);
        if self.scans.load(Ordering::SeqCst) != asked {
            // Another one has begun, and so listed the processes, after we were asked. One that had begun before counts in
            // `asked`, because it was still holding the lock.
            return;
        }
        self.scans.fetch_add(1, Ordering::SeqCst);
        // Taken first: an agent met after the list was made is not in it, and not gone either.
        let tracked: Vec<_> = self.table().alive().map(|agent| (agent.id.clone(), agent.pid, agent.kind)).collect();
        let before = self.signs();
        let listed_at = self.ports.clock.now();
        let Ok(processes) = self.ports.processes.list() else {
            self.table().unverified = true;
            return;
        };
        self.remember_processes(&processes);
        let by_pid: HashMap<_, _> = processes.iter().map(|process| (process.pid, process)).collect();
        let is_gone = |pid: Option<u32>, kind| match pid.and_then(|pid| by_pid.get(&pid)) {
            Some(process) => {
                self.is_reused(process.pid) || recognize(&process.arguments).is_some_and(|now| now != kind)
            }
            None => true,
        };
        let gone = tracked.into_iter().filter(|(_, pid, kind)| is_gone(*pid, *kind)).map(|(id, ..)| id);
        self.finish(&gone.collect::<Vec<_>>());
        let known: Vec<_> = self.table().seen.keys().copied().collect();
        for pid in known.into_iter().filter(|pid| self.is_reused(*pid)) {
            self.table().seen.remove(&pid);
        }
        self.place(owner);

        for (pid, kind) in self.known_scripts() {
            if let Some(root) = by_pid.get(&pid).filter(|root| !self.left_to_print(&by_pid, root, kind, &before)) {
                self.went_on(root, itself(self.ports.processes.as_ref(), &by_pid, root, kind), owner);
            }
        }

        let title_versions = self.table().title_versions.clone();
        let places = places();
        for place in &places {
            self.prefetch_terminals(&place.session, &[place.foreground]);
        }
        let lookup = make_lookup(self.ports.processes.as_ref(), &places, &by_pid);
        self.settle_in(&lookup);
        let leaders = tops(&places);
        for process in processes.iter().filter(|process| recognize(&process.arguments).is_some()) {
            let found = match family(self.ports.processes.as_ref(), &by_pid, &leaders, process.pid) {
                Family::Of(root, kind) => by_pid.get(&root).map(|root| (*root, kind)),
                Family::Nested { .. } | Family::None => None,
            };
            // One that was part of another agent stands alone once that has ended.
            let was_nested = self.table().seen.get(&process.pid).is_some_and(|seen| seen.root.is_none());
            let is_settled =
                self.is_known(process.pid) || (self.table().seen.contains_key(&process.pid) && !was_nested);
            if is_settled || (was_nested && found.is_none()) {
                continue;
            }
            let started = self.ports.processes.started(process.pid);
            let met = match found {
                Some((root, _)) if self.is_known(root.pid) => Met::Yes,
                // It may start an agent afterwards.
                Some((root, kind)) if prints_only(&by_pid, root, kind) => Met::Later,
                Some((root, kind)) => self.meet(
                    root,
                    itself(self.ports.processes.as_ref(), &by_pid, root, kind),
                    kind,
                    None,
                    &lookup,
                    owner,
                ),
                None => Met::No,
            };
            self.remember(process.pid, started, met, found.map_or(process.pid, |(root, _)| root.pid));
        }

        let mut nested: HashMap<_, Vec<_>> = HashMap::new();
        for process in processes.iter().filter(|process| recognize(&process.arguments).is_some()) {
            if let Family::Nested { root, program } =
                family(self.ports.processes.as_ref(), &by_pid, &leaders, process.pid)
            {
                let programs = nested.entry(root).or_default();
                if !programs.contains(&program) {
                    programs.push(program);
                }
            }
        }

        // An agent can start another one in any folder, also in another project.
        let (wanted, before) = self.strays(&nested);
        let placed: HashMap<_, _> = wanted
            .into_iter()
            .filter_map(|(id, pid)| {
                let cwd = self.ports.processes.cwd(pid)?;
                let workspace = owner(&cwd);
                Some((id, (cwd, workspace)))
            })
            .collect();

        for place in &places {
            self.prefetch_terminals(&place.session, &[place.foreground]);
        }
        let cached_all: HashMap<SessionId, TerminalCache> = lock(&self.terminals).clone();
        let flat: TerminalCache =
            cached_all.values().flat_map(|cache| cache.iter().map(|(pid, entry)| (*pid, *entry))).collect();
        let all_view = CachedProcesses { inner: self.ports.processes.as_ref(), cached: &flat };
        // Asked before the table is locked, because keys and titles wait for it.
        let leaders: HashSet<u32> = self.table().shell_leaders.keys().copied().collect();
        let shell_starts: HashMap<u32, Option<u64>> = processes
            .iter()
            .filter(|process| leaders.contains(&process.pid) || is_shell(&process.arguments))
            .map(|process| (process.pid, self.ports.processes.started(process.pid)))
            .collect();
        let now = self.ports.clock.now();
        let mut table = self.table();
        table.unverified = false;
        table.seen.retain(|pid, _| by_pid.contains_key(pid));
        table.itself.retain(|root, _| by_pid.contains_key(root));
        // What was found out before the last `assign` may be wrong by now.
        let is_current = table.assigned == before;
        let mut settled = false;
        let changed_titles: HashSet<_> = table
            .title_versions
            .iter()
            .filter(|(session, version)| title_versions.get(*session) != Some(*version))
            .map(|(session, _)| session.clone())
            .collect();
        let Table { records, strays, front_since, .. } = &mut *table;
        for agent in records.values_mut().filter(|agent| agent.is_alive()) {
            let place =
                agent.session.as_ref().and_then(|session| places.iter().find(|place| &place.session == session));
            if agent.session.as_ref().is_none_or(|session| !changed_titles.contains(session)) {
                let in_front = place
                    .and_then(|place| place.foreground)
                    .is_some_and(|front| in_front_of(&all_view, agent, front, &processes));
                if agent.in_front != in_front {
                    settled = true;
                    if in_front {
                        let since = place.map(|place| place.title_at).filter(|at| *at > 0).unwrap_or(now);
                        front_since.insert(agent.id.clone(), since);
                    }
                    agent.in_front = in_front;
                }
            }
            settled |= agent.status.settle(now, agent.session.is_some());
            let programs = agent.pid.and_then(|pid| nested.remove(&pid)).unwrap_or_default();
            settled |= agent.crew.programs(&programs, now);
            for id in programs.iter().map(Program::id) {
                if let Some((cwd, workspace)) = placed.get(&id) {
                    // Until it can be told, it belongs to nobody, and not to the workspace of whoever started it.
                    settled |= agent.crew.place(&id, cwd.clone(), workspace.clone());
                    if workspace.is_some() && is_current {
                        strays.remove(&id);
                    }
                }
            }
        }
        settled |= table.apply_held_titles(&all_view, now);
        let early_sessions: Vec<_> = table.early.keys().cloned().collect();
        for session in early_sessions {
            settled |= table.apply_early_if_in_front(&all_view, &processes, &session, now);
        }
        let registered: HashSet<u32> =
            table.records.values().filter(|agent| agent.is_alive()).filter_map(|agent| agent.pid).collect();
        let mut shell_leaders = std::mem::take(&mut table.shell_leaders);
        shell_leaders.retain(|pid, leader| {
            by_pid.contains_key(pid)
                && !registered.contains(pid)
                && leader.started == shell_starts.get(pid).copied().flatten()
        });
        for process in processes.iter().filter(|process| is_shell(&process.arguments)) {
            // Also one behind a relay, which can become an agent as well.
            if let Some(place) = attached_place(self.ports.processes.as_ref(), &lookup, process.pid) {
                let known = shell_leaders.get(&process.pid).map(|leader| leader.title.clone());
                let title = if place.title_at <= listed_at { place.title.clone() } else { known.unwrap_or_default() };
                shell_leaders.insert(
                    process.pid,
                    ShellLeader {
                        seen_at: listed_at,
                        started: shell_starts.get(&process.pid).copied().flatten(),
                        title,
                    },
                );
            }
        }
        table.shell_leaders = shell_leaders;
        drop(table);
        if settled {
            self.changes.announce();
        }
    }

    /// Programs whose workspace is not known and has to be asked for now, and how often owners had been applied then.
    fn strays(&self, nested: &HashMap<u32, Vec<Program>>) -> (Vec<(String, u32)>, u64) {
        let mut table = self.table();
        // Of an agent that is not kept, as one that only prints an answer, nobody is shown.
        let roots: HashSet<_> = table.alive().filter_map(|agent| agent.pid).collect();
        let shown = nested.iter().filter(|(root, _)| roots.contains(root)).flat_map(|(_, programs)| programs);
        let programs: HashMap<_, _> = shown.map(|program| (program.id(), program.pid)).collect();
        let known: HashSet<_> =
            table.alive().flat_map(|agent| agent.crew.members()).map(|member| member.id.clone()).collect();
        table.strays.retain(|id, _| programs.contains_key(id));
        for id in programs.keys().filter(|id| !known.contains(*id)) {
            table.strays.insert(id.clone(), 0);
        }
        let due = table.strays.iter_mut().filter_map(|(id, tries)| is_due(tries).then(|| (id.clone(), programs[id])));
        (due.collect(), table.assigned)
    }

    /// From now on agents end because the daemon does, so they stay recorded as running.
    pub fn leave(&self) {
        self.table().is_leaving = true;
    }

    fn finish(&self, gone: &[AgentId]) {
        if gone.is_empty() {
            return;
        }
        let now = self.ports.clock.now();
        let mut table = self.table();
        if table.is_leaving {
            return;
        }
        let mut changes = Vec::new();
        for id in gone {
            match table.records.get_mut(id) {
                Some(agent) if agent.session.is_some() => {
                    agent.ended_at = Some(now);
                    agent.crew.close(now);
                    changes.extend(record(agent));
                }
                // Outside our terminals there is nothing to start again.
                _ => {
                    table.records.remove(id);
                    changes.push(Change::Delete { kind: AGENT, id: id.to_string() });
                }
            }
        }
        table.prune();
        self.save(changes);
        drop(table);
        self.changes.announce();
    }

    /// Agents that are known by a script, which may start another process at any time.
    fn known_scripts(&self) -> Vec<(u32, AgentKind)> {
        let table = self.table();
        let is_open = |pid: &u32| table.itself.get(pid).is_some_and(|body| !body.is_settled || body.pid != *pid);
        table.alive().filter_map(|agent| Some((agent.pid.filter(is_open)?, agent.kind))).collect()
    }

    /// Where the agent runs that is known by this process.
    fn folder_of(&self, itself: &HashMap<u32, Body>, root: u32) -> Option<PathBuf> {
        let processes = self.ports.processes.as_ref();
        // Another process may have the number of one that ended.
        let own = itself.get(&root).filter(|body| body.is_there(processes));
        processes.cwd(own.map_or(root, |body| body.pid))
    }

    /// Workspaces were moved, and the agents in them went along.
    pub fn follow(&self, moves: &[Move]) {
        let mut table = self.table();
        let mut changes = Vec::new();
        let Table { records, itself, workspaces, .. } = &mut *table;
        let move_of = |workspace: Option<&WorkspaceId>| moves.iter().find(|own| workspace == Some(&own.workspace));
        for agent in records.values_mut() {
            // Subagents can work in another worktree than their agent, and have no process that tells where they are.
            agent.crew.follow(|workspace, dir| move_of(Some(workspace))?.rebased(dir));
            let Some(own) = move_of(agent.workspace.as_ref()) else { continue };
            // One that was started in the old place since then belongs to what is there now.
            let now = agent.pid.filter(|_| agent.is_alive()).and_then(|pid| self.folder_of(itself, pid));
            if now.is_some_and(|now| now.starts_with(own.from.as_path())) {
                continue;
            }
            if let Some(cwd) = own.rebased(&agent.cwd) {
                agent.cwd = cwd;
                agent.folders = folder_names(workspaces, agent);
                changes.extend(record(agent));
            }
        }
        self.save(changes);
    }

    /// Remembers where workspaces are, so status reading stops folder names at the workspace root.
    pub fn remember_workspaces(&self, workspaces: &[Workspace]) {
        let mut table = self.table();
        table.workspaces =
            workspaces.iter().map(|workspace| (workspace.id.clone(), workspace.path.as_path().to_path_buf())).collect();
        let Table { records, workspaces: roots, .. } = &mut *table;
        for agent in records.values_mut() {
            agent.folders = folder_names(roots, agent);
        }
    }

    /// Applies the current owner of each agent's folder. `owner` returns None when it cannot tell. `may_be_other`: could
    /// the folder belong to a worktree that nobody has told us about? That matters as long as git has not answered.
    pub fn assign(
        &self,
        owner: impl Fn(&Path) -> Option<Option<WorkspaceId>>,
        is_there: impl Fn(&Path) -> bool,
        may_be_other: impl Fn(&Path) -> bool,
    ) {
        let mut table = self.table();
        table.assigned += 1;
        let mut changes = Vec::new();
        let Table { records, unplaced, itself, strays, workspaces, .. } = &mut *table;
        for agent in records.values_mut() {
            // Its folder was moved, or a folder above it, and only the process knows where to.
            if agent.is_alive()
                && !is_there(&agent.cwd)
                && let Some(now) = agent.pid.and_then(|pid| self.folder_of(itself, pid))
                && now != agent.cwd
                && matches!(owner(&now), Some(Some(_)))
            {
                agent.cwd = now;
                changes.extend(record(agent));
            }
            agent.crew.assign(|id, cwd| {
                let is_guess = strays.contains_key(id) && may_be_other(cwd);
                if is_guess { None } else { owner(cwd) }
            });
            let Some(workspace) = owner(&agent.cwd) else { continue };
            if unplaced.contains_key(&agent.id) && may_be_other(&agent.cwd) {
                continue;
            }
            if agent.workspace != workspace {
                agent.workspace = workspace;
                changes.extend(record(agent));
            }
            agent.folders = folder_names(workspaces, agent);
        }
        let changed = !changes.is_empty();
        self.save(changes);
        drop(table);
        if changed {
            self.changes.announce();
        }
    }

    fn remember_processes(&self, processes: &[Process]) {
        let mut groups: HashMap<u32, Vec<u32>> = HashMap::new();
        for process in processes {
            if let Some(group) = self.ports.processes.group_of(process.pid) {
                groups.entry(group).or_default().push(process.pid);
            }
        }
        let mut table = self.table();
        table.last_processes = processes.to_vec();
        table.last_groups = groups;
    }

    fn dead_group_members(&self, session: &SessionId, front: Option<u32>) -> Vec<Process> {
        let Some(front) = front else { return Vec::new() };
        let table = self.table();
        let living: Vec<_> = table
            .records
            .values()
            .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session))
            .collect();
        if living.is_empty()
            || living.iter().any(|agent| own_group_in_front(self.ports.processes.as_ref(), agent, front))
        {
            return Vec::new();
        }
        let Some(members) = table.last_groups.get(&front) else { return Vec::new() };
        table.last_processes.iter().filter(|process| members.contains(&process.pid)).cloned().collect()
    }

    /// The program in a terminal reported its status, or changed the title.
    pub fn heard(&self, session: &SessionId, signal: Signal) {
        self.heard_at(session, signal, None);
    }

    pub fn heard_at(&self, session: &SessionId, signal: Signal, front: Option<u32>) {
        self.prefetch_terminals(session, &[front]);
        let now = self.ports.clock.now();
        let members = self.dead_group_members(session, front);
        let cached = self.cached(session);
        let view = CachedProcesses { inner: self.ports.processes.as_ref(), cached: &cached };
        let processes = &view as &dyn Processes;
        let mut table = self.table();
        let id = id_in_front(&table, processes, session, front, &members);
        let changed = if let Some(id) = id {
            table.early.remove(session);
            table.records.get_mut(&id).is_some_and(|agent| agent.status.apply(signal, Source::Program, now))
        } else {
            table.early.insert(session.clone(), (signal, front, now, None, front.is_none()));
            false
        };
        drop(table);
        if changed {
            self.changes.announce();
        }
    }

    pub fn heard_unsure(&self, session: &SessionId, signal: Signal, front: Option<u32>, after: Option<u32>) {
        self.prefetch_terminals(session, &[front, after]);
        let now = self.ports.clock.now();
        let front_members = self.dead_group_members(session, front);
        let after_members = self.dead_group_members(session, after);
        let cached = self.cached(session);
        let view = CachedProcesses { inner: self.ports.processes.as_ref(), cached: &cached };
        let processes = &view as &dyn Processes;
        let mut table = self.table();
        let mut id = None;
        if let Some(front) = front {
            id = id_in_front(&table, processes, session, Some(front), &front_members);
        }
        if id.is_none()
            && let Some(after) = after
        {
            id = id_in_front(&table, processes, session, Some(after), &after_members);
        }
        let stored = after.or(front);
        if id.is_none() && stored.is_none() {
            id = table
                .records
                .values()
                .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session) && agent.in_front)
                .max_by_key(|agent| agent.started_at)
                .map(|agent| agent.id.clone());
        }
        let changed = if let Some(id) = id {
            table.early.remove(session);
            table.records.get_mut(&id).is_some_and(|agent| agent.status.apply(signal, Source::Program, now))
        } else {
            let living: Vec<_> = table
                .records
                .values()
                .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session))
                .map(|agent| agent.id.clone())
                .collect();
            let for_agent = (stored.is_none() && living.len() == 1).then(|| living[0].clone());
            table.early.insert(session.clone(), (signal, stored, now, for_agent, false));
            false
        };
        drop(table);
        if changed {
            self.changes.announce();
        }
    }

    /// The agent that a key reaches.
    pub fn id_at(&self, session: &SessionId, front: Option<u32>) -> Option<AgentId> {
        if front.is_none() {
            return self.table().in_session(session).map(|agent| agent.id.clone());
        }
        self.prefetch_terminals(session, &[front]);
        let members = self.dead_group_members(session, front);
        let cached = self.cached(session);
        let view = CachedProcesses { inner: self.ports.processes.as_ref(), cached: &cached };
        let table = self.table();
        id_in_front(&table, &view, session, front, &members)
    }

    pub fn interrupt_agent(&self, id: &AgentId, ctrl_c: bool) {
        let now = self.ports.clock.now();
        if let Some(agent) = self.table().records.get_mut(id) {
            agent.status.interrupt_key(now, ctrl_c);
        }
    }

    /// Does the agent in this terminal wait for an answer?
    pub fn is_asking(&self, session: &SessionId) -> bool {
        self.is_asking_at(session, None)
    }

    pub fn is_asking_at(&self, session: &SessionId, front: Option<u32>) -> bool {
        self.prefetch_terminals(session, &[front]);
        let members = self.dead_group_members(session, front);
        let cached = self.cached(session);
        let view = CachedProcesses { inner: self.ports.processes.as_ref(), cached: &cached };
        let mut table = self.table();
        table.in_session_at(session, front, &view, &members).is_some_and(|agent| agent.is_asking())
    }

    fn choose_title_owner(
        &self,
        table: &mut Table,
        session: &SessionId,
        claim: &TitleClaim<'_>,
        processes: &dyn Processes,
    ) -> (Option<AgentId>, bool) {
        let snapshot = &table.last_processes;
        let groups = &table.last_groups;
        let front_since = &table.front_since;
        let known_marked = table.marked_titles.get(session).cloned();
        let chosen = table
            .records
            .values()
            .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session))
            .filter(|agent| {
                claim.front.is_some_and(|front| {
                    let start = agent.began_at.max(front_since.get(&agent.id).copied().unwrap_or(0));
                    let known_content =
                        known_marked.as_ref().is_some_and(|(id, text)| *id == agent.id && text == claim.title.trim());
                    (claim.fresh || title_has_own_mark(agent.kind, claim.title) || known_content || agent.in_front)
                        && title_front_matches(processes, snapshot, groups, agent, front, claim.title)
                        && title_is_owned(
                            agent.kind,
                            &TitleCheck {
                                title: claim.title,
                                title_at: claim.title_at,
                                in_front: true,
                                began_at: start,
                                fresh: claim.fresh,
                                known_start: agent.pid_since.is_some(),
                                known_content,
                            },
                        )
                })
            })
            .max_by_key(|agent| agent.started_at)
            .map(|agent| agent.id.clone());
        let mut changed = false;
        for agent in table.records.values_mut().filter(|agent| agent.session.as_ref() == Some(session)) {
            let owner = chosen.as_ref() == Some(&agent.id);
            changed |= agent.title_owner != owner;
            agent.title_owner = owner;
        }
        (chosen, changed)
    }

    pub fn titled(&self, session: &SessionId, title: &str, front: Option<u32>, leader: Option<u32>, now: Millis) {
        self.titled_at(session, title, front, leader, now, now);
    }

    pub fn titled_at(
        &self,
        session: &SessionId,
        title: &str,
        front: Option<u32>,
        _leader: Option<u32>,
        now: Millis,
        title_at: Millis,
    ) {
        // The caller announces the new title anyway.
        let cached = self.cached(session);
        let view = CachedProcesses { inner: self.ports.processes.as_ref(), cached: &cached };
        let processes = &view as &dyn Processes;
        let mut table = self.table();
        *table.title_versions.entry(session.clone()).or_default() += 1;
        table.held_titles.remove(session);
        {
            let Table { records, last_processes, last_groups, front_since, .. } = &mut *table;
            if let Some(front) = front {
                for agent in records.values_mut().filter(|agent| agent.session.as_ref() == Some(session)) {
                    let in_front = in_front_with_groups(processes, last_processes, last_groups, agent, front);
                    if in_front && !agent.in_front {
                        front_since.insert(agent.id.clone(), title_at);
                    }
                    agent.in_front = in_front;
                }
            }
        }
        let known_marked = table.marked_titles.get(session).cloned();
        let claim = TitleClaim { title, title_at, front, fresh: true };
        let (chosen, _) = self.choose_title_owner(&mut table, session, &claim, processes);
        let mut applied = chosen.is_some();
        let mut applied_id = chosen.clone();
        let mut held = false;
        if chosen.is_none()
            && let Some(front) = front
        {
            let owner = table
                .records
                .values()
                .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session))
                .filter(|agent| {
                    let live = agent
                        .pid
                        .is_some_and(|pid| agent.pid_since.is_none_or(|since| processes.started(pid) == Some(since)));
                    title_may_be_unmarked(agent.kind)
                        && !title_has_own_mark(agent.kind, title)
                        && (!looks_like_shell_title(agent.kind, title) || title_matches_folder(agent, title))
                        && live
                        && title_front_matches(
                            processes,
                            &table.last_processes,
                            &table.last_groups,
                            agent,
                            front,
                            title,
                        )
                })
                .max_by_key(|agent| agent.started_at)
                .map(|agent| agent.id.clone());
            if let Some(owner) = owner {
                table
                    .held_titles
                    .insert(session.clone(), HeldTitle { title: title.to_owned(), title_at, front, owner });
                held = true;
            }
        }
        if let Some(agent) = chosen.as_ref().and_then(|id| table.records.get_mut(id)) {
            agent.title_applied_at = title_at;
            if let Some(signal) = read_agent_title(agent, title) {
                agent.status.apply(signal, Source::Title, now);
            }
        } else if let Some(front) = front {
            let known = {
                let Table { records, last_processes, last_groups, front_since, .. } = &mut *table;
                records
                    .values_mut()
                    .filter(|agent| {
                        let start = agent.began_at.max(front_since.get(&agent.id).copied().unwrap_or(0));
                        agent.is_alive()
                            && agent.session.as_ref() == Some(session)
                            && title_at >= start.saturating_add(OWN_TITLE_DELAY)
                            && title_front_matches(processes, last_processes, last_groups, agent, front, title)
                    })
                    .max_by_key(|agent| agent.started_at)
                    .map(|agent| agent.id.clone())
            };
            if let Some(agent) = known.and_then(|id| table.records.get_mut(&id))
                && let Some(signal) = read_agent_title(agent, title)
            {
                agent.title_applied_at = title_at;
                agent.status.apply(signal, Source::Title, now);
                applied = true;
                applied_id = Some(agent.id.clone());
            }
        } else {
            // Without a foreground group, as when the terminal cannot say, trust the title as before.
            let newest = table
                .records
                .values_mut()
                .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session))
                .max_by_key(|agent| (agent.in_front, agent.started_at));
            if let Some(agent) = newest
                && let Some(signal) = read_agent_title(agent, title)
            {
                agent.status.apply(signal, Source::Title, now);
                applied = true;
                applied_id = Some(agent.id.clone());
            }
        }
        if let Some(id) = applied_id {
            let marked = table.records.get(&id).is_some_and(|agent| title_has_own_mark(agent.kind, title));
            let known_same = known_marked.as_ref().is_some_and(|(owner, text)| *owner == id && text == title.trim());
            if marked {
                if let Some(entry) = table.records.get(&id).and_then(|agent| marked_title(agent, title)) {
                    table.marked_titles.insert(session.clone(), entry);
                }
            } else if !known_same {
                table.marked_titles.remove(session);
            }
            if let Some(agent) = table.records.get_mut(&id) {
                agent.title_seen = !marked && known_same;
            }
        } else if !held {
            table.marked_titles.remove(session);
        }
        if !applied && !held {
            let own = |agent: &&mut Agent| agent.is_alive() && agent.session.as_ref() == Some(session);
            for agent in table.records.values_mut().filter(own) {
                agent.status.forget_title_work();
            }
        }
        let _ = table.apply_early_if_in_front(processes, &[], session, now);
    }

    /// Gives an unstable title a second chance with the group sampled after the read, when it carries the agent's mark.
    pub fn titled_after(
        &self,
        session: &SessionId,
        title: &str,
        front: u32,
        trying: TitleTry,
        now: Millis,
        title_at: Millis,
    ) -> bool {
        let (allow_unmarked, before) = match trying {
            TitleTry::First => (false, None),
            TitleTry::After { before } => (true, before),
        };
        let cached = self.cached(session);
        let view = CachedProcesses { inner: self.ports.processes.as_ref(), cached: &cached };
        let processes = &view as &dyn Processes;
        let marked = {
            let table = self.table();
            table.records.values().any(|agent| {
                agent.is_alive()
                    && agent.session.as_ref() == Some(session)
                    && title_has_own_mark(agent.kind, title)
                    && title_front_matches(processes, &table.last_processes, &table.last_groups, agent, front, title)
            })
        };
        if marked {
            self.titled_at(session, title, Some(front), None, now, title_at);
            return true;
        }
        if !allow_unmarked {
            return false;
        }
        let mut table = self.table();
        let owner = table
            .records
            .values()
            .filter(|agent| agent.is_alive() && agent.session.as_ref() == Some(session))
            .filter(|agent| {
                title_may_be_unmarked(agent.kind)
                    && !title_has_own_mark(agent.kind, title)
                    && (!looks_like_shell_title(agent.kind, title) || title_matches_folder(agent, title))
                    && title_front_matches(processes, &table.last_processes, &table.last_groups, agent, front, title)
                    && before.is_none_or(|before| {
                        !leader_readable(processes, before)
                            || title_front_matches(
                                processes,
                                &table.last_processes,
                                &table.last_groups,
                                agent,
                                before,
                                title,
                            )
                    })
            })
            .max_by_key(|agent| agent.started_at)
            .map(|agent| agent.id.clone());
        let Some(owner) = owner else { return false };
        *table.title_versions.entry(session.clone()).or_default() += 1;
        let Table { records, last_processes, last_groups, front_since, .. } = &mut *table;
        for agent in records.values_mut().filter(|agent| agent.session.as_ref() == Some(session)) {
            agent.title_owner = false;
            // A look that runs now leaves this to the title, and drops a title whose agent is not in front.
            let in_front = in_front_with_groups(processes, last_processes, last_groups, agent, front);
            if in_front && !agent.in_front {
                front_since.insert(agent.id.clone(), title_at);
            }
            agent.in_front = in_front;
        }
        table.held_titles.insert(session.clone(), HeldTitle { title: title.to_owned(), title_at, front, owner });
        true
    }

    /// A title whose foreground group changed while it was read names no agent and sets no status.
    pub fn titled_unknown(&self, session: &SessionId) {
        let mut table = self.table();
        *table.title_versions.entry(session.clone()).or_default() += 1;
        table.held_titles.remove(session);
        table.marked_titles.remove(session);
        for agent in table.records.values_mut().filter(|agent| agent.session.as_ref() == Some(session)) {
            agent.title_owner = false;
            agent.status.forget_title_work();
        }
    }

    /// Gives the title to the agent that was in front when it was written, after a scan finds a new agent.
    pub fn claim_title(&self, session: &SessionId, title: &str, title_at: Millis, title_front: Option<u32>) -> bool {
        let cached = self.cached(session);
        let view = CachedProcesses { inner: self.ports.processes.as_ref(), cached: &cached };
        let processes = &view as &dyn Processes;
        let mut table = self.table();
        if table.records.values().any(|agent| {
            agent.is_alive()
                && agent.session.as_ref() == Some(session)
                && (agent.title_applied_at > title_at || agent.title_owner && agent.title_applied_at == title_at)
        }) {
            return false;
        }
        let now = self.ports.clock.now();
        let known_marked = table.marked_titles.get(session).cloned();
        let claim = TitleClaim { title, title_at, front: title_front, fresh: false };
        let (chosen, mut changed) = self.choose_title_owner(&mut table, session, &claim, processes);
        let mut applied_id = chosen.clone();
        if let Some(agent) = chosen.as_ref().and_then(|id| table.records.get_mut(id)) {
            if agent.title_applied_at != title_at {
                if let Some(signal) = read_agent_title(agent, title) {
                    changed |= agent.status.apply(signal, Source::Title, now);
                }
                agent.title_applied_at = title_at;
            }
        } else if let Some(front) = title_front {
            let known = {
                let Table { records, last_processes, last_groups, front_since, .. } = &mut *table;
                records
                    .values_mut()
                    .filter(|agent| {
                        let start = agent.began_at.max(front_since.get(&agent.id).copied().unwrap_or(0));
                        let known_content =
                            known_marked.as_ref().is_some_and(|(id, text)| *id == agent.id && text == title.trim());
                        let folder_match =
                            agent_folders(agent).iter().any(|folder| folder_matches(title.trim(), folder));
                        agent.is_alive()
                            && agent.session.as_ref() == Some(session)
                            && agent.title_applied_at != title_at
                            && title_at >= start
                            && (title_at >= start.saturating_add(OWN_TITLE_DELAY) || known_content || folder_match)
                            && (title_may_be_unmarked(agent.kind)
                                || title_has_own_mark(agent.kind, title)
                                || known_content)
                            && (title_has_own_mark(agent.kind, title)
                                || known_content
                                || folder_match
                                || agent.in_front && !looks_like_shell_title(agent.kind, title))
                            && title_front_matches(processes, last_processes, last_groups, agent, front, title)
                    })
                    .max_by_key(|agent| agent.started_at)
                    .map(|agent| agent.id.clone())
            };
            if let Some(id) = known {
                for other in table.records.values_mut().filter(|agent| agent.session.as_ref() == Some(session)) {
                    let owner = other.id == id;
                    changed |= other.title_owner != owner;
                    other.title_owner = owner;
                }
                if let Some(agent) = table.records.get_mut(&id) {
                    if let Some(signal) = read_agent_title(agent, title) {
                        changed |= agent.status.apply(signal, Source::Title, now);
                    }
                    agent.title_applied_at = title_at;
                }
                applied_id = Some(id);
            }
        }
        if let Some(id) = applied_id {
            let marked = table.records.get(&id).is_some_and(|agent| title_has_own_mark(agent.kind, title));
            let known_same = known_marked.as_ref().is_some_and(|(owner, text)| *owner == id && text == title.trim());
            if marked {
                if let Some(entry) = table.records.get(&id).and_then(|agent| marked_title(agent, title)) {
                    table.marked_titles.insert(session.clone(), entry);
                }
            } else if !known_same {
                table.marked_titles.remove(session);
            }
            if let Some(agent) = table.records.get_mut(&id) {
                agent.title_seen = !marked && known_same;
            }
        }
        changed
    }

    /// The user pressed Escape or Ctrl-C in a terminal.
    pub fn interrupted(&self, session: &SessionId) {
        self.interrupted_key(session, false);
    }

    pub fn interrupted_key(&self, session: &SessionId, ctrl_c: bool) {
        let now = self.ports.clock.now();
        if let Some(agent) = self.table().in_session(session) {
            agent.status.interrupt_key(now, ctrl_c);
        }
    }

    /// Live process of the agent and its start time, or None when the recorded process or its child cannot be verified.
    pub fn live_process(&self, agent: &Agent) -> Option<(u32, Option<u64>)> {
        let processes = self.ports.processes.as_ref();
        let (root, root_since, body) = {
            let table = self.table();
            let known = table.records.get(&agent.id)?;
            if !known.is_alive() {
                return None;
            }
            let root = known.pid?;
            (root, known.pid_since, table.itself.get(&root).copied())
        };
        if root_since.is_some_and(|since| processes.started(root) != Some(since)) {
            return None;
        }
        match body {
            Some(body) => {
                if !body.is_there(processes) {
                    return None;
                }
                let started = processes.started(body.pid)?;
                if body.started.is_some_and(|since| since != started) {
                    return None;
                }
                Some((body.pid, Some(started)))
            }
            None => {
                let started = processes.started(root)?;
                Some((root, Some(started)))
            }
        }
    }

    /// Current folder of the agent's live process, or None when its process or folder cannot be read.
    pub fn live_cwd(&self, agent: &Agent) -> Option<PathBuf> {
        let (pid, _) = self.live_process(agent)?;
        self.ports.processes.cwd(pid)
    }

    /// Is this agent in front in a terminal whose foreground group is `front`? Not when it was suspended or has started
    /// something that took over the terminal.
    pub fn is_in_front(&self, agent: &Agent, front: Option<u32>) -> bool {
        let processes = &self.ports.processes;
        let is_same = |pid: &u32| !self.is_reused(*pid) && front.is_some() && processes.group_of(*pid) == front;
        agent.pid.as_ref().is_some_and(is_same)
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
        table.title_versions.remove(session);
        table.held_titles.remove(session);
        table.marked_titles.remove(session);
        lock(&self.terminals).remove(session);
        let (mut changes, mut lost) = (Vec::new(), Vec::new());
        table.records.retain(|id, agent| {
            let theirs = agent.session.as_ref() == Some(session);
            changes.extend(theirs.then(|| Change::Delete { kind: AGENT, id: id.to_string() }));
            if theirs && agent.cut_off && agent.pid.is_some() && agent.conversation.is_some() {
                lost.push(agent.clone());
            }
            !theirs
        });
        table.lost.extend(lost);
        let too_many = table.lost.len().saturating_sub(MOST_LOST);
        table.lost.drain(..too_many);
        table.prune();
        self.save(changes);
    }

    /// The agent that was running in a terminal when the daemon went away.
    pub fn cut_off_in(&self, session: &SessionId) -> Option<Agent> {
        let table = self.table();
        cut_off_in(table.records.values(), session).cloned()
    }

    /// An agent of this terminal that still runs, although the daemon that had the terminal is gone. A program may ignore
    /// that its terminal hangs up, and one that saves its work takes a moment to end, for which this waits.
    pub fn outlived_in(&self, session: &SessionId) -> Option<(AgentKind, u32)> {
        self.outlived(|agent| agent.session.as_ref() == Some(session))
    }

    /// The same for the agent that holds a conversation, also when its terminal is closed since.
    pub fn outlived_with(&self, kind: AgentKind, conversation: &str) -> Option<(AgentKind, u32)> {
        self.outlived(|agent| agent.kind == kind && agent.conversation.as_deref() == Some(conversation))
    }

    fn outlived(&self, is_meant: impl Fn(&Agent) -> bool) -> Option<(AgentKind, u32)> {
        let cut_off: Vec<_> = {
            let table = self.table();
            let own = table.records.values().chain(&table.lost).filter(|agent| agent.cut_off && is_meant(agent));
            own.filter_map(|agent| Some((agent.kind, agent.pid?, agent.pid_since))).collect()
        };
        let left = || {
            let processes = self.ports.processes.list().ok();
            let is_left = |(kind, pid, since): &(AgentKind, u32, Option<u64>)| {
                // The number may belong to another program by now.
                let started = self.ports.processes.started(*pid);
                let is_same = started.is_some() && since.is_none_or(|since| Some(since) == started);
                let is_kind = |all: &Vec<Process>| {
                    all.iter().any(|one| one.pid == *pid && recognize(&one.arguments) == Some(*kind))
                };
                is_same && processes.as_ref().is_none_or(is_kind)
            };
            cut_off.iter().find(|agent| is_left(agent)).map(|(kind, pid, _)| (*kind, *pid))
        };
        for _ in 0..LOOKS_FOR_ITS_END {
            left()?;
            self.ports.clock.wait(BETWEEN_LOOKS);
        }
        left()
    }

    /// Whether the last process look could read the processes.
    pub fn verified(&self) -> bool {
        !self.table().unverified
    }

    /// Living agents of a workspace, wherever they are now.
    pub fn living_in(&self, workspace: &WorkspaceId) -> Known<Vec<Agent>> {
        let table = self.table();
        if table.unverified {
            return Known::Unknown;
        }
        Known::Yes(table.alive().filter(|agent| agent.workspace.as_ref() == Some(workspace)).cloned().collect())
    }

    pub fn limits(&self) -> Vec<Limits> {
        self.table().limits.values().cloned().collect()
    }

    /// The agents whose limits could not be read when they were asked last.
    pub fn untold(&self) -> Vec<Untold> {
        self.table().untold.iter().map(|(kind, why)| Untold { kind: *kind, why: why.clone() }).collect()
    }

    pub fn not_told(&self, kind: AgentKind, why: String) {
        let before = self.table().untold.insert(kind, why.clone());
        if before.as_ref() != Some(&why) {
            self.changes.announce();
        }
    }

    /// The kinds that run now.
    pub fn running(&self) -> BTreeSet<AgentKind> {
        self.table().alive().map(|agent| agent.kind).collect()
    }

    /// What an agent has answered.
    pub fn answered(&self, limits: Limits) {
        self.learn(limits, Limits::replace);
    }

    fn learn(&self, new: Limits, combine: impl FnOnce(&mut Limits, Limits) -> bool) {
        let mut table = self.table();
        let was_untold = table.untold.remove(&new.kind).is_some();
        let changed = match table.limits.get_mut(&new.kind) {
            Some(known) => combine(known, new.clone()),
            None => table.limits.insert(new.kind, new.clone()).is_none(),
        };
        let update = table.limits.get(&new.kind).filter(|_| changed).and_then(|l| put(LIMITS, l.kind.id(), l));
        self.save(update);
        drop(table);
        if changed || was_untold {
            self.changes.announce();
        }
    }

    pub fn status_line(&self, status: &Value) {
        if let Some(limits) = Limits::from_claude_status(status, self.ports.clock.now()) {
            self.learn(limits, Limits::merge);
        }
    }

    pub fn now(&self) -> Millis {
        self.ports.clock.now()
    }
}
