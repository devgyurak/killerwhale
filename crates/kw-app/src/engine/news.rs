//! What has happened while the user did not look.

use kw_core::absence::{Event, LookedAt, Now};
use kw_core::agent::{Activity, Agent};
use kw_core::forge::Forge;
use kw_core::project::Workspace;
use kw_core::pull_request::PullAnswer;

use super::Engine;
use crate::api::{Caller, Failure};

impl Engine {
    /// Notes what has happened since the last time.
    pub(super) fn follow_news(&self) {
        self.follow_news_of(None);
    }

    /// `reported` is how an agent was a moment ago. It may have begun its next turn since then.
    pub(super) fn follow_news_of(&self, reported: Option<&Agent>) {
        let noted = self.chronicler.follow(|note| {
            let view = self.view();
            let (agents, teams) = (self.sessions.agents().all(), self.teams.overview());
            let (cards, findings) = (self.checks.cards(), self.radar.findings());
            let at = self.sessions.agents().now();
            let workspaces = &view.workspaces;
            let now = Now { at, workspaces, agents: &agents, teams: &teams, cards: &cards, findings: &findings };
            if let Some(reported) = reported.filter(|one| matches!(one.status.activity, Activity::Done(_))) {
                let was = |agent: &Agent| if agent.id == reported.id { reported.clone() } else { agent.clone() };
                note(&Now { agents: &agents.iter().map(was).collect::<Vec<_>>(), ..now });
            }
            note(&now);
        });
        if noted.is_new {
            self.changes.announce();
        }
    }

    pub(super) fn pull_request(&self, workspace: &Workspace, forge: Option<&Forge>) -> Result<PullAnswer, Failure> {
        let asked = self.sessions.agents().now();
        let had_one = |branch: &str| self.chronicler.knows_pull(&workspace.id, branch);
        let (branch, answer) = self.working_trees.pull_request(&workspace.path, forge, had_one)?;
        // Without a branch, such as in the middle of a rebase, that says nothing about any pull request.
        if let Some(branch) = branch {
            let now = self.sessions.agents().now();
            if self.chronicler.hear(&workspace.id, &branch, &answer, asked, now).is_new {
                self.changes.announce();
            }
        }
        Ok(answer)
    }

    pub(super) fn see_news(&self, caller: &Caller, seen: LookedAt) -> Result<(), Failure> {
        self.check_user(caller, "say what they have looked at")?;
        // Nobody has looked at what comes later.
        let now = self.sessions.agents().now();
        let seen = match seen {
            LookedAt::Worktree { workspace, until } => LookedAt::Worktree { workspace, until: until.min(now) },
            LookedAt::These(events) => {
                LookedAt::These(events.into_iter().map(|event| Event { at: event.at.min(now), ..event }).collect())
            }
        };
        let noted = self.chronicler.see(seen, now);
        if noted.is_new {
            self.changes.announce();
        }
        noted.stored
    }
}
