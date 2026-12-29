//! Which worktrees would conflict, and who hears of it.

use std::collections::BTreeSet;
use std::time::Instant;

use kw_core::agent::{Activity, Agent};
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::project::{Project, ProjectKind};
use kw_core::radar::{Findings, Listener, RadarMode, tidings};

use super::Engine;
use crate::api::{Failure, FailureKind};
use crate::engine::View;
use crate::prompts::Manner;
use crate::radar::{Field, Side};

impl Engine {
    /// A project with the worktrees that can be merged in it, as git lists them now: nobody else may have asked since
    /// somebody made one.
    pub(super) fn field(&self, id: &ProjectId) -> Result<Field, Failure> {
        let find = |view: &View| view.projects.iter().find(|project| project.id == *id).cloned();
        let project = find(&self.view());
        let project = project.ok_or_else(|| Failure::new(FailureKind::NotFound, format!("no such project: {id}")))?;
        if project.kind != ProjectKind::Git {
            let message = format!("{} is a folder without source control", project.name);
            return Err(Failure::new(FailureKind::Invalid, message));
        }
        let listed = self.follow_worktrees_of(&project).inspect_err(|_| {
            // The next one who asks must not hear that nothing has changed.
            self.stamps().remove(id);
        });
        let view = self.view();
        let project = find(&view).unwrap_or(project);
        let agents = self.sessions.agents().all();
        let is_busy = |id: &WorkspaceId| {
            let own = agents.iter().filter(|agent| agent.is_alive() && agent.workspace.as_ref() == Some(id));
            // One that tells nothing may be at work.
            let is_at_work = |activity| {
                matches!(activity, Activity::Working | Activity::Background | Activity::NeedsYou(_) | Activity::Unknown)
            };
            own.into_iter().any(|agent| is_at_work(agent.status.activity) || agent.status.might_have_background())
        };
        let own = view.workspaces.iter().filter(|w| w.project == *id);
        let sides = own.map(|w| Side {
            workspace: w.id.clone(),
            path: w.path.clone(),
            is_there: w.present,
            is_busy: is_busy(&w.id),
            created_at: w.created_at,
        });
        let base = listed.and_then(|()| Ok(self.git.default_base(&project.root)?));
        let field = Field {
            project: id.clone(),
            repo: project.root.clone(),
            base: base.as_ref().ok().cloned().unwrap_or_default(),
            sides: sides.collect(),
            passed: self.checks.passed(id),
        };
        match base {
            Ok(_) => Ok(field),
            Err(e) => {
                let before = self.radar.findings();
                self.radar.lose(&field, &e.message);
                if self.radar.findings() != before {
                    self.changes.announce();
                }
                Err(e)
            }
        }
    }

    pub(super) fn find_conflicts(&self, project: &ProjectId) -> Result<Findings, Failure> {
        let field = self.field(project)?;
        let agents = self.sessions.agents();
        // Those that rest hear of it only when they work again: a prompt would begin a turn nobody has asked for.
        let listeners = agents.all().into_iter().filter(|agent| agent.is_alive() && agent.session.is_some());
        let listeners = listeners.filter_map(|agent| Some(Listener { workspace: agent.workspace?, agent: agent.id }));
        let before = self.radar.findings();
        let looked = self.radar.look(&field, &listeners.collect::<Vec<_>>(), agents.now());
        if self.radar.findings() != before {
            self.changes.announce();
        }
        let (findings, news) = looked?;
        if self.radar.mode() == RadarMode::Tell {
            for news in news {
                let Ok(other) = self.workspace(&news.other) else { continue };
                let sent =
                    self.prompts.send(&self.sessions, &news.agent, &tidings(&news, &other.name), Manner::Working);
                // One that cannot be reached now is tried again at the next look. When the text is on the line without
                // having been submitted, another one would only make it longer.
                if sent.is_ok() || sent.is_err_and(|unsent| unsent.is_typed()) {
                    self.radar.told(&news, agents.now());
                }
            }
        }
        Ok(findings)
    }

    /// Looks for conflicts in a project somebody works in, when it is time.
    pub fn follow_conflicts(&self) {
        let view = self.view();
        if self.radar.keep(&view.projects.iter().map(|project| project.id.clone()).collect()) {
            self.changes.announce();
        }
        let agents = self.sessions.agents().all();
        let owner = |agent: &Agent| {
            view.workspaces.iter().find(|w| Some(&w.id) == agent.workspace.as_ref()).map(|w| w.project.clone())
        };
        let busy: BTreeSet<_> = agents.iter().filter(|agent| agent.is_alive()).filter_map(owner).collect();
        let is_followed = |project: &&Project| {
            project.kind == ProjectKind::Git && (self.changes.is_watched() || busy.contains(&project.id))
        };
        let followed = view.projects.iter().filter(is_followed).map(|project| project.id.clone()).collect();
        let started = Instant::now();
        if let Some(project) = self.radar.next(followed, started) {
            // Nothing is shown for a project that cannot be looked at, and it is tried again later.
            let _ = self.find_conflicts(&project);
            self.radar.looked(&project, started);
        }
    }
}
