//! One test per row of docs/orca-parity.md#subfolder-recognition that concerns workspaces.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::os::unix::fs::symlink;
use std::path::PathBuf;

use kw_app::workspaces::{Owner, WorkspaceError, Workspaces};
use kw_core::path::CanonicalPath;
use kw_core::project::ProjectKind;
use rstest::rstest;
use support::{World, git, write};

fn owner_path(service: &Workspaces, dir: PathBuf) -> PathBuf {
    let Owner::Workspace(id) = service.owner_of(&dir).unwrap() else { panic!("{dir:?} has no owner") };
    service.workspace(&id).unwrap().path.as_path().to_path_buf()
}

#[rstest]
#[case::root("")]
#[case::direct_child("packages")]
#[case::deep_child("packages/web/src")]
#[case::folder_deleted_later("packages/gone/deep")]
fn given_monorepo_when_agent_runs_in_any_folder_then_it_belongs_to_the_workspace(#[case] folder: &str) {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let mut service = world.service();
    service.add_project(&repo, false).unwrap();

    // When
    let owner = owner_path(&service, repo.join(folder));

    // Then
    assert_eq!(owner, repo);
}

#[test]
fn given_linked_worktree_when_agent_runs_in_its_subfolder_then_it_belongs_to_that_worktree() {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let linked = world.path("elsewhere/fix");
    git(&repo, &["worktree", "add", "-q", "-b", "fix", linked.to_str().unwrap()]);
    let mut service = world.service();
    service.add_project(&repo, false).unwrap();

    // When
    let owner = owner_path(&service, linked.join("packages/web"));

    // Then
    assert_eq!(owner, linked);
}

#[test]
fn given_worktree_inside_the_repository_when_resolving_then_innermost_wins() {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let linked = repo.join(".worktrees/fix");
    git(&repo, &["worktree", "add", "-q", "-b", "fix", linked.to_str().unwrap()]);
    let mut service = world.service();
    service.add_project(&repo, false).unwrap();

    // When
    let owner = owner_path(&service, linked.join("packages/web"));

    // Then
    assert_eq!(owner, linked);
}

#[test]
fn given_symlink_to_repository_when_resolving_subfolder_then_it_is_the_same_workspace() {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    symlink(&repo, world.path("shortcut")).unwrap();
    let mut service = world.service();
    service.add_project(&repo, false).unwrap();

    // When
    let owner = owner_path(&service, world.path("shortcut/packages/web"));

    // Then
    assert_eq!(owner, repo);
}

#[cfg(target_os = "macos")]
#[test]
fn given_different_letter_case_when_resolving_then_it_is_the_same_workspace() {
    // Given
    let world = World::new();
    let repo = world.monorepo("App");
    let mut service = world.service();
    service.add_project(&repo, false).unwrap();

    // When
    let owner = owner_path(&service, world.path("app/Packages/WEB"));

    // Then
    assert_eq!(owner, repo);
}

#[test]
fn given_registered_submodule_when_resolving_then_it_owns_its_folders() {
    // Given
    let world = World::new();
    let (repo, library) = (world.monorepo("app"), world.monorepo("library"));
    let source = library.to_str().unwrap();
    git(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", source, "vendor/library"]);
    let mut service = world.service();
    service.add_project(&repo, false).unwrap();
    service.add_project(&repo.join("vendor/library/packages"), false).unwrap();

    // When
    let owner = owner_path(&service, repo.join("vendor/library/packages/web"));

    // Then
    assert_eq!(owner, repo.join("vendor/library"));
}

#[test]
fn given_sibling_with_same_prefix_when_resolving_then_it_is_unregistered_not_misattributed() {
    // Given
    let world = World::new();
    let (repo, sibling) = (world.monorepo("app"), world.monorepo("app-old"));
    let mut service = world.service();
    service.add_project(&repo, false).unwrap();

    // When
    let owner = service.owner_of(&sibling.join("packages")).unwrap();

    // Then
    let expected = CanonicalPath::new(sibling.join("packages")).unwrap();
    assert_eq!(owner, Owner::Unregistered { dir: expected });
}

#[test]
fn given_subfolder_when_adding_project_then_repository_is_registered_and_folder_remembered() {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let mut service = world.service();

    // When
    let first = service.add_project(&repo.join("packages/web"), false).unwrap();
    let again = service.add_project(&repo, false).unwrap();

    // Then
    let project = service.project(&first).unwrap();
    assert_eq!(first, again);
    assert_eq!(project.root.as_path(), repo);
    assert_eq!(project.start_dir, Some(PathBuf::from("packages/web")));
}

#[test]
fn given_subfolder_of_linked_worktree_when_adding_project_then_main_repository_is_registered() {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let linked = world.path("fix");
    git(&repo, &["worktree", "add", "-q", "-b", "fix", linked.to_str().unwrap()]);
    let mut service = world.service();

    // When
    let id = service.add_project(&linked.join("packages/web"), false).unwrap();

    // Then
    assert_eq!(service.project(&id).unwrap().root.as_path(), repo);
    assert_eq!(service.all().len(), 2);
}

#[test]
fn given_plain_folder_when_adding_then_it_needs_an_explicit_choice() {
    // Given
    let world = World::new();
    write(&world.path("notes/a.txt"), "x");
    let mut service = world.service();

    // When
    let refused = service.add_project(&world.path("notes"), false);
    let id = service.add_project(&world.path("notes"), true).unwrap();

    // Then
    assert!(matches!(refused, Err(WorkspaceError::NotARepository(_))));
    assert_eq!(service.project(&id).unwrap().kind, ProjectKind::Folder);
    assert_eq!(owner_path(&service, world.path("notes/deep")), world.path("notes"));
}

#[test]
fn given_linked_worktree_added_as_a_folder_when_resolving_then_the_repository_stays_its_owner() {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let linked = world.path("linked");
    git(&repo, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    let mut service = world.service();

    // When
    let folder_first = service.add_project(&linked, true).unwrap();
    let repository = service.add_project(&repo, false).unwrap();
    let folder_again = service.add_project(&linked, true).unwrap();

    // Then
    assert_ne!(folder_first, repository);
    assert_eq!((folder_again, service.projects().len()), (repository.clone(), 1));
    let owners: Vec<_> = service.all().iter().filter(|w| w.path.as_path() == linked).collect();
    assert_eq!(owners.iter().map(|w| &w.project).collect::<Vec<_>>(), [&repository]);
    let owner = service.owner_of(&linked.join("packages/web/src")).unwrap();
    assert_eq!(owner, Owner::Workspace(owners[0].id.clone()));
}

#[test]
fn given_worktree_the_repository_has_not_seen_when_adding_it_as_a_folder_then_the_repository_owns_it() {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let mut service = world.service();
    let repository = service.add_project(&repo, false).unwrap();
    let linked = world.path("linked");
    git(&repo, &["worktree", "add", "-q", linked.to_str().unwrap()]);

    // When
    let added = service.add_project(&linked, true).unwrap();

    // Then
    assert_eq!((added, service.projects().len()), (repository, 1));
    assert!(matches!(service.owner_of(&linked.join("packages/web/src")), Ok(Owner::Workspace(_))));
}

#[rstest]
#[case::plain(&["worktree", "list"])]
#[case::locked(&["worktree", "lock", "trees/fix"])]
fn given_deleted_worktree_whose_folder_was_made_again_when_resolving_then_it_belongs_to_the_repository_around_it(
    #[case] command: &[&str],
) {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let linked = repo.join("trees/fix");
    git(&repo, &["worktree", "add", "-q", "-b", "fix", linked.to_str().unwrap()]);
    git(&repo, command);
    let mut service = world.service();
    let project = service.add_project(&repo, false).unwrap();
    std::fs::remove_dir_all(&linked).unwrap();
    write(&linked.join("packages/web/main.ts"), "part of the repository now");

    // When
    service.refresh(&project).unwrap();

    // Then
    assert_eq!(owner_path(&service, linked.join("packages/web")), repo);
}
