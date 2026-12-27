//! What all worktrees of a project have changed, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use support::World;

/// A folder deep inside of a worktree.
fn deep(world: &World, name: &str) -> String {
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    let mut trees = state["workspaces"].as_array().unwrap().iter();
    let tree = trees.find(|tree| tree["name"] == name).unwrap();
    format!("{}/packages/web", tree["path"].as_str().unwrap())
}

fn write(world: &World, name: &str, file: &str, text: &str) {
    std::fs::write(format!("{}/{file}", deep(world, name)), text).unwrap();
}

/// A project whose default branch has a class, with these worktrees.
fn world(names: &[&str]) -> World {
    let world = World::new();
    world.kw("app", &["project", "add"]);
    let shop = world.path("app/packages/web/shop.py");
    std::fs::write(shop, "class Order:\n    def pay(self): return 1\n\n\n    def cancel(self): return 1\n").unwrap();
    world.git("app", &["add", "-A"]);
    world.git("app", &["commit", "-qm", "shop"]);
    for name in names {
        world.kw("app", &["worktree", "create", name]);
    }
    world
}

const PAY: &str = "class Order:\n    def pay(self, card): return 1\n\n\n    def cancel(self): return 1\n";
const CANCEL: &str = "class Order:\n    def pay(self): return 1\n\n\n    def cancel(self, why): return 1\n";
const OTHER_PAY: &str = "class Order:\n    def pay(self, cash): return 1\n\n\n    def cancel(self): return 1\n";

/// Three worktrees: two change the same method, and one another method. Then the default branch goes on.
fn busy() -> World {
    let world = world(&["card", "cash", "why"]);
    write(&world, "card", "shop.py", PAY);
    write(&world, "cash", "shop.py", OTHER_PAY);
    write(&world, "why", "shop.py", CANCEL);
    write(&world, "why", "new.py", "class Why:\n    pass\n");
    std::fs::write(world.path("app/packages/web/later.py"), "class Later:\n    pass\n").unwrap();
    world.git("app", &["add", "-A"]);
    world.git("app", &["commit", "-qm", "later"]);
    world
}

#[test]
fn given_worktrees_with_changes_when_listing_those_of_all_then_shared_files_come_first_and_not_the_default_branch() {
    // Given
    let world = busy();

    // When
    let text = world.kw(&deep(&world, "why"), &["changes", "--all"]);

    // Then
    let expected = "since each left main:\n\
        packages/web/shop.py  conflict: card and cash\n  M card  +1 -1\n  M cash  +1 -1\n  M why  +1 -1\n\
        packages/web/new.py\n  U why  +2 -0";
    assert_eq!(text, expected);
}

#[test]
fn given_class_that_several_worktrees_change_when_listing_the_classes_of_all_then_it_is_there_once_with_their_names() {
    // Given
    let world = busy();

    // When
    let text = world.kw("app/packages/web", &["classes", "--all"]);

    // Then
    let expected = "since each left main:\n\
        ~ packages/web/shop/Order  packages/web/shop.py:1  card, cash, why\n  \
        ~ pay(card)  (was pay())  card\n  ~ pay(cash)  (was pay())  cash\n  ~ cancel(why)  (was cancel())  why\n\
        + packages/web/new/Why  packages/web/new.py:1  why\n";
    assert!(text.starts_with(expected), "{text}");
    assert!(!text.contains("Later"), "{text}");
}

#[test]
fn given_worktree_that_cannot_be_read_when_listing_those_of_all_then_it_is_named_and_the_others_are_there() {
    // Given
    let world = busy();
    let broken = std::path::PathBuf::from(deep(&world, "cash")).join("../../.git");
    std::fs::write(broken, "gitdir: /nowhere\n").unwrap();

    // When
    let files = world.kw("app", &["changes", "--all"]);
    let classes = world.kw("app", &["classes", "--all"]);

    // Then
    let shared = "since each left main:\npackages/web/shop.py  no conflict\n  M card  +1 -1\n  M why  +1 -1\n";
    assert!(files.starts_with(shared), "{files}");
    assert!(classes.contains("shop.py:1  card, why\n"), "{classes}");
    assert!([files, classes].iter().all(|text| text.contains("\ncash could not be looked at: ")));
}

#[test]
fn given_worktrees_without_changes_when_listing_those_of_all_then_it_says_so() {
    // Given
    let world = world(&["card"]);

    // When
    let texts = ["changes", "classes"].map(|what| world.kw("app", &[what, "--all"]));

    // Then
    let expected =
        ["no worktree has changed anything since it left main", "no class has changed since the worktrees left main"];
    assert_eq!(texts, expected);
}
