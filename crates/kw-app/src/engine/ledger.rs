//! Reads what agents have used, and notes how their work went.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use kw_core::agent::Agent;
use kw_core::id::{AgentId, ProjectId};
use kw_core::ledger::{Meter, Report, Stint};
use kw_core::project::Workspace;

use super::Engine;
use crate::api::Failure;
use crate::ledger::Place;

impl Engine {
    /// Reads the conversations of agents whose turns are over.
    pub fn follow_costs(&self) {
        let view = self.view();
        self.ledger.keep_only(&view.projects.iter().map(|project| project.id.clone()).collect::<HashSet<_>>());
        let agents = self.sessions.agents();
        for (agent, conversation) in agents.take_left() {
            self.ledger.left(agent, conversation);
        }
        let mut is_new = false;
        for agent in self.ledger.due(agents.all(), agents.now()) {
            let workspace = view.workspaces.iter().find(|w| Some(&w.id) == agent.workspace.as_ref());
            // A worktree can go before the last words of its agent were read.
            let place = workspace.map(Place::of).or_else(|| self.ledger.place(&agent.id));
            let result = place.map_or(Ok(false), |place| self.read_costs(&agent, &place));
            // What could not be saved is tried again the next time.
            if let Ok(has_more) = result {
                is_new |= has_more;
                self.ledger.was_read(&agent.id, agents.now());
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

    fn read_costs(&self, agent: &Agent, place: &Place) -> Result<bool, Failure> {
        let board = self.teams.board();
        let own = board.workers().filter(|worker| Some(&worker.session) == agent.session.as_ref());
        let stints: Vec<_> = own
            .map(|worker| Stint { task: worker.task.clone(), from: worker.started_at, until: worker.ended_at })
            .collect();
        let mut is_new = false;
        for conversation in self.ledger.conversations(agent) {
            let share = self.ledger.share(agent, &conversation);
            // Taken before it is read, so that nothing that is written meanwhile is missed.
            let Some(state) = self.programs.transcript_state(agent.kind, &conversation) else { continue };
            let mut seen = DefaultHasher::new();
            (state, &share, &stints).hash(&mut seen);
            let seen = seen.finish();
            if self.ledger.has_seen(&agent.id, &conversation, seen) {
                continue;
            }
            let mut meter = Meter::new(share);
            // What could be read counts. An error in the middle is as good as an agent that has not finished writing.
            let _ = self.programs.transcript(agent.kind, &conversation, true, &mut |record| meter.add(record));
            is_new |= self.ledger.note(agent, place, meter.talk(&conversation, &stints, seen))?;
        }
        Ok(is_new)
    }

    pub(super) fn note_turn(&self, agent: &Agent, workspace: &Workspace, lines: u32) {
        let at = agent.ended_at.unwrap_or(agent.status.since).min(self.sessions.agents().now());
        // A checkpoint keeps files without the filters of git, so its tree is not the one a check has. Without a tree, no
        // check is about this turn.
        let taken = self.checks.bench(&workspace.path).ok().and_then(|bench| bench.take(&workspace.path).ok());
        let tree = taken.map(|taken| taken.tree);
        // Only the statistics miss it.
        let _ = self.ledger.change(agent, &Place::of(workspace), |entry| entry.course.turned(lines, tree, at));
    }

    /// The user has sent remarks about changes to an agent.
    pub(super) fn note_review(&self, id: &AgentId) {
        let Ok(agent) = self.sessions.agents().get(id) else { return };
        let view = self.view();
        if let Some(workspace) = view.workspaces.iter().find(|w| Some(&w.id) == agent.workspace.as_ref()) {
            let now = self.sessions.agents().now();
            // The remarks have arrived, and only the statistics do not know it.
            let _ = self.ledger.change(&agent, &Place::of(workspace), |entry| entry.course.review(now));
        }
    }

    pub(super) fn show_ledger(&self, project: Option<&ProjectId>) -> Report {
        self.ledger.report(project)
    }
}
