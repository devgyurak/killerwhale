//! Tells agents to go on when their usage limit is over.

use std::sync::Arc;

use kw_core::comeback::{GO_ON, shows_choice};
use kw_core::id::AgentId;
use kw_core::project::Millis;

use super::Engine;
use crate::api::{Failure, FailureKind};
use crate::prompts::{Manner, Text, Unsent};

/// Where agents ask something, counted from the end.
const LINES: usize = 40;

impl Engine {
    /// Is there an agent that has to find the computer awake?
    pub(super) fn is_awaiting_comeback(&self, now: Millis) -> bool {
        self.comebacks.all().iter().any(|next| next.keeps_awake(now))
    }

    /// Each agent is told by a thread of its own, which ends after half a minute at the latest. Nobody waits for it: others
    /// may be due meanwhile.
    pub fn follow_comebacks(self: &Arc<Self>) {
        let agents = self.sessions.agents();
        let follow = || self.comebacks.follow(&agents.all(), &agents.limits(), agents.now());
        for id in self.announcing_comebacks(follow) {
            let Some(under_way) = self.comebacks.begin(&id) else { continue };
            let engine = self.clone();
            let tell = move || {
                let _under_way = under_way;
                engine.announcing_comebacks(|| engine.tell_to_go_on(&id));
            };
            // When the system has no thread for it, it is still due at the next look.
            drop(std::thread::Builder::new().spawn(tell));
        }
    }

    fn announcing_comebacks<T>(&self, change: impl FnOnce() -> T) -> T {
        let shown = || (self.comebacks.all(), self.comebacks.unasked());
        let before = shown();
        let result = change();
        if shown() != before {
            self.changes.announce();
        }
        result
    }

    fn tell_to_go_on(&self, id: &AgentId) {
        self.comebacks.tell(id, |id, permit| {
            self.may_go_on(id).map_err(|failure| Unsent { failure, text: Text::NotTyped })?;
            self.prompts.send_while(&self.sessions, id, GO_ON, Manner::Resting, permit)
        });
    }

    fn may_go_on(&self, id: &AgentId) -> Result<(), Failure> {
        let agent = self.sessions.agents().get(id)?;
        let session = agent.session.ok_or_else(|| Failure::new(FailureKind::Conflict, "it is in no terminal"))?;
        let text = self.sessions.text(&session)?;
        let last: Vec<_> = text.trim_end().lines().rev().take(LINES).collect();
        if last.iter().any(|line| shows_choice(line)) {
            return Err(Failure::new(FailureKind::Conflict, "it asks something in its terminal"));
        }
        Ok(())
    }
}
