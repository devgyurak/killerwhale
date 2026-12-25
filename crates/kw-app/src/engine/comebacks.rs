//! Tells agents to go on when their usage limit is over.

use kw_core::comeback::{GO_ON, shows_choice};
use kw_core::id::AgentId;
use kw_core::project::Millis;

use super::Engine;
use crate::api::{Caller, Failure, FailureKind};
use crate::prompts::Manner;

/// Where agents ask something, counted from the end.
const LINES: usize = 40;
/// The computer stays awake for somebody who goes on this soon. A week would be too long.
const SOON: Millis = 6 * 60 * 60 * 1000;

impl Engine {
    pub(super) fn turn_comebacks(&self, caller: &Caller, is_on: bool) -> Result<(), Failure> {
        self.check_user(caller, "choose whether agents go on by themselves")?;
        self.comebacks.turn(is_on)?;
        self.changes.announce();
        Ok(())
    }

    /// Is there an agent that has to find the computer awake?
    pub(super) fn is_awaiting_comeback(&self, now: Millis) -> bool {
        self.comebacks.all().first().is_some_and(|next| next.at.saturating_sub(now) < SOON)
    }

    pub fn follow_comebacks(&self) {
        let agents = self.sessions.agents();
        let before = self.comebacks.all();
        for id in self.comebacks.follow(&agents.all(), &agents.limits(), agents.now()) {
            match self.go_on(&id) {
                Ok(()) => self.comebacks.told(&id),
                Err(failure) => self.comebacks.not_told(&id, failure.message),
            }
        }
        if self.comebacks.all() != before {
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
        match self.prompts.send(&self.sessions, id, GO_ON, Manner::Resting) {
            Err(unsent) if !unsent.typed => Err(unsent.failure),
            // The text is on its line, where the user sees it.
            _ => Ok(()),
        }
    }
}
