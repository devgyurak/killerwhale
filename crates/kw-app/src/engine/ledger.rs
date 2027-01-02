//! Reads what agents have used, and notes how their work went.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use kw_core::agent::Agent;
use kw_core::id::{AgentId, ProjectId};
use kw_core::ledger::{Meter, Report, Stint};
use kw_core::orchestration::Address;
use kw_core::project::Workspace;
use kw_core::story::{Member, Place as Stop, Story};

use super::Engine;
use crate::api::{Caller, Failure, FailureKind};
use crate::ledger::Place;

struct Read {
    has_more: bool,
    /// Every conversation was there.
    is_whole: bool,
}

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
        let place =
            |agent: &Agent| view.workspaces.iter().find(|w| Some(&w.id) == agent.workspace.as_ref()).map(Place::of);
        let all = agents.all().into_iter().map(|agent| (agent.clone(), place(&agent))).collect();
        for (agent, place) in self.ledger.due(all, agents.now()) {
            // What could not be saved is tried again the next time.
            let Ok(read) = self.read_costs(&agent, &place) else { continue };
            is_new |= read.has_more;
            if read.is_whole {
                self.ledger.was_read(&agent.id, agents.now());
            } else {
                self.ledger.was_missing(&agent.id, agents.now());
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

    fn read_costs(&self, agent: &Agent, place: &Place) -> Result<Read, Failure> {
        let board = self.teams.board();
        let own = board.workers().filter(|worker| Some(&worker.session) == agent.session.as_ref());
        let stints: Vec<_> = own
            .map(|worker| Stint { task: worker.task.clone(), from: worker.started_at, until: worker.ended_at })
            .collect();
        let mut read = Read { has_more: false, is_whole: true };
        for conversation in self.ledger.conversations(agent) {
            let share = self.ledger.share(agent, &conversation);
            // Taken before it is read, so that nothing that is written meanwhile is missed.
            let Some(state) = self.programs.transcript_state(agent.kind, &conversation) else {
                read.is_whole = false;
                continue;
            };
            let mut seen = DefaultHasher::new();
            (state, &share, &stints).hash(&mut seen);
            let seen = seen.finish();
            if self.ledger.has_seen(&agent.id, &conversation, seen) {
                continue;
            }
            let mut meter = Meter::new(share);
            // What could be read counts. An error in the middle is as good as an agent that has not finished writing.
            let _ = self.programs.transcript(agent.kind, &conversation, true, &mut |record| meter.add(record));
            read.has_more |= self.ledger.note(agent, place, meter.talk(&conversation, &stints, seen))?;
        }
        Ok(read)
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

    /// An agent that nobody has found yet is not taken for the user, so agents are looked for when somebody asks from a
    /// terminal. The window asks again and again while somebody watches, and is in none.
    pub(super) fn read_subagent(
        &self,
        caller: &Caller,
        member: &Member,
        from: Option<Stop>,
        asks_end: bool,
    ) -> Result<Story, Failure> {
        let is_user = || self.speaker(caller) == Address::User;
        if is_user() && caller.session.is_some() {
            self.find_agents();
        }
        if !is_user() {
            return Err(Failure::new(FailureKind::Conflict, "only the user can see what a subagent does"));
        }
        self.programs.story(member, from, asks_end).map_err(|why| Failure::new(FailureKind::Unavailable, why))
    }

    pub(super) fn show_ledger(&self, project: Option<&ProjectId>) -> Report {
        self.ledger.report(project)
    }
}
