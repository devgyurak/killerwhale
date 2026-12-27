//! What has happened while the user did not look.

use kw_core::absence::Now;
use kw_core::id::WorkspaceId;
use kw_core::project::Millis;
use kw_core::pull_request::PullAnswer;

use super::Engine;
use crate::api::{Caller, Failure};

impl Engine {
    /// Notes what has happened since the last time.
    pub(super) fn follow_news(&self) {
        let view = self.view();
        let (agents, sessions, teams) = (self.sessions.agents().all(), self.sessions.all(), self.teams.overview());
        let (cards, findings) = (self.checks.cards(), self.radar.findings());
        let now = Now {
            workspaces: &view.workspaces,
            sessions: &sessions,
            agents: &agents,
            teams: &teams,
            cards: &cards,
            findings: &findings,
        };
        if self.chronicler.follow(&now).is_new {
            self.changes.announce();
        }
    }

    pub(super) fn hear_of_pull(&self, workspace: &WorkspaceId, answer: &PullAnswer) {
        let now = self.sessions.agents().now();
        if self.chronicler.hear(workspace, answer, now).is_new {
            self.changes.announce();
        }
    }

    pub(super) fn see_news(
        &self,
        caller: &Caller,
        workspace: Option<&WorkspaceId>,
        until: Millis,
    ) -> Result<(), Failure> {
        self.check_user(caller, "say what they have looked at")?;
        // Nobody has looked at what comes later.
        let until = until.min(self.sessions.agents().now());
        let noted = self.chronicler.see(workspace, until);
        if noted.is_new {
            self.changes.announce();
        }
        noted.stored
    }
}
