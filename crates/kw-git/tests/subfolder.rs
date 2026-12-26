//! One test per row of docs/orca-parity.md#subfolder-recognition that concerns workspaces.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::os::unix::fs::symlink;
use std::path::PathBuf;

use kw_app::ports::Git;
use kw_app::workspaces::{Owner, WorkspaceError, Workspaces};
use kw_core::path::CanonicalPath;
use kw_core::project::ProjectKind;
#[cfg(target_os = "macos")]
use kw_core::removal::Blocker;
use kw_core::removal::RemovalMode;
use kw_git::SystemGit;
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

/// The repository, a worktree of it, and one that keeps its data elsewhere.
fn repositories(world: &World) -> [PathBuf; 2] {
    let repo = world.monorepo("app");
    git(&repo, &["worktree", "add", "-q", "-b", "fix", world.path("fix").to_str().unwrap()]);
    let apart = world.monorepo("apart");
    git(&apart, &["init", "-q", "--separate-git-dir", world.path("data").to_str().unwrap()]);
    git(&apart, &["worktree", "add", "-q", "-b", "fix", world.path("fix-apart").to_str().unwrap()]);
    [repo, apart]
}

fn stamps(repos: &[PathBuf; 2]) -> [Option<u64>; 2] {
    repos.each_ref().map(|repo| SystemGit::default().stamp(&CanonicalPath::new(repo.clone()).unwrap()))
}

#[rstest]
#[case::made(&["worktree", "add", "-q", "-b", "new", "../new-NAME"], true)]
#[case::removed(&["worktree", "remove", "../fix-NAME"], true)]
#[case::moved(&["worktree", "move", "../fix-NAME", "../moved-NAME"], true)]
#[case::locked(&["worktree", "lock", "../fix-NAME"], true)]
#[case::switched(&["switch", "-q", "-c", "other"], true)]
#[case::other_branch(&["branch", "other"], false)]
#[case::commit(&["commit", "-q", "--allow-empty", "-m", "more"], false)]
fn given_repository_when_somebody_uses_git_then_only_changed_worktrees_are_noticed(
    #[case] args: &[&str],
    #[case] is_noticed: bool,
) {
    // Given
    let world = World::new();
    let repos = repositories(&world);
    let before = stamps(&repos);

    // When
    let named = |name: &str| args.iter().map(|arg| arg.replace("-NAME", name)).collect::<Vec<_>>();
    git(&repos[0], &named("").iter().map(String::as_str).collect::<Vec<_>>());
    git(&repos[1], &named("-apart").iter().map(String::as_str).collect::<Vec<_>>());
    let after = stamps(&repos);

    // Then
    assert_eq!(before.map(|stamp| stamp.is_some()), [true, true]);
    assert_eq!([before[0] != after[0], before[1] != after[1]], [is_noticed, is_noticed]);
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

/// git keeps a locked worktree on its list, also when a link to another one is in its place.
#[test]
fn given_link_to_a_worktree_in_the_place_of_a_locked_one_when_resolving_then_the_real_one_keeps_its_folders() {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let (old, live) = (world.path("old"), world.path("live"));
    git(&repo, &["worktree", "add", "-q", "-b", "old", old.to_str().unwrap()]);
    git(&repo, &["worktree", "add", "-q", "-b", "live", live.to_str().unwrap()]);
    git(&repo, &["worktree", "lock", old.to_str().unwrap()]);
    let mut service = world.service();
    let project = service.add_project(&repo, false).unwrap();
    let id = |service: &kw_app::workspaces::Workspaces| {
        let own: Vec<_> = service.all().iter().filter(|w| w.path.as_path() == live).map(|w| w.id.clone()).collect();
        (own, service.owner_of(&live.join("packages/web")).unwrap())
    };
    let before = id(&service);
    std::fs::remove_dir_all(&old).unwrap();
    std::os::unix::fs::symlink(&live, &old).unwrap();

    // When
    service.refresh(&project).unwrap();

    // Then
    assert_eq!(before.0.len(), 1);
    assert_eq!(id(&service), before);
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

/// A repository whose git data is somewhere else, with a worktree that an agent made.
fn with_separate_data(world: &World) -> (PathBuf, PathBuf) {
    let repo = world.monorepo("app");
    git(&repo, &["init", "-q", "--separate-git-dir", world.path("data.git").to_str().unwrap()]);
    let linked = repo.join(".worktrees/task");
    git(&repo, &["worktree", "add", "-q", "-b", "task", linked.to_str().unwrap()]);
    (repo, linked)
}

#[test]
fn given_repository_with_separate_git_data_when_working_in_its_worktree_then_it_is_recognized_and_can_be_archived() {
    // Given
    let world = World::new();
    let (repo, linked) = with_separate_data(&world);
    let mut service = world.service();
    let project = service.add_project(&repo, false).unwrap();

    // When
    let again = service.add_project(&linked.join("packages/web"), false).unwrap();
    let Owner::Workspace(id) = service.owner_of(&linked.join("packages/web/src")).unwrap() else { panic!("no owner") };
    let archive = service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let is_gone = !linked.exists();
    service.restore(&archive).unwrap();

    // Then
    assert_eq!(again, project);
    assert!(is_gone);
    assert_eq!(owner_path(&service, linked.join("packages/web")), linked);
}

#[test]
fn given_unknown_repository_with_separate_git_data_when_adding_its_worktree_then_the_user_is_told_what_to_add() {
    // Given
    let world = World::new();
    let (_, linked) = with_separate_data(&world);
    let mut service = world.service();

    // When
    let result = service.add_project(&linked, false);

    // Then
    assert!(result.unwrap_err().to_string().contains("add that folder"));
}

/// Every checkout of a bare repository is a linked worktree. The repository itself stays, so none of them is the main one.
#[test]
fn given_bare_repository_when_its_only_checkout_is_archived_then_it_can_be_restored_with_its_changes() {
    // Given
    let world = World::new();
    let source = world.monorepo("source");
    let (bare, checkout) = (world.path("app.git"), world.path("checkout"));
    git(&source, &["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    git(&bare, &["worktree", "add", "-q", checkout.to_str().unwrap(), "main"]);
    let mut service = world.service();
    service.add_project(&checkout.join("packages/web"), false).unwrap();
    write(&checkout.join("packages/web/draft.txt"), "only here");
    let Owner::Workspace(id) = service.owner_of(&checkout.join("packages")).unwrap() else { panic!("no owner") };

    // When
    let archive = service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let is_gone = !checkout.exists();
    service.restore(&archive).unwrap();

    // Then
    assert!(is_gone);
    assert_eq!(std::fs::read_to_string(checkout.join("packages/web/draft.txt")).unwrap(), "only here");
    assert_eq!(git(&checkout, &["branch", "--show-current"]), "main");
}

/// The file system no longer tells how the name of a deleted folder was written, and git writes it in its own way.
#[cfg(target_os = "macos")]
#[rstest]
#[case::composed("caf\u{e9}/Packages/web")]
#[case::decomposed("cafe\u{301}/Packages/web")]
#[case::other_letter_case("CAFE\u{301}/packages/WEB")]
fn given_deleted_worktree_with_an_accent_when_named_in_another_way_then_it_is_the_same_workspace(#[case] dir: &str) {
    // Given
    let world = World::new();
    let repo = world.monorepo("app");
    let linked = world.path("linked/cafe\u{301}");
    std::fs::create_dir_all(&linked).unwrap();
    git(&repo, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    let mut service = world.service();
    let project = service.add_project(&repo, false).unwrap();
    let id = service.all().iter().find(|w| w.path.as_path() == linked).unwrap().id.clone();
    std::fs::remove_dir_all(&linked).unwrap();

    // When
    service.refresh(&project).unwrap();
    let owner = service.owner_of(&world.path("linked").join(dir)).unwrap();
    let removed = service.remove(&id, RemovalMode::Delete, &[Blocker::MissingFolder]).map(|_| service.all().len());

    // Then
    assert_eq!(owner, Owner::Workspace(id));
    assert_eq!(removed.unwrap(), 1);
}

#[test]
fn given_folder_project_when_its_folder_is_deleted_and_made_again_then_it_is_missing_only_in_between() {
    // Given
    let world = World::new();
    write(&world.path("notes/a.txt"), "x");
    let mut service = world.service();
    let project = service.add_project(&world.path("notes"), true).unwrap();
    std::fs::remove_dir_all(world.path("notes")).unwrap();

    // When
    service.refresh(&project).unwrap();
    let without = (service.all()[0].present, owner_path(&service, world.path("notes/deep")));
    write(&world.path("notes/a.txt"), "x");
    service.refresh(&project).unwrap();

    // Then
    assert_eq!(without, (false, world.path("notes")));
    assert!(service.all()[0].present);
}
