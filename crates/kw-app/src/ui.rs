//! Keeps what the window looked like. Only the GUI knows what it means.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use kw_core::id::WorkspaceId;
use kw_core::ui::Ui;

use crate::api::{Failure, FailureKind};
use crate::ports::{Change, Store, Unsaved};

const KIND: &str = "ui";
const ID: &str = "window";

pub struct Window {
    store: Arc<dyn Store>,
    ui: Mutex<Ui>,
}

/// The document as it was written, perhaps by another version.
pub(crate) fn stored(store: &dyn Store) -> Option<String> {
    let all = store.load(KIND).unwrap_or_default();
    all.into_iter().find(|(id, _)| id == ID).map(|(_, json)| json)
}

impl Unsaved for Window {
    fn count_in(&self, workspace: &WorkspaceId) -> u32 {
        let ui = self.ui.lock().unwrap_or_else(PoisonError::into_inner);
        let drafts = ui.files.get(workspace).map_or(0, |files| files.drafts.len());
        let notes = ui.notes.get(workspace).map_or(0, Vec::len);
        u32::try_from(drafts.saturating_add(notes)).unwrap_or(u32::MAX)
    }
}

impl Window {
    pub fn open(store: Arc<dyn Store>) -> Self {
        let ui = stored(store.as_ref()).map(|json| Ui::read(&json)).unwrap_or_default();
        Self { store, ui: Mutex::new(ui) }
    }

    pub fn ui(&self) -> Ui {
        self.ui.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// `known` are the workspaces that are there or can be restored.
    pub fn save(&self, mut new: Ui, known: &BTreeSet<WorkspaceId>) -> Result<(), Failure> {
        new.keep(known);
        new.repair();
        let failed = |e: String| Failure::new(FailureKind::Unavailable, format!("cannot save the window: {e}"));
        let mut ui = self.ui.lock().unwrap_or_else(PoisonError::into_inner);
        if *ui == new {
            return Ok(());
        }
        let json = serde_json::to_string(&new).map_err(|e| failed(e.to_string()))?;
        let put = Change::Put { kind: KIND, id: ID.into(), json };
        self.store.commit(&[put]).map_err(|e| failed(e.to_string()))?;
        *ui = new;
        Ok(())
    }
}
