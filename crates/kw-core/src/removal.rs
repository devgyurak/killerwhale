//! Decides whether a workspace may be removed. What could not be checked counts as present.

use serde::{Deserialize, Serialize};

/// The result of a check. "Unknown" is not "none".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Known<T> {
    Yes(T),
    Unknown,
}

/// What works in a workspace.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Working {
    pub terminals: u32,
    /// Programs that run in none of our terminals. We never end them.
    pub outside: u32,
}

/// Facts gathered right before removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalFacts {
    pub is_main: bool,
    pub is_folder_project: bool,
    pub locked: bool,
    /// The folder is not there: deleted, renamed, or on a disk that is not mounted. What it held cannot be checked.
    #[serde(default)]
    pub missing: bool,
    /// Another worktree or the repository itself lives inside this folder.
    pub contains_other_worktree: bool,
    pub live_sessions: Known<u32>,
    pub outside_programs: Known<u32>,
    /// Uncommitted changes to tracked files plus untracked files.
    pub uncommitted: Known<u32>,
    /// Commits on no branch or tag, which would disappear with the worktree.
    pub orphan_commits: Known<u32>,
    pub unpushed_commits: Known<u32>,
    /// Files and folders git ignores, without caches.
    pub ignored_files: Known<u32>,
    /// A merge, rebase or similar is under way.
    pub operation_in_progress: Known<bool>,
    /// Initialized submodules. Their repositories live in the worktree and disappear with it.
    pub submodules: Known<bool>,
    /// Changes git status does not show: nested repositories, assume-unchanged files.
    pub hidden_changes: Known<bool>,
    /// Files with text that was typed into the editor and is only kept by us. An archive keeps it.
    #[serde(default)]
    pub unsaved_files: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Blocker {
    MainWorktree,
    FolderProject,
    Locked,
    ContainsOtherWorktree,
    LiveSessions,
    OutsidePrograms,
    Uncommitted,
    OrphanCommits,
    OperationInProgress,
    Submodules,
    HiddenChanges,
    IgnoredFiles,
    UnsavedFiles,
    /// The folder is not there. If it comes back, git no longer knows what was staged in it.
    MissingFolder,
    /// Something above could not be checked, so nobody can say what would be lost.
    Unverified,
}

impl Blocker {
    /// True when not even an explicit confirmation can override it.
    pub fn is_absolute(self) -> bool {
        use Blocker::*;
        matches!(self, MainWorktree | FolderProject | Locked | ContainsOtherWorktree | OutsidePrograms | Unverified)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalMode {
    /// Keep a snapshot, then remove. Can be restored.
    Archive,
    Delete,
}

/// Reasons to stop. What an archive preserves does not block archiving.
pub fn blockers(facts: &RemovalFacts, mode: RemovalMode) -> Vec<Blocker> {
    let some = |count: Known<u32>| !matches!(count, Known::Yes(0) | Known::Unknown);
    let yes = |flag: Known<bool>| flag == Known::Yes(true);
    let deleting = mode == RemovalMode::Delete;
    let counts = [facts.live_sessions, facts.uncommitted, facts.orphan_commits, facts.ignored_files];
    let flags = [facts.operation_in_progress, facts.submodules, facts.hidden_changes];
    // Of a missing folder only the sessions can be known, and the user confirms the rest.
    let unverified = facts.live_sessions == Known::Unknown
        || (!facts.missing && (counts.contains(&Known::Unknown) || flags.contains(&Known::Unknown)));
    [
        (facts.is_main, Blocker::MainWorktree),
        (facts.is_folder_project, Blocker::FolderProject),
        (facts.locked, Blocker::Locked),
        (facts.contains_other_worktree, Blocker::ContainsOtherWorktree),
        (some(facts.live_sessions), Blocker::LiveSessions),
        (some(facts.outside_programs), Blocker::OutsidePrograms),
        (deleting && some(facts.uncommitted), Blocker::Uncommitted),
        (deleting && some(facts.orphan_commits), Blocker::OrphanCommits),
        (yes(facts.operation_in_progress), Blocker::OperationInProgress),
        // git keeps their repositories apart from a missing folder, so there they can still be found.
        (yes(facts.submodules) || (facts.missing && facts.submodules == Known::Unknown), Blocker::Submodules),
        (yes(facts.hidden_changes), Blocker::HiddenChanges),
        (deleting && some(facts.ignored_files), Blocker::IgnoredFiles),
        (deleting && facts.unsaved_files > 0, Blocker::UnsavedFiles),
        (facts.missing, Blocker::MissingFolder),
        (unverified, Blocker::Unverified),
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
            missing: false,
            contains_other_worktree: false,
            live_sessions: Known::Yes(0),
            outside_programs: Known::Yes(0),
            uncommitted: Known::Yes(0),
            orphan_commits: Known::Yes(0),
            unpushed_commits: Known::Yes(0),
            ignored_files: Known::Yes(0),
            operation_in_progress: Known::Yes(false),
            submodules: Known::Yes(false),
            hidden_changes: Known::Yes(false),
            unsaved_files: 0,
        }
    }

    #[test]
    fn given_unsaved_text_when_removing_then_only_deletion_is_blocked() {
        // Given
        let facts = RemovalFacts { unsaved_files: 2, ..clean() };

        // When
        let found = [RemovalMode::Archive, RemovalMode::Delete].map(|mode| blockers(&facts, mode));

        // Then
        assert_eq!(found, [vec![], vec![Blocker::UnsavedFiles]]);
    }

    #[test]
    fn given_missing_folder_when_removing_then_the_user_confirms_it_and_nothing_is_called_clean() {
        // Given
        let facts = RemovalFacts { missing: true, uncommitted: Known::Unknown, ..clean() };

        // When
        let found = blockers(&facts, RemovalMode::Delete);
        let uncounted = blockers(&RemovalFacts { live_sessions: Known::Unknown, ..facts }, RemovalMode::Delete);

        // Then
        assert_eq!(found, [Blocker::MissingFolder]);
        assert_eq!(uncounted, [Blocker::MissingFolder, Blocker::Unverified]);
    }

    #[rstest::rstest]
    #[case::there(Known::Yes(true))]
    #[case::cannot_tell(Known::Unknown)]
    fn given_missing_folder_with_submodules_when_removing_then_their_loss_is_confirmed_on_its_own(
        #[case] submodules: Known<bool>,
    ) {
        // Given
        let facts = RemovalFacts { missing: true, submodules, ..clean() };

        // When
        let found = blockers(&facts, RemovalMode::Delete);

        // Then
        assert_eq!(found, [Blocker::Submodules, Blocker::MissingFolder]);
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
    fn given_check_that_failed_when_everything_is_confirmed_then_it_still_blocks() {
        // Given
        let facts = RemovalFacts { uncommitted: Known::Unknown, ..clean() };

        // When
        let found = blockers(&facts, RemovalMode::Delete);

        // Then
        assert_eq!(found, [Blocker::Unverified]);
        assert_eq!(unresolved(&found, &[Blocker::Uncommitted, Blocker::Unverified]), [Blocker::Unverified]);
    }

    #[test]
    fn given_ignored_files_when_removing_then_only_deletion_is_blocked() {
        // Given
        let facts = RemovalFacts { ignored_files: Known::Yes(1), ..clean() };

        // When / Then
        assert_eq!(blockers(&facts, RemovalMode::Delete), [Blocker::IgnoredFiles]);
        assert_eq!(blockers(&facts, RemovalMode::Archive), []);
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

    #[test]
    fn given_programs_outside_when_everything_is_confirmed_then_only_they_are_left() {
        // Given
        let facts = RemovalFacts { live_sessions: Known::Yes(1), outside_programs: Known::Yes(1), ..clean() };

        // When
        let found = blockers(&facts, RemovalMode::Archive);

        // Then
        assert_eq!(found, [Blocker::LiveSessions, Blocker::OutsidePrograms]);
        assert_eq!(unresolved(&found, &found), [Blocker::OutsidePrograms]);
    }
}
