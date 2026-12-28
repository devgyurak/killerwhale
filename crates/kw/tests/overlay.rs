//! What all worktrees of a project have changed, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use rstest::rstest;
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

/// A world in which git knows who commits. Not every computer lets it guess.
fn signed_world() -> World {
    let world = World::new();
    world.git("app", &["config", "user.name", "t"]);
    world.git("app", &["config", "user.email", "t@example.invalid"]);
    world
}

/// A project whose default branch has a class, with these worktrees.
fn world(names: &[&str]) -> World {
    let world = signed_world();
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

const LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";

#[rstest]
#[case::both_moved(Some("b.txt"), "R two  +0 -0")]
#[case::moved_and_new(None, "U two  +1 -0")]
fn given_file_that_two_worktrees_give_one_name_when_listing_those_of_all_then_it_is_one_and_they_conflict(
    #[case] moved: Option<&str>,
    #[case] expected: &str,
) {
    // Given
    let world = signed_world();
    world.kw("app", &["project", "add"]);
    std::fs::write(world.path("app/packages/web/a.txt"), LINES).unwrap();
    std::fs::write(world.path("app/packages/web/b.txt"), LINES.to_uppercase()).unwrap();
    world.git("app", &["add", "-A"]);
    world.git("app", &["commit", "-qm", "texts"]);
    ["one", "two"].iter().for_each(|name| drop(world.kw("app", &["worktree", "create", name])));
    world.git(&deep(&world, "one"), &["mv", "a.txt", "c.txt"]);
    write(&world, "two", "c.txt", "new\n");
    moved.iter().for_each(|from| world.git(&deep(&world, "two"), &["mv", "-f", from, "c.txt"]));

    // When
    let text = world.kw("app", &["changes", "--all"]);

    // Then
    let head = "since each left main:\npackages/web/c.txt  conflict: one and two\n  R one  +0 -0\n  ";
    let rest = text.strip_prefix(head).unwrap_or_else(|| panic!("{text}"));
    assert_eq!(rest, expected);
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
fn given_class_that_one_worktree_moves_and_another_changes_when_listing_then_it_is_shown_where_it_is_now() {
    // Given
    let world = world(&["card", "tidy"]);
    write(&world, "card", "shop.py", PAY);
    let (from, to) = (format!("{}/shop.py", deep(&world, "tidy")), format!("{}/moved.py", deep(&world, "tidy")));
    std::fs::rename(from, to).unwrap();

    // When
    let text = world.kw("app/packages/web", &["classes", "--all"]);

    // Then
    let expected = "~ packages/web/moved/Order  packages/web/moved.py:1  moved from packages/web/shop  card, tidy\n";
    assert!(text.contains(expected), "{text}");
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
