//! Keeps what the work of agents has cost and how it went, also when their worktrees are gone.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::agent::Agent;
use kw_core::evidence::Evidence;
use kw_core::id::{AgentId, ProjectId, WorkspaceId};
use kw_core::ledger::{self, Course, Entry, MOST, Report, Share, Talk, TaskCost, WorktreeCost};
use kw_core::orchestration::Board;
use kw_core::project::{Millis, Workspace};

use crate::api::{Failure, FailureKind};
use crate::ports::{Change, Store};

const KIND: &str = "ledger";
/// Agents write down their last words a moment after they say that they have finished.
const SETTLED: Millis = 2000;
/// How often one is read that works on and on.
const AGAIN: Millis = 10 * 60 * 1000;

/// How long one is looked for again whose conversation is not there yet. The shell that knows where it may be can need a
/// second try.
const LATE: Millis = 2 * 60 * 1000;
const NEXT_TRY: Millis = 10 * 1000;

/// Where an agent works. The worktree may be gone by now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub project: ProjectId,
    pub workspace: WorkspaceId,
    pub name: String,
}

impl Place {
    pub fn of(workspace: &Workspace) -> Self {
        Self { project: workspace.project.clone(), workspace: workspace.id.clone(), name: workspace.name.clone() }
    }
}

struct Watched {
    agent: Agent,
    /// The last one that was known.
    place: Option<Place>,
    /// Since when nobody knows the agent any more.
    gone: Option<Millis>,
    /// When it was looked for in vain.
    tried: Option<Millis>,
}

impl Watched {
    fn turned(&self) -> Millis {
        self.agent.ended_at.unwrap_or(self.agent.status.since).max(self.agent.started_at)
    }
}

pub struct Ledger {
    store: Arc<dyn Store>,
    entries: Mutex<BTreeMap<AgentId, Entry>>,
    /// The agents as they were the last time, for the last words of those that go with their terminal.
    watched: Mutex<BTreeMap<AgentId, Watched>>,
    /// Until when the conversations of each were read.
    reads: Mutex<BTreeMap<AgentId, Millis>>,
    /// Conversations that agents have left since they were read.
    left: Mutex<BTreeMap<AgentId, Vec<String>>>,
    /// What conversations were like in which an agent had nothing of its own.
    empty: Mutex<HashMap<(AgentId, String), u64>>,
}

fn unsaved(e: impl ToString) -> Failure {
    Failure::new(FailureKind::Unavailable, format!("cannot save what agents have used: {}", e.to_string()))
}

impl Ledger {
    pub fn open(store: Arc<dyn Store>) -> Self {
        // Those that cannot be read are only missing in the sums.
        let entries = store.load(KIND).unwrap_or_default();
        let entries = entries.iter().filter_map(|(_, json)| serde_json::from_str::<Entry>(json).ok());
        let entries = entries.map(|entry| (entry.agent.clone(), entry)).collect();
        Self {
            store,
            entries: Mutex::new(entries),
            watched: Mutex::default(),
            reads: Mutex::default(),
            left: Mutex::default(),
            empty: Mutex::default(),
        }
    }

    fn entries(&self) -> MutexGuard<'_, BTreeMap<AgentId, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Those whose conversations have to be read now. One that has gone since the last time counts as ended.
    pub fn due(&self, agents: Vec<(Agent, Option<Place>)>, now: Millis) -> Vec<(Agent, Place)> {
        let mut watched = self.watched();
        let mut before = std::mem::take(&mut *watched);
        for (agent, place) in agents {
            let (known, tried) = before.remove(&agent.id).map(|old| (old.place, old.tried)).unwrap_or_default();
            // A worktree can go before the last words of its agent were read.
            let place = place.or(known).or_else(|| self.place(&agent.id));
            watched.insert(agent.id.clone(), Watched { agent, place, gone: None, tried });
        }
        for (id, mut old) in before {
            let gone = *old.gone.get_or_insert(now);
            old.agent.ended_at.get_or_insert(gone);
            if now.saturating_sub(gone) < LATE {
                watched.insert(id, old);
            }
        }
        self.all_left().retain(|id, _| watched.contains_key(id));
        let mut reads = self.reads.lock().unwrap_or_else(PoisonError::into_inner);
        reads.retain(|id, _| watched.contains_key(id));
        self.empty().retain(|(id, _), _| watched.contains_key(id));
        let is_due = |one: &&Watched| {
            let read = reads.get(&one.agent.id).copied().unwrap_or_default();
            let settled = one.turned().saturating_add(SETTLED);
            let is_long = one.agent.is_alive() && now.saturating_sub(read.max(one.agent.started_at)) >= AGAIN;
            one.tried.is_none_or(|tried| now.saturating_sub(tried) >= NEXT_TRY)
                && (one.gone.is_some() || (read < settled && now >= settled) || is_long)
        };
        let due = watched.values().filter(is_due).filter(|one| one.agent.conversation.is_some());
        due.filter_map(|one| Some((one.agent.clone(), one.place.clone()?))).collect()
    }

    /// Changes what is known about an agent, and saves it. Tells whether anything is different.
    pub fn change(&self, agent: &Agent, place: &Place, change: impl FnOnce(&mut Entry)) -> Result<bool, Failure> {
        let mut entries = self.entries();
        let known = entries.get(&agent.id).cloned();
        let mut entry = known.clone().unwrap_or_else(|| Entry {
            agent: agent.id.clone(),
            kind: agent.kind,
            project: place.project.clone(),
            workspace: place.workspace.clone(),
            name: place.name.clone(),
            began: agent.started_at,
            talks: Vec::new(),
            course: Course::default(),
        });
        entry.name.clone_from(&place.name);
        change(&mut entry);
        if known.as_ref() == Some(&entry) {
            return Ok(false);
        }
        self.save(&mut entries, entry)?;
        Ok(true)
    }

    fn save(&self, entries: &mut BTreeMap<AgentId, Entry>, entry: Entry) -> Result<(), Failure> {
        let json = serde_json::to_string(&entry).map_err(unsaved)?;
        let mut changes = vec![Change::Put { kind: KIND, id: entry.agent.to_string(), json }];
        let is_full = entries.len() >= MOST && !entries.contains_key(&entry.agent);
        let oldest = entries.values().filter(|_| is_full).min_by_key(|entry| entry.began).map(|old| old.agent.clone());
        changes.extend(oldest.iter().map(|id| Change::Delete { kind: KIND, id: id.to_string() }));
        self.store.commit(&changes).map_err(unsaved)?;
        if let Some(oldest) = oldest {
            entries.remove(&oldest);
        }
        entries.insert(entry.agent.clone(), entry);
        Ok(())
    }

    /// Notes that an agent does not have to be read again before it does something.
    pub fn was_read(&self, id: &AgentId, now: Millis) {
        self.reads.lock().unwrap_or_else(PoisonError::into_inner).insert(id.clone(), now);
        self.all_left().remove(id);
        let mut watched = self.watched();
        if watched.get(id).is_some_and(|one| one.gone.is_some()) {
            watched.remove(id);
        } else if let Some(one) = watched.get_mut(id) {
            one.tried = None;
        }
    }

    /// A conversation of the agent was not there. It may only be late.
    pub fn was_missing(&self, id: &AgentId, now: Millis) {
        let mut watched = self.watched();
        let Some(one) = watched.get_mut(id) else { return };
        one.tried = Some(now);
        let is_late = now.saturating_sub(one.turned()) < LATE;
        drop(watched);
        if !is_late {
            self.was_read(id, now);
        }
    }

    fn watched(&self) -> MutexGuard<'_, BTreeMap<AgentId, Watched>> {
        self.watched.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An agent goes on in another conversation than this one, which has to be read once more.
    pub fn left(&self, agent: AgentId, conversation: String) {
        self.all_left().entry(agent).or_default().push(conversation);
    }

    fn all_left(&self) -> MutexGuard<'_, BTreeMap<AgentId, Vec<String>>> {
        self.left.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn empty(&self) -> MutexGuard<'_, HashMap<(AgentId, String), u64>> {
        self.empty.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The conversations to read for an agent, the one it is in as the last one. A copy comes after what it is made from.
    pub fn conversations(&self, agent: &Agent) -> Vec<String> {
        let last = self.entries().get(&agent.id).and_then(|entry| Some(entry.talks.last()?.conversation.clone()));
        let left = self.all_left().get(&agent.id).cloned().unwrap_or_default();
        let mut known = HashSet::new();
        let before = last.into_iter().chain(left).filter(|own| Some(own) != agent.conversation.as_ref());
        before.filter(|own| known.insert(own.clone())).chain(agent.conversation.clone()).collect()
    }

    /// Which part of a conversation is this agent's own.
    pub fn share(&self, agent: &Agent, conversation: &str) -> Share {
        ledger::share_of(self.entries().values(), &agent.id, agent.started_at, agent.ended_at, conversation)
    }

    pub fn has_seen(&self, agent: &AgentId, conversation: &str, seen: u64) -> bool {
        let is_empty = self.empty().get(&(agent.clone(), conversation.to_owned())) == Some(&seen);
        let entries = self.entries();
        is_empty || entries.get(agent).and_then(|entry| entry.talk(conversation)).is_some_and(|talk| talk.seen == seen)
    }

    /// The worktree an agent was in when something was noted for the last time.
    pub fn place(&self, agent: &AgentId) -> Option<Place> {
        let entry = self.entries().get(agent).cloned()?;
        Some(Place { project: entry.project, workspace: entry.workspace, name: entry.name })
    }

    pub fn note(&self, agent: &Agent, place: &Place, talk: Talk) -> Result<bool, Failure> {
        if talk.parts.is_empty() && self.entries().get(&agent.id).is_none_or(|entry| entry.talks.is_empty()) {
            self.empty().insert((agent.id.clone(), talk.conversation), talk.seen);
            return Ok(false);
        }
        self.change(agent, place, |entry| entry.set_talk(talk))
    }

    /// Takes note of finished checks.
    pub fn checked(&self, evidence: &[Evidence]) -> Result<(), Failure> {
        let mut entries = self.entries();
        for evidence in evidence {
            let Some((agent, passed)) = ledger::first_try(entries.values(), evidence) else { continue };
            let Some(mut entry) = entries.get(&agent).cloned() else { continue };
            entry.course.check = Some(passed);
            self.save(&mut entries, entry)?;
        }
        Ok(())
    }

    /// Drops what is known about projects that are gone.
    pub fn keep_only(&self, projects: &HashSet<ProjectId>) {
        let mut entries = self.entries();
        let gone: Vec<_> = entries
            .values()
            .filter(|entry| !projects.contains(&entry.project))
            .map(|entry| entry.agent.clone())
            .collect();
        let changes: Vec<_> = gone.iter().map(|id| Change::Delete { kind: KIND, id: id.to_string() }).collect();
        // Tried again the next time.
        if !gone.is_empty() && self.store.commit(&changes).is_ok() {
            entries.retain(|id, _| !gone.contains(id));
        }
    }

    pub fn worktrees(&self, there: &HashSet<WorkspaceId>) -> Vec<WorktreeCost> {
        ledger::worktree_costs(self.entries().values().filter(|entry| there.contains(&entry.workspace)))
    }

    /// Of the runs that are still there.
    pub fn tasks(&self, board: &Board) -> Vec<TaskCost> {
        let costs = ledger::task_costs(self.entries().values());
        costs.into_iter().filter(|cost| board.task(&cost.task).is_ok()).collect()
    }

    pub fn report(&self, project: Option<&ProjectId>) -> Report {
        let entries = self.entries();
        let own = || entries.values().filter(|entry| project.is_none_or(|project| entry.project == *project));
        Report {
            worktrees: ledger::worktree_costs(own()),
            tasks: ledger::task_costs(own()),
            scores: ledger::scores(own()),
        }
    }
}
