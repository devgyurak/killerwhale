//! Tells agents to go on when their usage limit is over.

use kw_core::comeback::{GO_ON, shows_choice};
use kw_core::id::AgentId;
use kw_core::project::Millis;

use super::Engine;
use crate::api::{Failure, FailureKind};
use crate::prompts::Manner;

/// Where agents ask something, counted from the end.
const LINES: usize = 40;

impl Engine {
    /// Is there an agent that has to find the computer awake?
    pub(super) fn is_awaiting_comeback(&self, now: Millis) -> bool {
        self.comebacks.all().iter().any(|next| next.keeps_awake(now))
    }

    pub fn follow_comebacks(&self) {
        let agents = self.sessions.agents();
        let shown = || (self.comebacks.all(), self.comebacks.unasked());
        let before = shown();
        for id in self.comebacks.follow(&agents.all(), &agents.limits(), agents.now()) {
            // The user may have said no while another one was told.
            if !self.comebacks.is_on() {
                break;
            }
            match self.go_on(&id) {
                Ok(()) => self.comebacks.told(&id),
                Err(failure) => self.comebacks.not_told(&id, failure.message),
            }
        }
        if shown() != before {
            self.changes.announce();
        }
    }

    fn go_on(&self, id: &AgentId) -> Result<(), Failure> {
        let agent = self.sessions.agents().get(id)?;
        let session = agent.session.ok_or_else(|| Failure::new(FailureKind::Conflict, "it is in no terminal"))?;
        let text = self.sessions.text(&session)?;
        let last: Vec<_> = text.trim_end().lines().rev().take(LINES).collect();
        if last.iter().any(|line| shows_choice(line)) {
            return Err(Failure::new(FailureKind::Conflict, "it asks something in its terminal"));
        }
        match self.prompts.send_while(&self.sessions, id, GO_ON, Manner::Resting, || self.comebacks.permit()) {
            Err(unsent) if !unsent.typed => Err(unsent.failure),
            // The text is on its line, where the user sees it.
            _ => Ok(()),
        }
    }
}
