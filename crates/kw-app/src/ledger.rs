//! Keeps what the work of agents has cost and how it went, also when their worktrees are gone.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::agent::Agent;
use kw_core::evidence::Evidence;
use kw_core::id::{AgentId, ProjectId, WorkspaceId};
use kw_core::ledger::{self, Course, Entry, MOST, Part, Report, TaskCost, WorktreeCost};
use kw_core::orchestration::Board;
use kw_core::project::{Millis, Workspace};

use crate::api::{Failure, FailureKind};
use crate::ports::{Change, Store};

const KIND: &str = "ledger";
/// Agents write down their last words a moment after they say that they have finished.
const SETTLED: Millis = 2000;
/// How often one is read that works on and on.
const AGAIN: Millis = 10 * 60 * 1000;

pub struct Ledger {
    store: Arc<dyn Store>,
    entries: Mutex<BTreeMap<AgentId, Entry>>,
    /// The agents as they were the last time, for the last words of those that go with their terminal.
    watched: Mutex<BTreeMap<AgentId, Agent>>,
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
        Self { store, entries: Mutex::new(entries), watched: Mutex::default() }
    }

    fn entries(&self) -> MutexGuard<'_, BTreeMap<AgentId, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Those whose conversations have to be read now. One that has gone since the last time counts as ended.
    pub fn due(&self, agents: Vec<Agent>, now: Millis) -> Vec<Agent> {
        let agents: BTreeMap<_, _> = agents.into_iter().map(|agent| (agent.id.clone(), agent)).collect();
        let mut watched = self.watched.lock().unwrap_or_else(PoisonError::into_inner);
        let before = std::mem::replace(&mut *watched, agents);
        let gone = before.into_values().filter(|agent| !watched.contains_key(&agent.id));
        let gone = gone.map(|agent| Agent { ended_at: agent.ended_at.or(Some(now)), ..agent });
        let entries = self.entries();
        let is_due = |agent: &Agent| {
            let read = entries.get(&agent.id).map_or(0, |entry| entry.read);
            let turned = agent.ended_at.unwrap_or(agent.status.since).max(agent.started_at);
            let is_new = read < turned.saturating_add(SETTLED);
            (is_new && now >= turned.saturating_add(SETTLED))
                || (agent.is_alive() && now.saturating_sub(read.max(agent.started_at)) >= AGAIN)
        };
        let due: Vec<_> = watched.values().filter(|agent| is_due(agent)).cloned().collect();
        gone.chain(due).filter(|agent| agent.workspace.is_some() && agent.conversation.is_some()).collect()
    }

    /// Changes what is known about an agent, and saves it. Tells whether anything is different.
    pub fn change(
        &self,
        agent: &Agent,
        workspace: &Workspace,
        change: impl FnOnce(&mut Entry),
    ) -> Result<bool, Failure> {
        let mut entries = self.entries();
        let known = entries.get(&agent.id).cloned();
        let mut entry = known.clone().unwrap_or_else(|| Entry {
            agent: agent.id.clone(),
            kind: agent.kind,
            project: workspace.project.clone(),
            workspace: workspace.id.clone(),
            name: workspace.name.clone(),
            began: agent.started_at,
            read: 0,
            parts: Vec::new(),
            course: Course::default(),
        });
        entry.name.clone_from(&workspace.name);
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

    pub fn read(
        &self,
        agent: &Agent,
        workspace: &Workspace,
        conversation: &str,
        parts: Vec<Part>,
        now: Millis,
    ) -> Result<bool, Failure> {
        self.change(agent, workspace, |entry| {
            entry.read = now;
            // Somebody may have deleted the conversation, and that does not make it free.
            if !parts.is_empty() {
                entry.set_parts(conversation, parts);
            }
        })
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
