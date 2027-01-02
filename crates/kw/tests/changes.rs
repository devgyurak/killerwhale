//! Source control through a real daemon.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::process::Command;

use kw_app::api::{Edit, FileName, Look, Reply, Request};
use kw_core::absence::{PullNews, What};
use kw_core::classes::{ClassAnswer, ClassQuery};
use kw_core::id::WorkspaceId;
use kw_core::pull_request::{Agreed, PullAnswer, PullDraft, PullPlan};
use kw_core::source_control::{Comparison, Content, Distance, Exchange, Versions};
use rstest::rstest;
use support::{World, isolated, write_program};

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
fn given_new_class_without_members_and_with_too_many_types_above_it_when_asked_then_its_file_is_named() {
    // Given
    let (world, _, dir) = world_with_worktree();
    let above = (0..201).map(|at| format!("P{at}")).collect::<Vec<_>>().join(", ");
    std::fs::write(world.path(&dir).join("order.swift"), format!("class Order: {above} {{}}\n")).unwrap();

    // When
    let changes = world.kw(&dir, &["classes"]);

    // Then
    assert!(changes.contains("could not be read completely: order.swift"), "{changes}");
}

#[rstest]
#[case::deleted("notes.txt", "Nothing".to_owned())]
#[case::moved("renamed.swift", "class Order { let total: Int }".to_owned())]
#[case::deleted_beside_more_than_are_shown("many.swift", (0..301).map(|at| format!("class C{at} {{}}\n")).collect())]
fn given_class_with_too_many_types_above_it_when_its_file_is_gone_then_the_file_is_named(
    #[case] later: &str,
    #[case] text: String,
) {
    // Given
    let (world, _, dir) = world_with_worktree();
    let above = (0..201).map(|at| format!("P{at}")).collect::<Vec<_>>().join(", ");
    let file = world.path(&dir).join("order.swift");
    std::fs::write(&file, format!("class Order: {above} {{}}\n")).unwrap();
    git(&world, &dir, &["add", "."]);
    git(&world, &dir, &["commit", "-qm", "order"]);
    std::fs::remove_file(&file).unwrap();
    std::fs::write(world.path(&dir).join(later), text).unwrap();

    // When
    let changes = world.kw(&dir, &["classes"]);

    // Then
    assert!(changes.contains("could not be read completely: order.swift"), "{changes}");
}

#[test]
fn given_class_with_too_many_types_above_it_when_it_leaves_its_file_empty_then_that_file_is_named() {
    // Given
    let (world, _, dir) = world_with_worktree();
    let above = (0..201).map(|at| format!("P{at}")).collect::<Vec<_>>().join(", ");
    let file = world.path(&dir).join("order.swift");
    std::fs::write(&file, format!("class Order: {above} {{}}\n")).unwrap();
    git(&world, &dir, &["add", "."]);
    git(&world, &dir, &["commit", "-qm", "order"]);
    std::fs::write(&file, "").unwrap();
    std::fs::write(world.path(&dir).join("renamed.swift"), "class Order { let total: Int }").unwrap();

    // When
    let changes = world.kw(&dir, &["classes"]);

    // Then
    assert!(changes.contains("could not be read completely: order.swift"), "{changes}");
}

#[test]
fn given_class_that_leaves_a_file_with_an_error_when_another_one_of_its_name_stays_there_then_that_file_is_named() {
    // Given
    let (world, _, dir) = world_with_worktree();
    let of = |name: &str| world.path(&dir).join(name);
    let bill = "namespace bill { class Order { int total; int Pay( { } } }\n";
    std::fs::write(of("all.cs"), format!("namespace shop {{ class Order {{ }} class Keep {{ }} }}\n{bill}")).unwrap();
    git(&world, &dir, &["add", "."]);
    git(&world, &dir, &["commit", "-qm", "order"]);
    std::fs::write(of("all.cs"), format!("namespace shop {{ class Keep {{ }} }}\n{bill}")).unwrap();
    std::fs::write(of("shop.cs"), "namespace shop { class Order { int total; } }\n").unwrap();

    // When
    let changes = world.kw(&dir, &["classes"]);

    // Then
    assert!(changes.contains("could not be read completely: all.cs"), "{changes}");
}

/// The other one has as many types above it, but its file only gets an empty line.
#[test]
fn given_class_that_has_changed_when_another_one_of_its_name_was_not_read_completely_then_that_one_is_not_named() {
    // Given
    let (world, _, dir) = world_with_worktree();
    let above = (0..201).map(|at| format!("P{at}")).collect::<Vec<_>>().join(", ");
    let of = |name: &str| world.path(&dir).join(name);
    std::fs::write(of("other.swift"), format!("class Order: {above} {{}}\n")).unwrap();
    std::fs::write(of("order.ts"), "export class Order {}\n").unwrap();
    git(&world, &dir, &["add", "."]);
    git(&world, &dir, &["commit", "-qm", "order"]);
    std::fs::write(of("other.swift"), format!("class Order: {above} {{}}\n\n")).unwrap();
    std::fs::write(of("order.ts"), "export class Order { total = 0 }\n").unwrap();

    // When
    let changes = world.kw(&dir, &["classes"]);

    // Then
    assert!(changes.contains("total") && !changes.contains("could not be read completely"), "{changes}");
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
    write_program(&hook, &script);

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

/// Two repositories: one to push to, which calls itself one of GitHub, and `gh` that knows one pull request once the file
/// `pull` is there.
fn publish(world: &World) {
    git(world, "", &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    let remote = world.path("remote.git").display().to_string();
    let address = "https://github.com/acme/shop.git";
    git(world, "app", &["remote", "add", "origin", address]);
    // Nothing fetches in here, and what is pushed comes to the one here, so nothing asks the real one.
    world.tool("ssh-to-here", &format!("#!/bin/sh\nexec git receive-pack '{remote}'\n"));
    let ssh = world.path("tools/ssh-to-here").display().to_string();
    git(world, "app", &["config", "core.sshCommand", &format!("'{ssh}'")]);
    git(world, "app", &["config", "ssh.variant", "simple"]);
    git(world, "app", &["config", "remote.origin.pushurl", "git@github.com:acme/shop.git"]);
    git(world, "app", &["push", "-q", "origin", "main"]);
    let found = r#"[{"number":7,"title":"Fix","url":"https://github.com/acme/shop/pull/7","state":"OPEN","baseRefName":"main","headRefOid":"c1","headRepositoryOwner":{"login":"acme"}}]"#;
    let script = format!(
        "#!/bin/sh\ncd '{}'\nprintf '%s\\n' \"$@\" >> gh-args\n[ \"$2\" = create ] && touch pull && echo https://github.com/acme/shop/pull/7 && exit\n[ -e pull ] && echo '{found}' || echo '[]'\n",
        world.path("").display()
    );
    world.tool("gh", &script);
}

fn look(world: &World, workspace: &WorkspaceId, look: Look) -> Reply {
    world.client().request(&Request::Look { workspace: workspace.clone(), look }).unwrap()
}

fn pull_answer(reply: Reply) -> PullAnswer {
    match reply {
        Reply::PullRequest(answer) => answer,
        Reply::PullRequestAt { answer, .. } => answer,
        other => panic!("{other:?}"),
    }
}

fn create(world: &World, workspace: &WorkspaceId, base: &str) -> Result<Reply, String> {
    create_called(world, workspace, base, "Fix it")
}

fn create_called(world: &World, workspace: &WorkspaceId, base: &str, title: &str) -> Result<Reply, String> {
    let (workspace, base, title) = (workspace.clone(), base.to_owned(), title.to_owned());
    let body = String::new();
    let request = Request::CreatePullRequest { workspace, base, title, body, draft: false, push: false, agreed: None };
    world.client().request(&request).map_err(|e| e.to_string())
}

/// What the window would show now.
fn agreed(world: &World, workspace: &WorkspaceId) -> Option<Agreed> {
    let Reply::PullDraft(PullDraft { plan, .. }) = look(world, workspace, Look::PullDraft) else { return None };
    let PullPlan::Possible { from, head, .. } = plan else { return None };
    Some(Agreed { from, head })
}

fn push_and_create(world: &World, workspace: &WorkspaceId, base: &str) -> Result<Reply, String> {
    push_as_agreed(world, workspace, base, agreed(world, workspace))
}

fn push_as_agreed(world: &World, workspace: &WorkspaceId, base: &str, agreed: Option<Agreed>) -> Result<Reply, String> {
    let (workspace, base, title, body) = (workspace.clone(), base.to_owned(), "Fix it".to_owned(), String::new());
    let request = Request::CreatePullRequest { workspace, base, title, body, draft: false, push: true, agreed };
    world.client().request(&request).map_err(|e| e.to_string())
}

/// The workspace of the project's own folder.
fn main_of(world: &World) -> WorkspaceId {
    let list: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "worktree", "list"])).unwrap();
    let main = list.as_array().unwrap().iter().find(|workspace| workspace["is_main"] == true).unwrap();
    WorkspaceId::new(main["id"].as_str().unwrap())
}

/// Everything the remote has.
fn there(world: &World) -> String {
    git(world, "remote.git", &["for-each-ref", "--format=%(refname) %(objectname)"])
}

fn commit(world: &World, dir: &str, name: &str) {
    std::fs::write(world.path(dir).join(name), "new\n").unwrap();
    git(world, dir, &["add", "."]);
    git(world, dir, &["commit", "-qm", name]);
}

/// A worktree called `fix` from the main branch of the project one can push to.
fn world_with_remote() -> (World, WorkspaceId, String) {
    let world = World::new();
    git(&world, "app", &["config", "user.name", "t"]);
    git(&world, "app", &["config", "user.email", "t@example.invalid"]);
    publish(&world);
    world.kw("app", &["project", "add"]);
    let made = world.kw("app", &["--json", "worktree", "create", "fix", "--base", "origin/main"]);
    let made: serde_json::Value = serde_json::from_str(&made).unwrap();
    let dir = made["value"]["path"].as_str().unwrap().to_owned();
    let id = WorkspaceId::new(made["value"]["id"].as_str().unwrap());
    (world, id, dir)
}

/// `gh` that finds nothing, and only once the file `go` is there.
fn slow_to_find(world: &World) {
    let home = world.path("").display().to_string();
    let script = format!(
        "#!/bin/sh\ncd '{home}'\n[ \"$2\" = create ] && echo x >> created && echo https://github.com/acme/shop/pull/7 && exit\ntouch asked\nuntil [ -e go ]; do sleep 0.05; done\necho '[]'\n"
    );
    world.tool("gh", &script);
}

fn commit_and_push(world: &World, dir: &str) {
    git(world, dir, &["commit", "-q", "--allow-empty", "-m", "of an agent"]);
    git(world, dir, &["push", "-q", "origin", "fix"]);
}

fn write_a_file(world: &World, dir: &str) {
    std::fs::write(world.path(dir).join("new.ts"), "new\n").unwrap();
}

#[rstest]
#[case::another_commit(commit_and_push, "the branch has changed since this was asked")]
#[case::file_that_is_not_committed(write_a_file, "commit or discard the changes first")]
fn given_pushed_branch_when_an_agent_goes_on_while_github_is_asked_then_no_pull_request_is_made(
    #[case] go_on: fn(&World, &str),
    #[case] expected: &str,
) {
    // Given
    let (world, id, dir) = world_with_remote();
    commit_and_push(&world, &dir);
    slow_to_find(&world);

    // When
    let refusal = std::thread::scope(|scope| {
        let made = scope.spawn(|| create(&world, &id, "main"));
        world.until("GitHub is asked", || world.path("asked").exists());
        go_on(&world, &dir);
        std::fs::write(world.path("go"), "").unwrap();
        made.join().unwrap().unwrap_err()
    });

    // Then
    assert!(refusal.contains(expected), "{refusal}");
    assert!(!world.path("created").exists());
}

#[test]
fn given_pull_request_that_is_being_made_when_asking_for_another_or_a_removal_then_both_are_refused() {
    // Given
    let (world, id, dir) = world_with_remote();
    commit_and_push(&world, &dir);
    slow_to_find(&world);

    // When
    let (made, second, removal) = std::thread::scope(|scope| {
        let made = scope.spawn(|| create(&world, &id, "main"));
        world.until("GitHub is asked", || world.path("asked").exists());
        let second = create(&world, &id, "main").unwrap_err();
        let removal = world.refusal("", &["worktree", "rm", id.as_str()]);
        std::fs::write(world.path("go"), "").unwrap();
        (made.join().unwrap(), second, removal)
    });

    // Then
    assert_eq!(made, Ok(Reply::Text("https://github.com/acme/shop/pull/7".into())));
    assert!(second.contains("a pull request is being made"), "{second}");
    assert!(removal.contains("a pull request is being made"), "{removal}");
    assert_eq!(std::fs::read_to_string(world.path("created")).unwrap(), "x\n");
    assert!(std::path::Path::new(&dir).exists());
}

#[test]
fn given_pushed_branch_when_creating_a_pull_request_then_there_is_one_and_never_a_second_one() {
    // Given
    let (world, id, dir) = world_with_remote();
    std::fs::write(std::path::Path::new(&dir).join("packages/web/new.ts"), "new\n").unwrap();

    // When
    let unpublished = look(&world, &id, Look::PullRequest);
    let dirty = create(&world, &id, "main").unwrap_err();
    edit(&world, &id, stage("packages/web/new.ts")).unwrap();
    edit(&world, &id, Edit::Commit { message: "Add it\n\nSo that it is there.".into() }).unwrap();
    let unpushed = create(&world, &id, "main").unwrap_err();
    edit(&world, &id, Edit::Exchange { exchange: Exchange::Push }).unwrap();
    let none = look(&world, &id, Look::PullRequest);
    let draft = look(&world, &id, Look::PullDraft);
    let into_itself = create(&world, &id, "fix").unwrap_err();
    let made = create(&world, &id, "main").unwrap();
    let again = create(&world, &id, "main").unwrap_err();
    let found = look(&world, &id, Look::PullRequest);

    // Then
    let nothing = [PullAnswer::Unpublished, PullAnswer::None];
    assert_eq!([unpublished, none].map(pull_answer), nothing);
    assert!(dirty.contains("commit or discard") && unpushed.contains("push the branch first"), "{dirty} {unpushed}");
    assert!(into_itself.contains("into itself"), "{into_itself}");
    let head = Some(git(&world, &dir, &["rev-parse", "HEAD"]));
    let plan = PullPlan::Possible { into: "acme/shop".into(), from: "fix".into(), needs_push: false, head };
    let text = PullDraft { title: "Add it".into(), body: "So that it is there.".into(), base: "main".into(), plan };
    assert_eq!(draft, Reply::PullDraft(text));
    assert_eq!(made, Reply::Text("https://github.com/acme/shop/pull/7".into()));
    assert!(again.contains("there is one already: https://github.com/acme/shop/pull/7"), "{again}");
    assert!(format!("{found:?}").contains("number: 7"), "{found:?}");
    let args = std::fs::read_to_string(world.path("gh-args")).unwrap();
    assert_eq!(args.lines().filter(|arg| *arg == "create").count(), 1, "{args}");
    let created = args.split_once("create\n").and_then(|(_, rest)| rest.split("\npr\n").next());
    assert!(created.is_some_and(|args| args.contains("--head=fix\n")), "{args}");
}

#[test]
fn given_branch_that_is_not_what_the_remote_has_when_creating_a_pull_request_then_it_says_what_to_do_first() {
    // Given
    let (world, id, dir) = world_with_remote();
    commit(&world, &dir, "one");
    edit(&world, &id, Edit::Exchange { exchange: Exchange::Push }).unwrap();

    // When
    let nameless = create_called(&world, &id, "main", " ").unwrap_err();
    commit(&world, &dir, "two");
    let ahead = create(&world, &id, "main").unwrap_err();
    edit(&world, &id, Edit::Exchange { exchange: Exchange::Push }).unwrap();
    git(&world, &dir, &["checkout", "-q", "-B", "fix", "HEAD~1"]);
    let behind = create(&world, &id, "main").unwrap_err();
    git(&world, &dir, &["branch", "-qm", "other"]);
    git(&world, &dir, &["branch", "--unset-upstream"]);
    let alone = create(&world, &id, "main").unwrap_err();

    // Then
    assert!(nameless.contains("the title is empty"), "{nameless}");
    assert!(ahead.contains("push the commits first"), "{ahead}");
    assert!(behind.contains("pull first"), "{behind}");
    assert!(alone.contains("push the branch first"), "{alone}");
    let args = std::fs::read_to_string(world.path("gh-args")).unwrap_or_default();
    assert!(!args.lines().any(|arg| arg == "create"), "{args}");
}

#[test]
fn given_branch_that_was_not_pushed_when_pushing_and_creating_then_both_happen() {
    // Given
    let (world, id, dir) = world_with_remote();
    commit(&world, &dir, "one");

    // When
    let draft = look(&world, &id, Look::PullDraft);
    let made = push_and_create(&world, &id, "main");

    // Then
    let Reply::PullDraft(PullDraft { plan, .. }) = draft else { panic!("{draft:?}") };
    let head = git(&world, &dir, &["rev-parse", "HEAD"]);
    let (into, from) = ("acme/shop".into(), "fix".into());
    assert_eq!(plan, PullPlan::Possible { into, from, needs_push: true, head: Some(head.clone()) });
    assert_eq!(made, Ok(Reply::Text("https://github.com/acme/shop/pull/7".into())));
    assert!(there(&world).contains(&format!("refs/heads/fix {head}")), "{}", there(&world));
}

/// What was pushed cannot be taken back, least of all from the main branch.
#[test]
fn given_something_in_the_way_when_pushing_and_creating_then_nothing_is_pushed() {
    // Given
    let (world, id, dir) = world_with_remote();
    commit(&world, &dir, "one");
    commit(&world, "app", "of an agent");
    git(&world, "app", &["branch", "-q", "--set-upstream-to=origin/main"]);
    let main = main_of(&world);
    let before = there(&world);

    // When
    let into_itself = push_and_create(&world, &main, "main").unwrap_err();
    std::fs::write(world.path("pull"), "").unwrap();
    let twice = push_and_create(&world, &id, "main").unwrap_err();
    world.tool("gh", "#!/bin/sh\necho 'please run:  gh auth login' >&2\nexit 4\n");
    let signed_out = push_and_create(&world, &id, "main").unwrap_err();

    // Then
    assert!(into_itself.contains("into itself"), "{into_itself}");
    assert!(twice.contains("there is one already"), "{twice}");
    assert!(signed_out.contains("gh auth login"), "{signed_out}");
    assert_eq!(there(&world), before);
}

/// Each of these is refused by GitHub, too, but only after the push.
#[rstest]
#[case::remote_name("origin/main", "into itself")]
#[case::full_name(" refs/heads/main ", "into itself")]
#[case::name_in_the_remote("refs/remotes/origin/main", "into itself")]
#[case::other_letter_case("Main", "into itself")]
#[case::name_of_the_default_branch("HEAD", "acme/shop has no branch \"HEAD\"")]
#[case::default_branch_of_the_remote("origin/HEAD", "acme/shop has no branch \"origin/HEAD\"")]
#[case::default_branch_in_full("refs/remotes/origin/HEAD", "acme/shop has no branch")]
#[case::typing_error("origin/mian", "if it is new, run \"git fetch origin mian:refs/remotes/origin/mian\"")]
#[case::pattern("*", "acme/shop has no branch \"*\"")]
#[case::nothing(" ", "acme/shop has no branch \"\"")]
fn given_main_branch_when_its_base_is_written_in_another_way_then_nothing_is_pushed(
    #[case] base: &str,
    #[case] expected: &str,
) {
    // Given
    let (world, ..) = world_with_remote();
    commit(&world, "app", "of an agent");
    git(&world, "app", &["branch", "-q", "--set-upstream-to=origin/main"]);
    // As a clone has it.
    git(&world, "app", &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
    let (main, before) = (main_of(&world), there(&world));

    // When
    let refusal = push_and_create(&world, &main, base).unwrap_err();

    // Then
    assert!(refusal.contains(expected), "{refusal}");
    assert_eq!(there(&world), before);
}

#[rstest]
#[case::remote_name("origin/main")]
#[case::full_name("refs/remotes/origin/main")]
fn given_base_with_the_name_of_the_remote_when_creating_then_github_hears_only_the_branch(#[case] base: &str) {
    // Given
    let (world, id, dir) = world_with_remote();
    commit(&world, &dir, "one");

    // When
    push_and_create(&world, &id, base).unwrap();

    // Then
    let args = std::fs::read_to_string(world.path("gh-args")).unwrap();
    assert!(args.lines().any(|arg| arg == "--base=main"), "{args}");
}

#[test]
fn given_branch_that_changed_since_the_user_agreed_when_creating_then_nothing_is_pushed() {
    // Given
    let (world, id, dir) = world_with_remote();
    let without_commits = push_and_create(&world, &id, "main").unwrap_err();
    commit(&world, &dir, "one");
    let (seen, before) = (agreed(&world, &id), there(&world));

    // When
    let blind = push_as_agreed(&world, &id, "main", None).unwrap_err();
    commit(&world, &dir, "of an agent");
    let more = push_as_agreed(&world, &id, "main", seen).unwrap_err();
    let seen = agreed(&world, &id);
    git(&world, &dir, &["switch", "-qc", "secret"]);
    let other = push_as_agreed(&world, &id, "main", seen).unwrap_err();

    // Then
    assert!(without_commits.contains("no commit that main does not have"), "{without_commits}");
    assert!([blind, more, other].iter().all(|refusal| refusal.contains("has changed since this was asked")));
    assert_eq!(there(&world), before);
}

/// The usual fork, whose changes go to the project it comes from.
#[test]
fn given_fork_when_drafting_and_creating_then_it_is_told_where_the_request_goes() {
    // Given
    let (world, id, dir) = world_with_remote();
    commit(&world, &dir, "one");
    // Only where it is pushed to tells whose it is.
    git(&world, "app", &["remote", "set-url", "--push", "origin", "git@github.com:me/shop.git"]);
    git(&world, "app", &["remote", "add", "upstream", "https://github.com/acme/shop.git"]);
    git(&world, "app", &["update-ref", "refs/remotes/upstream/main", "main"]);
    world.kw("app", &["project", "refresh", &world.id("app", &["project", "list"])]);

    // When
    let draft = look(&world, &id, Look::PullDraft);
    push_and_create(&world, &id, "main").unwrap();

    // Then
    let Reply::PullDraft(PullDraft { plan, .. }) = draft else { panic!("{draft:?}") };
    let head = Some(git(&world, &dir, &["rev-parse", "HEAD"]));
    assert_eq!(plan, PullPlan::Possible { into: "acme/shop".into(), from: "me:fix".into(), needs_push: true, head });
    let args = std::fs::read_to_string(world.path("gh-args")).unwrap();
    let created = args.split_once("create\n").unwrap().1;
    assert!(created.contains("--repo=github.com/acme/shop\n") && created.contains("--head=me:fix\n"), "{args}");
}

#[test]
fn given_branch_that_goes_to_another_host_when_creating_then_nobody_of_that_name_on_github_is_taken_for_its_owner() {
    // Given
    let (world, id, dir) = world_with_remote();
    commit(&world, &dir, "one");
    git(&world, "app", &["remote", "set-url", "origin", "https://gitlab.com/bob/shop.git"]);
    git(&world, "app", &["remote", "set-url", "--push", "origin", "git@gitlab.com:bob/shop.git"]);
    git(&world, "app", &["remote", "add", "upstream", "https://github.com/acme/shop.git"]);
    world.kw("app", &["project", "refresh", &world.id("app", &["project", "list"])]);

    // When
    let refusal = push_and_create(&world, &id, "main").unwrap_err();

    // Then
    assert!(refusal.contains("pushed to origin, which is not on github.com"), "{refusal}");
}

#[test]
fn given_base_on_a_remote_when_merging_it_then_what_is_new_there_is_fetched_first() {
    // Given
    let (world, id, dir) = world_with_remote();
    let remote = world.path("remote.git").display().to_string();
    git(&world, "app", &["remote", "set-url", "origin", &remote]);
    git(&world, "", &["clone", "-q", &remote, "theirs"]);
    std::fs::write(world.path("theirs/theirs.txt"), "t\n").unwrap();
    git(&world, "theirs", &["add", "."]);
    git(&world, "theirs", &["-c", "user.name=o", "-c", "user.email=o@example.invalid", "commit", "-qm", "theirs"]);
    git(&world, "theirs", &["push", "-q", "origin", "main"]);

    // When
    let base = distance(look(&world, &id, Look::Digest)).map(|distance| distance.base);
    edit(&world, &id, Edit::MergeBase).unwrap();

    // Then
    assert_eq!(base.as_deref(), Some("refs/remotes/origin/main"));
    assert!(std::path::Path::new(&dir).join("theirs.txt").exists());
}

#[test]
fn given_project_elsewhere_when_asking_for_its_pull_request_then_gh_is_not_asked() {
    // Given
    let (world, id, _) = world_with_worktree();
    world.tool("gh", &format!("#!/bin/sh\ntouch '{}'\n", world.path("asked").display()));

    // When
    let answer = look(&world, &id, Look::PullRequest);

    // Then
    assert_eq!(pull_answer(answer), PullAnswer::Elsewhere);
    assert!(!world.path("asked").exists());
}

fn distance(reply: Reply) -> Option<Distance> {
    let Reply::Digest(digest) = reply else { panic!("{reply:?}") };
    digest.distance
}

#[test]
fn given_new_commit_in_the_base_when_merging_it_then_the_worktree_has_it_and_the_digest_and_list_know() {
    // Given
    let (world, id, dir) = world_with_worktree();
    std::fs::write(world.path("app/main.txt"), "m\n").unwrap();
    git(&world, "app", &["add", "."]);
    git(&world, "app", &["commit", "-qm", "main"]);

    // When
    let before = distance(look(&world, &id, Look::Digest)).map(|distance| distance.behind);
    edit(&world, &id, Edit::MergeBase).unwrap();
    let after = distance(look(&world, &id, Look::Digest)).map(|distance| distance.behind);

    // Then
    assert_eq!((before, after), (Some(1), Some(0)));
    assert!(world.path(&dir).join("main.txt").exists());
    let head = git(&world, &dir, &["rev-parse", "HEAD"]);
    assert!(world.kw("", &["--json", "worktree", "list"]).contains(&head));
}

/// Two changes that are close together are often told as one, so one project would prove little.
#[test]
fn given_group_when_adding_projects_to_it_then_nobody_is_told_of_one_without_the_group() {
    // Given
    let world = World::new();
    world.kw("", &["status"]);
    let mut states = world.client().subscribe().unwrap();
    let folders: Vec<_> = (0..12).map(|at| world.path(&format!("plain/{at}"))).collect();
    folders.iter().for_each(|folder| std::fs::create_dir_all(folder).unwrap());

    // When
    folders.iter().for_each(|folder| {
        let request = Request::AddProject { path: folder.clone(), as_folder: true, group: Some("Work".into()) };
        world.client().request(&request).unwrap();
    });
    let mut told = Vec::new();
    let all = std::iter::from_fn(|| states.recv().ok()).find(|state| {
        told.extend(state.projects.iter().map(|project| project.group.clone()));
        state.projects.len() == 12
    });

    // Then
    assert!(all.is_some());
    assert_eq!(told.iter().filter(|group| group.as_deref() != Some("Work")).count(), 0);
}

/// GitHub has merged what is here.
fn merge_there(world: &World, dir: &str) {
    let head = git(world, dir, &["rev-parse", "HEAD"]);
    let merged = format!(
        r#"[{{"number":7,"title":"Fix","url":"https://github.com/acme/shop/pull/7","state":"MERGED","baseRefName":"main","headRefOid":"{head}","headRepositoryOwner":{{"login":"acme"}}}}]"#
    );
    world.tool("gh", &format!("#!/bin/sh\necho '{merged}'\n"));
}

fn news(world: &World) -> serde_json::Value {
    let state: serde_json::Value = serde_json::from_str(&world.kw("", &["--json", "status"])).unwrap();
    state["news"]["events"].as_array().unwrap().iter().map(|event| event["what"].clone()).collect()
}

fn world_with_pull() -> (World, WorkspaceId, String) {
    let (world, id, dir) = world_with_remote();
    commit_and_push(&world, &dir);
    create(&world, &id, "main").unwrap();
    assert!(format!("{:?}", look(&world, &id, Look::PullRequest)).contains("state: Open"));
    (world, id, dir)
}

#[test]
fn given_open_pull_request_when_it_is_merged_and_its_branch_deleted_then_github_is_still_asked_and_that_is_told() {
    // Given
    let (world, id, dir) = world_with_pull();

    // When
    merge_there(&world, &dir);
    git(&world, &dir, &["push", "-q", "origin", "--delete", "fix"]);
    let answers = [look(&world, &id, Look::PullRequest), look(&world, &id, Look::PullRequest)];

    // Then
    assert!(answers.iter().all(|answer| format!("{answer:?}").contains("state: Merged")), "{answers:?}");
    assert_eq!(news(&world), serde_json::json!([{"pull": "merged"}]));
}

#[test]
fn given_pull_request_answer_with_news_when_asking_then_its_revision_covers_the_new_state_event() {
    // Given
    let (world, id, dir) = world_with_pull();
    merge_there(&world, &dir);
    git(&world, &dir, &["push", "-q", "origin", "--delete", "fix"]);
    let Reply::State(before) = world.client().request(&Request::State).unwrap() else { panic!() };

    // When
    let answer = look(&world, &id, Look::PullRequest);
    let Reply::State(after) = world.client().request(&Request::State).unwrap() else { panic!() };

    // Then
    let Reply::PullRequestAt { revision, .. } = answer else { panic!("{answer:?}") };
    assert!(revision > before.revision);
    assert!(after.revision >= revision);
    assert!(after.news.events.iter().any(|event| matches!(event.what, What::Pull(PullNews::Merged))));
}

#[test]
fn given_open_pull_request_when_the_worktree_goes_to_a_new_branch_and_back_then_nothing_has_happened_to_it() {
    // Given
    let (world, id, dir) = world_with_pull();

    // When
    git(&world, &dir, &["checkout", "-q", "-b", "next"]);
    let next = look(&world, &id, Look::PullRequest);
    git(&world, &dir, &["checkout", "-q", "--detach"]);
    let none = look(&world, &id, Look::PullRequest);
    git(&world, &dir, &["checkout", "-q", "fix"]);
    let back = look(&world, &id, Look::PullRequest);

    // Then
    assert_eq!([next, none].map(pull_answer), [PullAnswer::Unpublished, PullAnswer::Unpublished]);
    assert!(format!("{back:?}").contains("state: Open"), "{back:?}");
    assert_eq!(news(&world), serde_json::json!([]));
}
