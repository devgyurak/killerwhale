//! Projects and workspaces.

use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::forge::Forge;
use crate::git::ListedWorktree;
use crate::id::{ProjectId, WorkspaceId};
use crate::path::{CanonicalPath, any_path};

/// Unix epoch in milliseconds.
pub type Millis = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    Git,
    /// A folder that is not a git repository. The folder itself is the only workspace.
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub kind: ProjectKind,
    /// For git, the root of the main working tree (the repository when bare).
    pub root: CanonicalPath,
    /// Subfolder picked when adding the project. New terminals and agents start here.
    #[serde(default, with = "any_path::option")]
    pub start_dir: Option<PathBuf>,
    /// Base for new worktrees. When unset, the remote default branch is looked up.
    pub base_ref: Option<String>,
    pub branch_prefix: Option<String>,
    /// What the user has put it under, such as "work". Projects with the same one stand together.
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub forge: Option<Forge>,
    pub added_at: Millis,
}

const LONGEST_GROUP: usize = 60;

/// The name of a group as it is kept. None when nothing is left of it.
pub fn group_name(typed: &str) -> Option<String> {
    let words: Vec<_> = typed.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect();
    let name: String = words.join(" ").chars().take(LONGEST_GROUP).collect();
    Some(name.trim_end().to_owned()).filter(|name| !name.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub project: ProjectId,
    pub name: String,
    pub path: CanonicalPath,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub is_main: bool,
    pub locked: bool,
    /// Whether the folder existed at the last check. Keeps the previous value when it could not be checked.
    pub present: bool,
    /// Whether its volume takes names in any letter case. Matters once the folder is gone.
    #[serde(default)]
    pub ignores_case: bool,
    /// Of the folder itself, which it keeps when it is moved.
    #[serde(default)]
    pub identity: Option<String>,
    /// Only worktrees made by killerwhale are suggested for cleanup.
    pub created_by_us: bool,
    pub base_ref: Option<String>,
    /// First of the ten ports reserved for this workspace.
    pub port_base: Option<u16>,
    pub pinned: bool,
    pub note: String,
    pub created_at: Millis,
}

impl Workspace {
    /// Is the folder in this workspace? Says nothing about others inside of it, see `owner`.
    pub fn holds(&self, dir: &CanonicalPath) -> bool {
        if self.present { self.path.contains(dir) } else { self.path.may_have_contained(dir, self.ignores_case) }
    }

    /// Folder for a new terminal. Falls back to the root when this branch lacks the start folder.
    pub fn start_path(&self, project: &Project, exists: impl Fn(&std::path::Path) -> bool) -> PathBuf {
        project
            .start_dir
            .as_ref()
            .map(|dir| self.path.as_path().join(dir))
            .filter(|path| exists(path))
            .unwrap_or_else(|| self.path.as_path().to_path_buf())
    }
}

pub const PORTS_PER_WORKSPACE: u16 = 10;
const FIRST_PORT: u16 = 41_000;
const LAST_PORT: u16 = 48_990;

/// The lowest free port block. Pass the blocks of archived workspaces in `used` as well.
pub fn free_port_block(used: impl IntoIterator<Item = u16>) -> Option<u16> {
    let used: HashSet<u16> = used.into_iter().collect();
    (FIRST_PORT..=LAST_PORT).step_by(PORTS_PER_WORKSPACE.into()).find(|port| !used.contains(port))
}

/// A worktree reported by git, with its canonical path.
#[derive(Debug, Clone)]
pub struct SeenWorktree {
    pub path: CanonicalPath,
    pub listed: ListedWorktree,
    pub is_main: bool,
    /// Whether its volume takes names in any letter case.
    pub ignores_case: bool,
    /// Of the folder, whatever it is called. None when it is gone.
    pub identity: Option<String>,
}

/// The workspace a folder belongs to, which is the innermost one that holds it. Launching, hooks, session restore, usage
/// and the CLI all use this. A worktree whose folder was deleted counts only when nothing else is there: the
/// folder may have been made again as an ordinary part of the worktree around it.
pub fn owner<'a>(dir: &CanonicalPath, workspaces: &'a [Workspace]) -> Option<&'a Workspace> {
    let among = |present| {
        let holding = workspaces.iter().filter(|w| w.present == present && w.holds(dir));
        holding.max_by_key(|w| w.path.as_path().components().count())
    };
    among(true).or_else(|| among(false))
}

/// Updates stored workspaces to match git's list. User-provided details stay with the folder, also when it was moved, and
/// with the path when the folder was made again.
/// Call it only after git listed worktrees successfully: a failure passed as an empty list drops them all.
pub fn reconcile(
    project: &ProjectId,
    known: Vec<Workspace>,
    seen: Vec<SeenWorktree>,
    now: Millis,
    mut fresh_id: impl FnMut() -> WorkspaceId,
) -> Vec<Workspace> {
    let mut known = known;
    let paths: HashSet<_> = seen.iter().map(|s| s.path.clone()).collect();
    let folders: HashSet<_> = seen.iter().filter_map(|s| s.identity.clone()).collect();
    seen.into_iter()
        .filter(|s| !s.listed.bare)
        .map(|s| {
            // git and the file system may write the name in different ways, which shows once the folder is gone. Or
            // somebody changed the letter case of the name, which leaves it the same folder.
            let same_name = |w: &Workspace| {
                (s.listed.prunable || !w.present || (w.ignores_case && s.ignores_case))
                    && w.path.may_have_been(&s.path, w.ignores_case && (s.listed.prunable || s.ignores_case))
                    && !paths.contains(&w.path)
            };
            let same_folder = |w: &Workspace| w.identity.is_some() && w.identity == s.identity;
            // Its folder is in the list, so what has its path now is another one.
            let was_moved = |w: &Workspace| w.identity.as_ref().is_some_and(|own| folders.contains(own));
            let at = known.iter().position(same_folder);
            let at = at.or_else(|| known.iter().position(|w| w.path == s.path && !was_moved(w)));
            let at = at.or_else(|| known.iter().position(|w| same_name(w) && !was_moved(w)));
            let mut workspace = at.map(|i| known.swap_remove(i)).unwrap_or_else(|| Workspace {
                id: fresh_id(),
                project: project.clone(),
                name: display_name(&s),
                path: s.path.clone(),
                branch: None,
                head: None,
                is_main: s.is_main,
                locked: false,
                present: true,
                ignores_case: s.ignores_case,
                identity: None,
                created_by_us: false,
                base_ref: None,
                port_base: None,
                pinned: false,
                note: String::new(),
                created_at: now,
            });
            if !s.listed.prunable {
                if Some(&*workspace.name) == workspace.path.name().as_deref() {
                    workspace.name = display_name(&s);
                }
                workspace.path = s.path;
                workspace.identity = s.identity;
                // The disk of a folder that is gone may be gone, too. Then the answer is that of another disk.
                workspace.ignores_case = s.ignores_case;
            }
            workspace.branch = s.listed.branch;
            workspace.head = s.listed.head;
            workspace.is_main = s.is_main;
            workspace.locked = s.listed.locked;
            workspace.present = !s.listed.prunable;
            workspace
        })
        .collect()
}

fn display_name(seen: &SeenWorktree) -> String {
    seen.path.name().unwrap_or_else(|| seen.path.to_string())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn seen(path: &str, branch: &str) -> SeenWorktree {
        SeenWorktree {
            path: CanonicalPath::new(path).unwrap(),
            listed: ListedWorktree { path: path.into(), branch: Some(branch.into()), ..Default::default() },
            is_main: false,
            ignores_case: false,
            identity: None,
        }
    }

    fn folder(identity: &str, path: &str) -> SeenWorktree {
        SeenWorktree { identity: Some(identity.into()), ..seen(path, "main") }
    }

    fn reconcile_with(known: Vec<Workspace>, seen: Vec<SeenWorktree>) -> Vec<Workspace> {
        let mut n = known.len();
        reconcile(&ProjectId::new("prj_1"), known, seen, 5, || {
            n += 1;
            WorkspaceId::new(format!("ws_{n}"))
        })
    }

    #[rstest]
    #[case::root("/w/app", Some("app"))]
    #[case::direct_child("/w/app/packages", Some("app"))]
    #[case::deep_child("/w/app/packages/web/src", Some("app"))]
    #[case::nested_workspace("/w/app/vendor/lib/src", Some("lib"))]
    #[case::same_prefix("/w/app-old/src", Some("app-old"))]
    #[case::prefix_only("/w/application", None)]
    #[case::parent("/w", None)]
    fn given_registered_roots_when_resolving_folder_then_innermost_owner_is_found(
        #[case] dir: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let roots = ["/w/app", "/w/app/vendor/lib", "/w/app-old"].map(|path| seen(path, "main"));
        let workspaces = reconcile_with(vec![], roots.to_vec());

        // When
        let owner = owner(&CanonicalPath::new(dir).unwrap(), &workspaces).map(|w| w.name.as_str());

        // Then
        assert_eq!(owner, expected);
    }

    /// Two folders on a volume that tells letter cases apart are different ones, also when one of them is gone.
    #[cfg(target_os = "macos")]
    #[rstest]
    #[case::other_case(true, Some("Tool"))]
    #[case::other_case_is_another_folder(false, None)]
    fn given_missing_worktree_when_a_name_differs_in_case_then_the_volume_decides_whose_it_is(
        #[case] ignores_case: bool,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let mut gone = seen("/w/Tool", "one");
        (gone.listed.prunable, gone.ignores_case) = (true, ignores_case);
        let known = reconcile_with(vec![], vec![gone]);
        let id = known[0].id.clone();
        let another = SeenWorktree { ignores_case, ..seen("/w/tOOl", "two") };

        // When
        let owner = owner(&CanonicalPath::new("/w/TOOL/sub").unwrap(), &known).map(|w| w.name.clone());
        let next = reconcile_with(known, vec![another]);

        // Then
        assert_eq!(owner.as_deref(), expected);
        assert_eq!(next[0].id == id, ignores_case);
    }

    #[test]
    fn given_worktree_whose_disk_is_gone_when_reconciling_then_what_its_disk_said_about_names_stays() {
        // Given
        let known = reconcile_with(vec![], vec![seen("/w/Tool", "one")]);
        let mut gone = SeenWorktree { ignores_case: true, ..seen("/w/Tool", "one") };
        gone.listed.prunable = true;

        // When
        let next = reconcile_with(known, vec![gone]);

        // Then
        assert_eq!((next[0].present, next[0].ignores_case), (false, false));
    }

    #[test]
    fn given_known_worktree_when_branch_changes_then_identity_and_notes_survive() {
        // Given
        let mut known = reconcile_with(vec![], vec![seen("/w/a", "one")]);
        known[0].note = "memo".into();

        // When
        let next = reconcile_with(known, vec![seen("/w/a", "two"), seen("/w/b", "x")]);

        // Then
        assert_eq!(next[0].id, WorkspaceId::new("ws_1"));
        assert_eq!(next[0].branch.as_deref(), Some("two"));
        assert_eq!(next[0].note, "memo");
        assert_eq!(next[1].id, WorkspaceId::new("ws_2"));
    }

    #[rstest]
    #[case::moved(&[("1", "/w/b")], &[("ws_1", "b", "/w/b")])]
    #[case::moved_and_another_made_in_its_place(&[("2", "/w/a"), ("1", "/w/b")], &[("ws_2", "a", "/w/a"), ("ws_1", "b", "/w/b")])]
    #[case::deleted_and_made_again(&[("2", "/w/a")], &[("ws_1", "a", "/w/a")])]
    #[case::deleted_and_another_made_elsewhere(&[("2", "/w/b")], &[("ws_2", "b", "/w/b")])]
    fn given_known_worktree_when_folders_were_moved_then_it_stays_the_one_with_its_folder(
        #[case] now: &[(&str, &str)],
        #[case] expected: &[(&str, &str, &str)],
    ) {
        // Given
        let known = reconcile_with(vec![], vec![folder("1", "/w/a")]);

        // When
        let next = reconcile_with(known, now.iter().map(|(identity, path)| folder(identity, path)).collect());

        // Then
        let found: Vec<_> = next.iter().map(|w| (w.id.as_str(), w.name.as_str(), w.path.as_path())).collect();
        assert_eq!(
            found,
            expected.iter().map(|(id, name, path)| (*id, *name, std::path::Path::new(*path))).collect::<Vec<_>>()
        );
    }

    #[test]
    fn given_worktree_gone_from_git_when_reconciling_then_it_is_dropped() {
        // Given
        let known = reconcile_with(vec![], vec![seen("/w/a", "one"), seen("/w/b", "two")]);

        // When
        let next = reconcile_with(known, vec![seen("/w/b", "two")]);

        // Then
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].id, WorkspaceId::new("ws_2"));
    }

    #[test]
    fn given_used_blocks_when_reserving_ports_then_lowest_gap_is_used() {
        // Given
        let used = [41_000, 41_020];

        // When
        let port = free_port_block(used);

        // Then
        assert_eq!(port, Some(41_010));
    }

    #[rstest]
    #[case::spaces("  Side \n projects ", Some("Side projects"))]
    #[case::nothing(" \t ", None)]
    fn given_name_of_a_group_when_keeping_it_then_only_its_words_stay(
        #[case] typed: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let typed = typed.to_owned();

        // When
        let name = group_name(&typed);

        // Then
        assert_eq!(name.as_deref(), expected);
    }

    #[test]
    fn given_missing_start_folder_when_opening_terminal_then_root_is_used() {
        // Given
        let workspace = reconcile_with(vec![], vec![seen("/w/a", "one")]).remove(0);
        let project = Project {
            id: ProjectId::new("prj_1"),
            name: "a".into(),
            kind: ProjectKind::Git,
            root: CanonicalPath::new("/w/a").unwrap(),
            start_dir: Some("packages/web".into()),
            base_ref: None,
            branch_prefix: None,
            group: None,
            forge: None,
            added_at: 0,
        };

        // When
        let present = workspace.start_path(&project, |_| true);
        let absent = workspace.start_path(&project, |_| false);

        // Then
        assert_eq!(present, PathBuf::from("/w/a/packages/web"));
        assert_eq!(absent, PathBuf::from("/w/a"));
    }
}
