//! Workspaces that were removed but can be restored.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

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
    /// Set when the worktree showed only a part of the repository.
    #[serde(default)]
    pub sparse: Option<Sparse>,
}

/// Which files of the repository a worktree has on disk (`git sparse-checkout`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sparse {
    pub patterns: String,
    /// The patterns name folders only.
    pub cone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Archive {
    pub id: ArchiveId,
    /// Repository root, kept separately so a project can be removed from the list, added again and still restore.
    pub repo: CanonicalPath,
    pub workspace: Workspace,
    pub snapshot: Snapshot,
    pub archived_at: Millis,
    /// Files git cannot store are in the folder next to the original place.
    #[serde(default)]
    pub kept: bool,
}

impl Archive {
    /// The ref that keeps the snapshot from being pruned. It does not show up in branch lists.
    pub fn ref_name(id: &ArchiveId) -> String {
        format!("refs/killerwhale/archive/{id}")
    }

    /// Where a worktree is moved when it is archived. Ignored files that nothing can rebuild stay there. It is next to
    /// the original, so moving never copies.
    pub fn aside(worktree: &Path, snapshot: &Snapshot) -> Option<PathBuf> {
        let mut name = OsString::from(".");
        name.push(worktree.file_name()?);
        name.push(format!(".archived-{}", snapshot.work.get(..8)?));
        Some(worktree.with_file_name(name))
    }
}
