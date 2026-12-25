//! Checkpoints at the turns of agents, and going back to one.

use kw_core::agent::{Activity, Agent, Status};
use kw_core::checkpoint::{Glance, History};
use kw_core::evidence::Stage;
use kw_core::id::WorkspaceId;
use kw_core::project::{Millis, ProjectKind, Workspace};

use super::Engine;
use crate::api::{Caller, Failure, FailureKind};
use crate::rewinds::{Changes, Rewound};

impl Engine {
    /// Keeps the files of worktrees in which an agent has begun or ended a turn. `since` is when the daemon has started:
    /// what began before that is not known.
    pub fn follow_turns(&self, since: Millis) {
        let view = self.view();
        self.rewinds.keep_only(&view.workspaces.iter().map(|w| w.id.clone()).collect());
        let agents = self.sessions.agents().all();
        // The turn of one that has ended is over, whatever it did last.
        let glance = |agent: &Agent| {
            let Status { activity, since, .. } = agent.status;
            let is_cut = matches!(activity, Activity::Working | Activity::NeedsYou(_));
            let ended = agent.ended_at.filter(|_| is_cut);
            (
                agent.id.clone(),
                ended.map_or(Glance { activity, since }, |since| Glance { activity: Activity::Idle, since }),
            )
        };
        let is_new = |id: &_| agents.iter().any(|agent| agent.id == *id && agent.started_at >= since);
        let mut done = Vec::new();
        for (id, moment) in self.rewinds.notice(agents.iter().map(glance).collect(), is_new) {
            let agent = agents.iter().find(|agent| agent.id == id);
            let there =
                agent.and_then(|agent| view.workspaces.iter().find(|w| Some(&w.id) == agent.workspace.as_ref()));
            let is_git = |w: &&Workspace| {
                let mut projects = view.projects.iter();
                w.present && projects.any(|project| project.id == w.project && project.kind == ProjectKind::Git)
            };
            let Some(workspace) = there.filter(is_git) else { continue };
            // One checkpoint is enough for several agents in the same moment.
            if !done.contains(&(&workspace.id, moment)) {
                done.push((&workspace.id, moment));
                let now = self.sessions.agents().now();
                let kind = agent.map(|agent| agent.kind);
                let lines = self.rewinds.save(&workspace.id, &workspace.path, moment, kind, now);
                // Some worktrees cannot be kept, such as sparse ones, and the list of checkpoints says so.
                if let (Some(agent), Ok(Some(lines @ 1..))) = (agent, lines) {
                    self.note_turn(agent, workspace, lines);
                }
            }
        }
    }

    pub(super) fn keep_turns(&self, caller: &Caller, is_on: bool) -> Result<(), Failure> {
        self.check_user(caller, "keep or delete checkpoints")?;
        self.rewinds.turn(is_on)
    }

    pub(super) fn show_turns(&self, id: &WorkspaceId) -> Result<History, Failure> {
        self.workspace(id).map(|workspace| self.rewinds.shown(&workspace.id))
    }

    pub(super) fn preview_rewind(&self, id: &WorkspaceId, to: u32) -> Result<Changes, Failure> {
        let workspace = self.workspace(id)?;
        self.rewinds.preview(id, &workspace.path, to)
    }

    pub(super) fn rewind(&self, caller: &Caller, id: &WorkspaceId, to: u32, is_sure: bool) -> Result<Rewound, Failure> {
        self.check_user(caller, "go back")?;
        let workspace = self.workspace(id)?;
        let busy = |what: &str| Failure::new(FailureKind::Conflict, format!("{what} in this worktree; stop it first"));
        let agents = self.sessions.agents().all();
        let own = || agents.iter().filter(|agent| agent.is_alive() && agent.workspace.as_ref() == Some(id));
        if let Some(agent) =
            own().find(|agent| matches!(agent.status.activity, Activity::Working | Activity::NeedsYou(_)))
        {
            return Err(busy(&format!("{} works", agent.kind.label())));
        }
        if let Some(agent) = own().find(|agent| agent.status.activity == Activity::Unknown).filter(|_| !is_sure) {
            let message = format!("nobody can tell whether {} is at work in this worktree", agent.kind.label());
            return Err(Failure::new(FailureKind::Blocked, message));
        }
        if matches!(self.checks.card(id).stage, Some(Stage::Checking | Stage::Swapping)) {
            return Err(busy("a check runs"));
        }
        let result = self.rewinds.go_back(id, &workspace.path, to, self.sessions.agents().now());
        self.changes.announce();
        result
    }
}
