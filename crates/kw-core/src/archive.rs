//! Workspaces that were removed but can be restored.

use serde::{Deserialize, Serialize};

use crate::id::ArchiveId;
use crate::path::CanonicalPath;
use crate::project::{Millis, Workspace};

/// Two snapshot commits. The parents of `work` are the original HEAD and `index`, the same shape as git stash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub head: String,
    pub index: String,
    pub work: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Archive {
    pub id: ArchiveId,
    /// Repository root, kept separately so a project can be removed from the list, added again and still restore.
    pub repo: CanonicalPath,
    pub workspace: Workspace,
    pub snapshot: Snapshot,
    pub archived_at: Millis,
}

impl Archive {
    /// The ref that keeps the snapshot from being pruned. It does not show up in branch lists.
    pub fn ref_name(id: &ArchiveId) -> String {
        format!("refs/killerwhale/archive/{id}")
    }
}
