//! Remembers whether the user has heard that installed agents get our hooks by themselves.

use std::sync::{Arc, Mutex, PoisonError};

use kw_core::agent::HookWord;

use crate::api::{Failure, FailureKind};
use crate::ports::{Change, Store, StoreError};

const KIND: &str = "word";
const ID: &str = "hooks";
/// What is there once somebody has used an earlier version, with the window or without. It may also have added hooks and
/// left none of these.
const TRACES: [&str; 4] = ["ui", "project", "session", "agent"];

pub struct Word {
    store: Arc<dyn Store>,
    known: Mutex<HookWord>,
}

fn write(store: &dyn Store, word: HookWord) -> Result<(), StoreError> {
    let json = serde_json::json!(word).to_string();
    store.commit(&[Change::Put { kind: KIND, id: ID.into(), json }])
}

impl Word {
    /// Before anybody else writes into `store`, because what they write looks like that of an earlier version.
    /// `has_added` when there is a note about hooks that were added.
    pub fn open(store: Arc<dyn Store>, has_added: bool) -> Result<Self, StoreError> {
        let stored = store.load(KIND)?;
        let stored = stored.iter().find(|(id, _)| id == ID).and_then(|(_, json)| serde_json::from_str(json).ok());
        let known = if let Some(known) = stored {
            known
        } else {
            let mut is_used = has_added;
            for kind in TRACES {
                is_used |= !store.load(kind)?.is_empty();
            }
            let new = if is_used { HookWord::Owed } else { HookWord::Waits };
            write(store.as_ref(), new)?;
            new
        };
        Ok(Self { store, known: Mutex::new(known) })
    }

    pub fn get(&self) -> HookWord {
        *self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// They have heard it.
    pub fn tell(&self) -> Result<(), Failure> {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if *known != HookWord::Told {
            let failed = |e: StoreError| Failure::new(FailureKind::Unavailable, format!("cannot save the answer: {e}"));
            write(self.store.as_ref(), HookWord::Told).map_err(failed)?;
            *known = HookWord::Told;
        }
        Ok(())
    }
}
