//! Worktrees whose folder has moved with the folder around it.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use support::{git, git_adapter, write};

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

/// A repository with a submodule in a folder, and a worktree with work in it, in `old/trees/fix`.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    write(&root.join("lib/lib.ts"), "lib\n");
    write(&root.join("app/packages/web/main.ts"), "one\n");
    for place in ["lib", "app"] {
        git(&root.join(place), &["init", "-q", "-b", "main"]);
        git(&root.join(place), &["add", "-A"]);
        git(&root.join(place), &["commit", "-qm", "init"]);
    }
    let app = root.join("app");
    let allowed = ["-c", "protocol.file.allow=always", "submodule"];
    git(&app, &[&allowed[..], &["add", "-q", "../lib", "libs/shared"]].concat());
    git(&app, &["commit", "-qm", "submodule"]);
    git(&app, &["worktree", "add", "-q", "-b", "fix", "../old/trees/fix"]);
    let tree = root.join("old/trees/fix");
    git(&tree, &[&allowed[..], &["update", "-q", "--init"]].concat());
    write(&tree.join("packages/web/main.ts"), "two\n");
    write(&tree.join("libs/shared/new.ts"), "new\n");
    World { _dir: dir, root }
}

impl World {
    fn at(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn follow(&self, worktree: &str) {
        let (old, new) = (self.at("old"), self.at("new"));
        git_adapter().follow_worktree(&self.at(worktree), &[Path::new("/elsewhere"), &old], &new).unwrap();
    }
}

#[test]
fn given_worktree_with_work_in_a_submodule_when_its_folder_has_moved_then_git_works_in_both_as_before() {
    // Given
    let world = world();
    std::fs::rename(world.at("old"), world.at("new")).unwrap();

    // When
    world.follow("new/trees/fix");

    // Then
    let app = world.at("app");
    assert_eq!(git(&app, &["worktree", "prune", "-n", "-v", "--expire=now"]), "");
    let list = git(&app, &["worktree", "list", "--porcelain"]);
    assert!(list.contains(&format!("worktree {}\n", world.at("new/trees/fix").display())), "{list}");
    let web = world.at("new/trees/fix/packages/web");
    assert_eq!(git(&web, &["status", "--porcelain", "--", "."]), "M packages/web/main.ts");
    assert_eq!(git(&world.at("new/trees/fix/libs/shared"), &["status", "--porcelain"]), "?? new.ts");
}

#[test]
fn given_worktree_that_was_followed_when_following_again_then_nothing_changes() {
    // Given
    let world = world();
    std::fs::rename(world.at("old"), world.at("new")).unwrap();
    world.follow("new/trees/fix");
    let config = std::fs::read(world.at("app/.git/worktrees/fix/modules/libs/shared/config")).unwrap();

    // When
    world.follow("new/trees/fix");

    // Then
    assert_eq!(git(&world.at("app"), &["worktree", "prune", "-n", "-v", "--expire=now"]), "");
    assert_eq!(std::fs::read(world.at("app/.git/worktrees/fix/modules/libs/shared/config")).unwrap(), config);
}

#[test]
fn given_left_over_folder_whose_entry_is_that_of_another_worktree_when_following_then_that_one_keeps_it() {
    // Given
    let world = world();
    std::fs::create_dir_all(world.at("old/trees/left")).unwrap();
    std::fs::copy(world.at("old/trees/fix/.git"), world.at("old/trees/left/.git")).unwrap();
    std::fs::rename(world.at("old"), world.at("new")).unwrap();
    world.follow("new/trees/fix");

    // When
    world.follow("new/trees/left");

    // Then
    let list = git(&world.at("app"), &["worktree", "list", "--porcelain"]);
    assert!(list.contains("new/trees/fix\n"), "{list}");
    assert!(!list.contains("new/trees/left"), "{list}");
}

#[test]
fn given_worktree_whose_repository_is_gone_when_following_then_it_is_left_as_it_is() {
    // Given
    let world = world();
    std::fs::rename(world.at("old"), world.at("new")).unwrap();
    std::fs::rename(world.at("app"), world.at("away")).unwrap();

    // When
    world.follow("new/trees/fix");

    // Then
    let web = world.at("new/trees/fix/packages/web/main.ts");
    assert_eq!(std::fs::read_to_string(web).unwrap(), "two\n");
}

#[test]
fn given_somebody_who_reads_the_link_of_git_all_the_time_when_following_then_it_is_never_empty() {
    // Given
    let world = world();
    let (old, new, tree) = (world.at("old"), world.at("new"), world.at("new/trees/fix"));
    std::fs::rename(&old, &new).unwrap();
    std::os::unix::fs::symlink("new", &old).unwrap();
    let app = world.at("app");
    let is_done = std::sync::atomic::AtomicBool::new(false);
    let link = app.join(".git/worktrees/fix/gitdir");

    // When
    let is_whole = std::thread::scope(|scope| {
        let looking = scope.spawn(|| {
            let look = || !std::fs::read(&link).unwrap_or_default().is_empty();
            std::iter::repeat_with(look).take_while(|_| !is_done.load(Ordering::Relaxed)).all(|is_whole| is_whole)
        });
        (0..200).for_each(|_| {
            std::fs::write(app.join("before"), format!("{}/trees/fix/.git\n", old.display())).unwrap();
            std::fs::rename(app.join("before"), &link).unwrap();
            git_adapter().follow_worktree(&tree, &[&old], &new).unwrap();
        });
        is_done.store(true, Ordering::Relaxed);
        looking.join().unwrap()
    });

    // Then
    assert!(is_whole);
    assert_eq!(std::fs::read_to_string(&link).unwrap(), format!("{}/.git\n", tree.display()));
}

#[test]
fn given_worktree_with_relative_links_when_its_folder_has_moved_then_they_stay_relative() {
    // Given
    let world = world();
    let link = world.at("app/.git/worktrees/fix/gitdir");
    write(&link, "../../../../old/trees/fix/.git\n");
    std::fs::rename(world.at("old"), world.at("new")).unwrap();

    // When
    world.follow("new/trees/fix");

    // Then
    assert_eq!(std::fs::read_to_string(link).unwrap(), "../../../../new/trees/fix/.git\n");
}
