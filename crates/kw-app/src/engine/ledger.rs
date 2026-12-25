//! Reads what agents have used, and notes how their work went.

use std::collections::HashSet;

use kw_core::agent::Agent;
use kw_core::id::{AgentId, ProjectId};
use kw_core::ledger::{Meter, Report, Stint};
use kw_core::project::Workspace;
use kw_core::transcript::Record;

use super::Engine;
use crate::api::Failure;

impl Engine {
    /// Reads the conversations of agents whose turns are over.
    pub fn follow_costs(&self) {
        let view = self.view();
        self.ledger.keep_only(&view.projects.iter().map(|project| project.id.clone()).collect::<HashSet<_>>());
        let agents = self.sessions.agents();
        let mut is_new = false;
        for agent in self.ledger.due(agents.all(), agents.now()) {
            let workspace = view.workspaces.iter().find(|w| Some(&w.id) == agent.workspace.as_ref());
            if let Some(workspace) = workspace {
                // It is read again after the next turn.
                is_new |= self.read_costs(&agent, workspace).unwrap_or_default();
            }
        }
        self.note_checks();
        if is_new {
            self.changes.announce();
        }
    }

    /// Whether the first try of an agent has passed.
    pub(super) fn note_checks(&self) {
        // What cannot be saved now is looked at the next time, because the check stays.
        let _ = self.ledger.checked(&self.checks.finished());
    }

    fn read_costs(&self, agent: &Agent, workspace: &Workspace) -> Result<bool, Failure> {
        let Some(conversation) = &agent.conversation else { return Ok(false) };
        let now = self.sessions.agents().now();
        let mut meter = Meter::new(agent.started_at, agent.ended_at);
        // What could be read counts. An error in the middle is as good as an agent that has not finished writing.
        let _ = self.programs.transcript(agent.kind, conversation, true, &mut |record| {
            if let Record::Spent(spend) = record {
                meter.add(spend);
            }
        });
        let board = self.teams.board();
        let own = board.workers().filter(|worker| Some(&worker.session) == agent.session.as_ref());
        let stints: Vec<_> = own
            .map(|worker| Stint { task: worker.task.clone(), from: worker.started_at, until: worker.ended_at })
            .collect();
        self.ledger.read(agent, workspace, conversation, meter.parts(conversation, &stints), now)
    }

    pub(super) fn note_turn(&self, agent: &Agent, workspace: &Workspace, lines: u32) {
        let at = agent.ended_at.unwrap_or(agent.status.since).min(self.sessions.agents().now());
        // Only the statistics miss it.
        let _ = self.ledger.change(agent, workspace, |entry| entry.course.turned(lines, at));
    }

    /// The user has sent remarks about changes to an agent.
    pub(super) fn note_review(&self, id: &AgentId) {
        let Ok(agent) = self.sessions.agents().get(id) else { return };
        let view = self.view();
        if let Some(workspace) = view.workspaces.iter().find(|w| Some(&w.id) == agent.workspace.as_ref()) {
            let now = self.sessions.agents().now();
            // The remarks have arrived, and only the statistics do not know it.
            let _ = self.ledger.change(&agent, workspace, |entry| entry.course.review(now));
        }
    }

    pub(super) fn show_ledger(&self, project: Option<&ProjectId>) -> Report {
        self.ledger.report(project)
    }
}
