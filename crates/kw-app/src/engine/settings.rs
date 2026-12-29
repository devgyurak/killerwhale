//! What the user has chosen, and those who keep to it.

use std::sync::PoisonError;

use kw_core::settings::Settings;

use super::Engine;
use crate::api::{Caller, Failure};

impl Engine {
    /// Tells everybody who keeps to the settings what they are now. After every change, whoever has made it.
    pub(super) fn keep_to_settings(&self) {
        // Read while nobody else tells, so that the last one to tell knows the newest.
        let _one = self.telling.lock().unwrap_or_else(PoisonError::into_inner);
        self.tell_settings();
    }

    /// Only while nobody else tells.
    fn tell_settings(&self) {
        let care = self.preferences.view().settings.agents;
        self.awake.set(care.awake);
        self.radar.set(care.watches);
        self.comebacks.set(care.goes_on);
        // Whoever has turned it off knows about it.
        if !care.adds_hooks {
            // It is tried again with the next change, and until then none are added.
            let _ = self.hook_word.tell();
        }
    }

    /// Looks whether the user has edited the file.
    pub(super) fn follow_settings(&self) {
        if self.preferences.look() {
            self.keep_to_settings();
            self.changes.announce();
        }
    }

    pub(super) fn change_settings(&self, caller: &Caller, from: &Settings, to: &Settings) -> Result<(), Failure> {
        if from.agents.goes_on != to.agents.goes_on {
            // It spends their usage.
            self.check_user(caller, "choose whether agents go on by themselves")?;
        }
        let one = self.telling.lock().unwrap_or_else(PoisonError::into_inner);
        let save = || self.preferences.change(from, to);
        let is_other = from.agents.goes_on != to.agents.goes_on;
        let result = if is_other { self.comebacks.change(to.agents.goes_on, save) } else { save() };
        // Also when it has failed: what somebody else has written meanwhile was read.
        self.tell_settings();
        drop(one);
        self.changes.announce();
        result
    }

    pub(super) fn choose(&self, caller: &Caller, choice: impl FnOnce(&mut Settings)) -> Result<(), Failure> {
        let from = self.preferences.view().settings;
        let mut to = from.clone();
        choice(&mut to);
        if from == to {
            return Ok(());
        }
        self.change_settings(caller, &from, &to)
    }
}
