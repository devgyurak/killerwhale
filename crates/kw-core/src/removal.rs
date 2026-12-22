//! Decides whether a workspace may be removed. What could not be checked counts as present.

use serde::{Deserialize, Serialize};

/// The result of a check. "Unknown" is not "none".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Known<T> {
    Yes(T),
    Unknown,
}

/// Facts gathered right before removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalFacts {
    pub is_main: bool,
    pub is_folder_project: bool,
    pub locked: bool,
    /// Another worktree or the repository itself lives inside this folder.
    pub contains_other_worktree: bool,
    pub live_sessions: Known<u32>,
    /// Uncommitted changes to tracked files plus untracked files.
    pub uncommitted: Known<u32>,
    /// Commits on no branch or tag, which would disappear with the worktree.
    pub orphan_commits: Known<u32>,
    pub unpushed_commits: Known<u32>,
    pub ignored_files: Known<u32>,
    /// A merge, rebase or similar is under way.
    pub operation_in_progress: Known<bool>,
    /// Initialized submodules. Their repositories live in the worktree and disappear with it.
    pub submodules: Known<bool>,
    /// Changes git status does not show: nested repositories, assume-unchanged files.
    pub hidden_changes: Known<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Blocker {
    MainWorktree,
    FolderProject,
    Locked,
    ContainsOtherWorktree,
    LiveSessions,
    Uncommitted,
    OrphanCommits,
    OperationInProgress,
    Submodules,
    HiddenChanges,
}

impl Blocker {
    /// git refuses to remove the worktree over this unless forced. Forcing also deletes what appears meanwhile, so it
    /// is only done for a loss the user confirmed.
    pub fn needs_force(self) -> bool {
        use Blocker::*;
        matches!(self, Uncommitted | OperationInProgress | Submodules | HiddenChanges)
    }

    /// True when not even an explicit confirmation can override it.
    pub fn is_absolute(self) -> bool {
        use Blocker::*;
        matches!(self, MainWorktree | FolderProject | Locked | ContainsOtherWorktree)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalMode {
    /// Keep a snapshot, then remove. Can be restored.
    Archive,
    Delete,
}

/// Reasons to stop. What a snapshot preserves does not block archiving.
pub fn blockers(facts: &RemovalFacts, mode: RemovalMode) -> Vec<Blocker> {
    let some = |count: Known<u32>| count != Known::Yes(0);
    let maybe = |flag: Known<bool>| flag != Known::Yes(false);
    let deleting = mode == RemovalMode::Delete;
    // Unknown blocks archiving too: a snapshot of a tree we cannot read is not trustworthy.
    let lost = |count: Known<u32>| some(count) && (deleting || count == Known::Unknown);
    [
        (facts.is_main, Blocker::MainWorktree),
        (facts.is_folder_project, Blocker::FolderProject),
        (facts.locked, Blocker::Locked),
        (facts.contains_other_worktree, Blocker::ContainsOtherWorktree),
        (some(facts.live_sessions), Blocker::LiveSessions),
        (lost(facts.uncommitted), Blocker::Uncommitted),
        (lost(facts.orphan_commits), Blocker::OrphanCommits),
        (maybe(facts.operation_in_progress), Blocker::OperationInProgress),
        (maybe(facts.submodules), Blocker::Submodules),
        (maybe(facts.hidden_changes), Blocker::HiddenChanges),
    ]
    .into_iter()
    .filter_map(|(blocked, reason)| blocked.then_some(reason))
    .collect()
}

/// What is left after the reasons the user confirmed one by one. Must be empty to remove.
pub fn unresolved(blockers: &[Blocker], confirmed: &[Blocker]) -> Vec<Blocker> {
    blockers.iter().copied().filter(|b| b.is_absolute() || !confirmed.contains(b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean() -> RemovalFacts {
        RemovalFacts {
            is_main: false,
            is_folder_project: false,
            locked: false,
            contains_other_worktree: false,
            live_sessions: Known::Yes(0),
            uncommitted: Known::Yes(0),
            orphan_commits: Known::Yes(0),
            unpushed_commits: Known::Yes(0),
            ignored_files: Known::Yes(0),
            operation_in_progress: Known::Yes(false),
            submodules: Known::Yes(false),
            hidden_changes: Known::Yes(false),
        }
    }

    #[test]
    fn given_clean_worktree_when_deleting_then_nothing_blocks() {
        // Given
        let facts = clean();

        // When
        let found = blockers(&facts, RemovalMode::Delete);

        // Then
        assert_eq!(found, []);
    }

    #[test]
    fn given_uncommitted_work_when_removing_then_only_deletion_is_blocked() {
        // Given
        let facts = RemovalFacts { uncommitted: Known::Yes(3), ..clean() };

        // When
        let deleting = blockers(&facts, RemovalMode::Delete);
        let archiving = blockers(&facts, RemovalMode::Archive);

        // Then
        assert_eq!(deleting, [Blocker::Uncommitted]);
        assert_eq!(archiving, []);
    }

    #[test]
    fn given_unknown_facts_when_archiving_then_unknown_is_not_treated_as_clean() {
        // Given
        let facts = RemovalFacts {
            uncommitted: Known::Unknown,
            live_sessions: Known::Unknown,
            submodules: Known::Unknown,
            ..clean()
        };

        // When
        let found = blockers(&facts, RemovalMode::Archive);

        // Then
        assert_eq!(found, [Blocker::LiveSessions, Blocker::Uncommitted, Blocker::Submodules]);
    }

    #[test]
    fn given_every_confirmation_when_main_worktree_then_it_still_blocks() {
        // Given
        let found = [Blocker::MainWorktree, Blocker::Uncommitted];

        // When
        let left = unresolved(&found, &found);

        // Then
        assert_eq!(left, [Blocker::MainWorktree]);
    }
}
