//! Source control through a real daemon.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::process::Command;

use kw_app::api::{Edit, FileName, Look, Reply, Request};
use kw_core::classes::{ClassAnswer, ClassQuery};
use kw_core::id::WorkspaceId;
use kw_core::source_control::{Comparison, Content, Versions};
use support::{World, isolated};

fn git(world: &World, dir: &str, args: &[&str]) -> String {
    let mut git = Command::new("git");
    isolated(&mut git, &world.path(""));
    let output = git.current_dir(world.path(dir)).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// A project with an extra worktree, and the id and folder of that.
fn world_with_worktree() -> (World, WorkspaceId, String) {
    let world = World::new();
    git(&world, "app", &["config", "user.name", "t"]);
    git(&world, "app", &["config", "user.email", "t@example.invalid"]);
    world.kw("app", &["project", "add"]);
    let made = world.kw("app", &["--json", "worktree", "create", "fix"]);
    let made: serde_json::Value = serde_json::from_str(&made).unwrap();
    let home = world.path("").display().to_string();
    let dir = made["value"]["path"].as_str().unwrap().strip_prefix(&home).unwrap().trim_start_matches('/').to_owned();
    let id = WorkspaceId::new(made["value"]["id"].as_str().unwrap());
    (world, id, dir)
}

fn edit(world: &World, workspace: &WorkspaceId, edit: Edit) -> Result<Reply, String> {
    let request = Request::Edit { workspace: workspace.clone(), edit };
    world.client().request(&request).map_err(|e| e.to_string())
}

fn class_names(world: &World, workspace: WorkspaceId) -> Vec<String> {
    let look = Look::Classes { query: ClassQuery::Names };
    match world.client().request(&Request::Look { workspace, look }).unwrap() {
        Reply::Classes(ClassAnswer::Names(names)) => names.into_iter().map(|it| it.name).collect(),
        other => panic!("{other:?}"),
    }
}

fn stage(path: &str) -> Edit {
    Edit::Stage { files: vec![FileName(path.into())] }
}

#[test]
fn given_changes_in_a_linked_worktree_when_asked_from_a_deep_subfolder_then_those_of_that_worktree_are_shown() {
    // Given
    let (world, _, dir) = world_with_worktree();
    std::fs::write(world.path(&dir).join("packages/web/main.ts"), "one\ntwo\n").unwrap();
    std::fs::write(world.path(&dir).join("new.ts"), "new\n").unwrap();
    git(&world, &dir, &["add", "new.ts"]);

    // When
    let changes = world.kw(&format!("{dir}/packages/web"), &["changes"]);
    let in_main = world.kw("app/packages/web", &["changes"]);
    git(&world, &dir, &["commit", "-qm", "new"]);
    let since = world.kw(&format!("{dir}/packages/web"), &["changes", "--since"]);

    // Then
    assert_eq!(changes, "changes\n  M packages/web/main.ts  +1 -0\nstaged\n  A new.ts  +1 -0");
    assert_eq!(in_main, "nothing has changed");
    assert_eq!(since, "A new.ts  +1 -0\n  M packages/web/main.ts  +1 -0");
}

#[test]
fn given_changed_class_in_a_linked_worktree_when_asked_from_a_deep_subfolder_then_its_members_and_relations_are_told() {
    // Given
    let (world, id, dir) = world_with_worktree();
    let file = world.path(&dir).join("packages/web/shop.ts");
    std::fs::write(&file, "export class Line {}\nexport class Order {\n  total = 0;\n}\n").unwrap();
    git(&world, &dir, &["add", "."]);
    git(&world, &dir, &["commit", "-qm", "shop"]);
    std::fs::write(&file, "export class Line {}\nexport class Order {\n  lines: Line[] = [];\n}\n").unwrap();

    // When
    let from_below = format!("{dir}/packages/web");
    let changes = world.kw(&from_below, &["classes"]);
    let since = world.kw(&from_below, &["classes", "--since"]);
    let in_main = world.kw("app/packages/web", &["classes"]);
    let names = class_names(&world, id);

    // Then
    let lines: Vec<_> = changes.lines().map(str::trim).collect();
    assert_eq!(lines[1..], ["+ lines: Line[]", "- total", "+ holds packages/web/shop/Line [*]"], "{changes}");
    assert!(lines[0].starts_with("~ packages/web/shop/Order"), "{changes}");
    assert!(since.contains("+ packages/web/shop/Line") && since.contains("+ packages/web/shop/Order"), "{since}");
    assert_eq!(in_main, "no class has changed");
    assert!(["Line", "Order"].iter().all(|name| names.contains(&(*name).to_owned())), "{names:?}");
}

#[test]
fn given_staged_file_when_committing_then_the_new_commit_is_known_everywhere() {
    // Given
    let (world, id, dir) = world_with_worktree();
    std::fs::write(world.path(&dir).join("new.ts"), "new\n").unwrap();
    let comparison = Comparison::Staged;
    let look = Look::Versions { path: "new.ts".into(), original: None, comparison };

    // When
    edit(&world, &id, stage("new.ts")).unwrap();
    let versions = world.client().request(&Request::Look { workspace: id.clone(), look }).unwrap();
    edit(&world, &id, Edit::Commit { message: "add it".into() }).unwrap();
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "worktree", "list"])).unwrap();

    // Then
    let expected = Versions { before: Content::Missing, after: Content::Text("new\n".into()) };
    assert_eq!(versions, Reply::Versions(Box::new(expected)));
    let head = git(&world, &dir, &["rev-parse", "HEAD"]);
    assert_eq!(git(&world, &dir, &["log", "-1", "--format=%s"]), "add it");
    let heads: Vec<_> = state.as_array().unwrap().iter().map(|w| w["head"].as_str().unwrap()).collect();
    assert!(heads.contains(&head.as_str()), "{heads:?}");
}

#[test]
fn given_commit_that_still_runs_when_removing_its_worktree_then_it_is_refused_and_the_terminal_goes_on() {
    // Given
    let (world, id, dir) = world_with_worktree();
    let terminal = world.id(&dir, &["terminal", "create"]);
    std::fs::write(world.path(&dir).join("new.ts"), "new\n").unwrap();
    edit(&world, &id, stage("new.ts")).unwrap();
    let hook = world.path("app/.git/hooks/pre-commit");
    let home = world.path("");
    let script =
        format!("#!/bin/sh\ntouch '{0}/started'\nuntil [ -e '{0}/go' ]; do sleep 0.05; done\n", home.display());
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    // When
    let (committed, refusal) = std::thread::scope(|scope| {
        let commit = scope.spawn(|| edit(&world, &id, Edit::Commit { message: "slow".into() }));
        world.until("the hook runs", || world.path("started").exists());
        let refusal = world.refusal("", &["worktree", "rm", id.as_str(), "--lose", "uncommitted", "--lose", "running"]);
        std::fs::write(world.path("go"), "").unwrap();
        (commit.join().unwrap(), refusal)
    });

    // Then
    assert!(refusal.contains("try again when that is done"), "{refusal}");
    assert_eq!(committed, Ok(Reply::Done));
    assert_eq!(git(&world, &dir, &["log", "-1", "--format=%s"]), "slow");
    assert!(world.kw("", &["terminal", "list"]).contains(&format!("{terminal}  running")));
}

#[test]
fn given_plain_folder_inside_a_repository_when_looking_at_changes_then_the_repository_is_none_of_its_business() {
    // Given
    let world = World::new();
    std::fs::create_dir(world.path("plain")).unwrap();
    world.kw("plain", &["project", "add", "--folder"]);
    git(&world, "", &["init", "-q", "plain"]);

    // When
    let refusal = world.refusal("plain", &["changes"]);

    // Then
    assert!(refusal.contains("a folder without source control"), "{refusal}");
}
