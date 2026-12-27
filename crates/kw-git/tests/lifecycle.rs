//! Creating, removing, archiving and restoring worktrees in real repositories.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::{Path, PathBuf};

use kw_app::ports::{Git, NewWorktree};
use kw_app::workspaces::{CreateWorktree, WorkspaceError, Workspaces};
use kw_core::archive::Archive;
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::path::CanonicalPath;
use kw_core::removal::{Blocker, Known, RemovalMode};
use rstest::rstest;
use support::{World, git, git_adapter, read, write};

struct Setup {
    world: World,
    repo: PathBuf,
    service: Workspaces,
    project: ProjectId,
}

fn setup() -> Setup {
    let world = World::new();
    let repo = world.monorepo("app");
    let mut service = world.service();
    let project = service.add_project(&repo, false).unwrap();
    Setup { world, repo, service, project }
}

impl Setup {
    fn create(&mut self, name: &str) -> (WorkspaceId, PathBuf) {
        let request = CreateWorktree { name: name.into(), ..Default::default() };
        let id = self.service.create_worktree(&self.project, &request).unwrap();
        let path = self.service.workspace(&id).unwrap().path.as_path().to_path_buf();
        (id, path)
    }
}

fn blocked<T: std::fmt::Debug>(result: Result<T, WorkspaceError>) -> Vec<Blocker> {
    let Err(WorkspaceError::Blocked(blockers)) = result else { panic!("expected a refusal, got {result:?}") };
    blockers
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
}

/// Number of hidden entries, such as what an archive keeps.
fn hidden(dir: &Path) -> usize {
    let entries = std::fs::read_dir(dir).unwrap();
    entries.filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().starts_with('.')).count()
}

/// Makes the worktree of an archive the way a restore does that is cut off right after the checkout.
fn cut_off_restore(s: &Setup, path: &Path) {
    let snapshot = &s.service.archives()[0].snapshot;
    std::fs::write(s.repo.join(format!(".git/killerwhale-restoring-{}", snapshot.work)), path.to_str().unwrap())
        .unwrap();
    git(&s.repo, &["worktree", "add", "-q", path.to_str().unwrap(), "fix"]);
}

fn status(dir: &Path) -> String {
    git(dir, &["status", "--porcelain", "-uall"])
}

#[test]
fn given_remote_with_a_short_name_for_its_address_when_refreshing_then_the_owner_is_known() {
    // Given
    let mut s = setup();
    let before = s.service.project(&s.project).unwrap().forge.clone();
    git(&s.repo, &["config", "url.https://github.com/.insteadOf", "gh:"]);
    git(&s.repo, &["remote", "add", "origin", "gh:acme/shop.git"]);

    // When
    s.service.refresh(&s.project).unwrap();

    // Then
    let forge = s.service.project(&s.project).unwrap().forge.clone().unwrap();
    assert_eq!(before, None);
    assert_eq!((forge.host.as_str(), forge.owner.as_str()), ("github.com", "acme"));
}

#[test]
fn given_group_when_adding_folders_to_it_then_new_and_known_projects_are_in_it_and_without_one_they_stay() {
    // Given
    let mut s = setup();
    let other = s.world.monorepo("other");

    // When
    let new = s.service.add_project_to(&other.join("packages/web"), false, Some(" Work ")).unwrap();
    let known = s.service.add_project_to(&s.repo.join("packages/web"), false, Some("Work")).unwrap();
    s.service.add_project(&other, false).unwrap();

    // Then
    let again = s.world.service();
    let groups = [&new, &known].map(|id| again.project(id).unwrap().group.clone());
    assert_eq!((known, groups), (s.project, [Some("Work".to_owned()), Some("Work".to_owned())]));
}

#[test]
fn given_project_in_a_group_when_refreshing_and_starting_again_then_it_is_still_there() {
    // Given
    let mut s = setup();

    // When
    s.service.group_project(&s.project, Some(" Work ")).unwrap();
    s.service.refresh(&s.project).unwrap();
    let again = s.world.service();
    let kept = again.project(&s.project).unwrap().group.clone();
    s.service.group_project(&s.project, None).unwrap();

    // Then
    assert_eq!(kept.as_deref(), Some("Work"));
    assert_eq!(s.service.project(&s.project).unwrap().group, None);
}

#[rstest]
#[case::other_name("Work", Some(" Paid  work "), Some("Paid work"))]
#[case::none("Work", None, None)]
#[case::another_group("Private", Some("Paid work"), Some("Work"))]
fn given_project_in_a_group_when_renaming_a_group_then_only_its_projects_follow_also_after_a_restart(
    #[case] from: &str,
    #[case] to: Option<&str>,
    #[case] expected: Option<&str>,
) {
    // Given
    let mut s = setup();
    s.service.group_project(&s.project, Some("Work")).unwrap();

    // When
    s.service.rename_group(from, to).unwrap();

    // Then
    let again = s.world.service();
    let groups = [&s.service, &again].map(|service| service.project(&s.project).unwrap().group.clone());
    assert_eq!(groups, [expected, expected].map(|group| group.map(str::to_owned)));
}

#[test]
fn given_taken_name_when_creating_twice_then_number_is_added_and_ports_differ() {
    // Given
    let mut s = setup();

    // When
    let (first, first_path) = s.create("fix login");
    let (second, second_path) = s.create("fix login");

    // Then
    let (a, b) = (s.service.workspace(&first).unwrap(), s.service.workspace(&second).unwrap());
    assert_eq!(first_path, s.world.path("worktrees/app/fix-login"));
    assert_eq!(second_path, s.world.path("worktrees/app/fix-login-2"));
    assert_eq!((a.branch.as_deref(), b.branch.as_deref()), (Some("fix-login"), Some("fix-login-2")));
    assert_eq!((a.port_base, b.port_base), (Some(41_000), Some(41_010)));
}

#[test]
fn given_existing_branch_when_creating_exactly_then_nothing_is_created() {
    // Given
    let mut s = setup();
    git(&s.repo, &["branch", "topic"]);
    let request = CreateWorktree { name: "topic".into(), exact: true, base: None };

    // When
    let result = s.service.create_worktree(&s.project, &request);

    // Then
    assert!(matches!(result, Err(WorkspaceError::NamesExhausted(_))));
    assert!(!s.world.path("worktrees/app/topic").exists());
}

#[test]
fn given_option_like_base_when_creating_then_it_is_rejected() {
    // Given
    let mut s = setup();
    let request = CreateWorktree { name: "x".into(), base: Some("--detach".into()), exact: false };

    // When
    let result = s.service.create_worktree(&s.project, &request);

    // Then
    assert!(matches!(result, Err(WorkspaceError::Name(_))), "{result:?}");
}

#[test]
fn given_repository_without_commits_when_creating_then_reason_is_reported() {
    // Given
    let world = World::new();
    std::fs::create_dir(world.path("empty")).unwrap();
    git(&world.path("empty"), &["init", "-q"]);
    let mut service = world.service();
    let project = service.add_project(&world.path("empty"), false).unwrap();

    // When
    let result = service.create_worktree(&project, &CreateWorktree { name: "x".into(), ..Default::default() });

    // Then
    assert!(result.unwrap_err().to_string().contains("no commits yet"));
}

#[test]
fn given_uncommitted_work_when_deleting_then_it_is_kept_until_confirmed() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("packages/web/new.ts"), "draft");

    // When
    let refused = s.service.remove(&id, RemovalMode::Delete, &[]);
    let survived = path.join("packages/web/new.ts").exists();
    let confirmed = s.service.remove(&id, RemovalMode::Delete, &[Blocker::Uncommitted]);

    // Then
    assert_eq!(blocked(refused), [Blocker::Uncommitted]);
    assert!(survived);
    assert!(confirmed.is_ok());
    assert!(!path.exists());
}

#[test]
fn given_main_worktree_when_removing_with_every_confirmation_then_it_is_refused() {
    // Given
    let mut s = setup();
    let id = s.service.all()[0].id.clone();

    // When
    let result = s.service.remove(&id, RemovalMode::Archive, &[Blocker::MainWorktree]);

    // Then
    assert_eq!(blocked(result), [Blocker::MainWorktree]);
    assert!(s.repo.join("packages/web/src/main.ts").exists());
}

#[test]
fn given_live_or_unknown_sessions_when_archiving_then_it_is_refused() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");

    // When
    s.world.set_sessions(Known::Yes(1));
    let live = s.service.remove(&id, RemovalMode::Archive, &[]);
    s.world.set_sessions(Known::Unknown);
    let unknown = s.service.remove(&id, RemovalMode::Archive, &[]);

    // Then
    assert_eq!(blocked(live), [Blocker::LiveSessions]);
    assert_eq!(blocked(unknown), [Blocker::Unverified]);
    assert!(path.exists());
}

#[test]
fn given_detached_commit_when_deleting_then_lost_commits_block() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    git(&path, &["checkout", "-q", "--detach"]);
    git(&path, &["commit", "-q", "--allow-empty", "-m", "only here"]);

    // When
    let result = s.service.remove(&id, RemovalMode::Delete, &[]);

    // Then
    assert_eq!(blocked(result), [Blocker::OrphanCommits]);
}

/// Source: Orca src/main/git/worktrees/removal/detached-worktree-removal-real-git.test.ts
#[rstest]
#[case::present(false, &[Blocker::OrphanCommits])]
#[case::folder_missing(true, &[Blocker::OrphanCommits, Blocker::MissingFolder])]
fn given_detached_commit_when_its_loss_is_confirmed_then_a_new_branch_holds_it(
    #[case] is_missing: bool,
    #[case] confirmed: &[Blocker],
) {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    git(&path, &["checkout", "-q", "--detach"]);
    git(&path, &["commit", "-q", "--allow-empty", "-m", "only here"]);
    let commit = git(&path, &["rev-parse", "HEAD"]);
    let name = format!("detached-fix-{}", &commit[..7]);
    git(&s.repo, &["branch", &name, "HEAD"]);
    let place = if_missing(is_missing, &path);

    // When
    let removed = s.service.remove(&id, RemovalMode::Delete, confirmed).unwrap();

    // Then
    assert!(!place.exists());
    assert_eq!(removed.preserved, Some(format!("{name}-2")));
    assert_eq!(git(&s.repo, &["rev-parse", &format!("{name}-2")]), commit);
    assert_ne!(git(&s.repo, &["rev-parse", &name]), commit);
}

fn if_missing(is_missing: bool, path: &Path) -> &Path {
    if is_missing {
        std::fs::remove_dir_all(path).unwrap();
    }
    path
}

/// A repository whose filter leaves out secrets, and with files whose line ends or marks git changes.
fn with_conversions(s: &Setup) {
    git(&s.repo, &["config", "filter.secret.clean", "sed s/key=.*/key=/"]);
    git(&s.repo, &["config", "filter.secret.smudge", "sed s/key=.*/key=default/"]);
    let attributes = "*.conf filter=secret\n*.id ident\n*.txt text=auto\n*.dat text\n*.bat text eol=crlf\n";
    write(&s.repo.join(".gitattributes"), attributes);
    write(&s.repo.join("app.conf"), "key=default\n");
    git(&s.repo, &["add", "-A"]);
    git(&s.repo, &["commit", "-q", "-m", "filters"]);
}

/// The first one has as many bytes as before, so git does not see that it changed.
const CACHE_TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55";
const CONVERTED: [(&str, &str); 6] = [
    ("app.conf", "key=changed\n"),
    ("packages/web/new.conf", "key=untracked\n"),
    ("a.id", "$Id: mine$\n"),
    ("mixed.txt", "one\r\ntwo\n"),
    ("binary.dat", "one\r\n\0two\n"),
    ("unix.bat", "one\n"),
];

#[rstest]
#[case::whole_restore(false)]
#[case::restore_that_was_cut_off(true)]
fn given_files_git_stores_differently_when_archiving_then_restoring_brings_back_every_byte(#[case] is_cut_off: bool) {
    // Given
    let mut s = setup();
    with_conversions(&s);
    let (id, path) = s.create("fix");
    CONVERTED.iter().for_each(|(name, content)| write(&path.join(name), content));
    git(&path, &["add", "a.id"]);
    let before = status(&path);

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    is_cut_off.then(|| cut_off_restore(&s, &path));
    s.service.restore(&archive).unwrap();

    // Then
    assert_eq!(CONVERTED.map(|(name, _)| read(&path.join(name))), CONVERTED.map(|(_, content)| content.to_owned()));
    assert_eq!(status(&path), before);
    assert_eq!(hidden(&s.world.path("worktrees/app")), 0);
}

/// macOS lists a folder as it was named, while git writes the name in the other Unicode form.
#[rstest]
#[case::archived(RemovalMode::Archive)]
#[case::deleted(RemovalMode::Delete)]
fn given_worktree_named_in_decomposed_letters_when_removing_then_its_commits_are_kept(#[case] mode: RemovalMode) {
    // Given
    let mut s = setup();
    let path = s.world.path("worktrees").join("cafe\u{301} \u{1112}\u{1161}\u{11ab}");
    std::fs::create_dir_all(&path).unwrap();
    git(&s.repo, &["worktree", "add", "-q", "--detach", path.to_str().unwrap()]);
    write(&path.join("new.txt"), "work\n");
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-q", "-m", "only here"]);
    let commit = git(&path, &["rev-parse", "HEAD"]);
    s.service.refresh(&s.project).unwrap();
    let id = s.service.all().iter().find(|workspace| workspace.path.as_path() == path).unwrap().id.clone();

    // When
    let removed = s.service.remove(&id, mode, &[Blocker::OrphanCommits]).unwrap();

    // Then
    let kept = removed.preserved.map(|branch| git(&s.repo, &["rev-parse", &branch]));
    let archived =
        removed.archive.map(|id| s.service.restore(&id).map(|_| git(&path, &["rev-parse", "HEAD"])).unwrap());
    assert_eq!(kept.or(archived), Some(commit));
}

#[test]
fn given_deleted_folder_of_an_archive_when_restoring_then_it_says_what_is_missing() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join(".env"), "SECRET=1\n");
    let removed = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap();
    let kept = kw_core::archive::Archive::aside(&path, &s.service.archives()[0].snapshot).unwrap();
    std::fs::remove_dir_all(&kept).unwrap();

    // When
    let restored = s.service.restore(&removed.archive.unwrap()).unwrap();

    // Then
    assert_eq!(restored.missing, Some(kept));
    assert!(path.join("packages/web/src/main.ts").exists());
}

/// Files on disk, without git's own.
fn files(dir: &Path) -> Vec<String> {
    let found = std::process::Command::new("find").args([".", "-type", "f"]).current_dir(dir).output().unwrap();
    let mut found: Vec<_> = String::from_utf8(found.stdout).unwrap().lines().map(str::to_owned).collect();
    found.sort();
    found
}

/// The worktree gets the patterns of the main one, which shows only `packages`. `commands` change that, before or after
/// the edits.
#[rstest]
#[case::nothing_else(&[], &[], &["packages/web/src/main.ts"])]
#[case::one_more_folder(&["sparse-checkout add docs"], &[], &["docs/readme.md", "docs/notes.md"])]
#[case::everything(&["sparse-checkout disable"], &[], &["docs/readme.md", "docs/notes.md", "tools/new.sh"])]
#[case::changed_file_that_is_left_out(
    &["sparse-checkout disable"],
    &["sparse-checkout set packages"],
    &["docs/readme.md", "packages/web/src/main.ts"]
)]
#[case::patterns_of_files(&["sparse-checkout set --no-cone *.md"], &[], &["docs/readme.md"])]
fn given_worktree_that_shows_a_part_of_the_repository_when_archiving_then_restoring_brings_back_the_same_files(
    #[case] before_edits: &[&str],
    #[case] after_edits: &[&str],
    #[case] edited: &[&str],
) {
    // Given
    let mut s = setup();
    write(&s.repo.join("docs/readme.md"), "docs\n");
    write(&s.repo.join("docs/plan.md"), "plan\n");
    git(&s.repo, &["add", "-A"]);
    git(&s.repo, &["commit", "-q", "-m", "docs"]);
    git(&s.repo, &["sparse-checkout", "set", "packages"]);
    let (id, path) = s.create("fix");
    let run = |command: &&str| drop(git(&path, &command.split(' ').collect::<Vec<_>>()));
    before_edits.iter().for_each(run);
    edited.iter().for_each(|name| write(&path.join(name), "edited\n"));
    after_edits.iter().for_each(run);
    let before = (status(&path), files(&path), git(&path, &["ls-files", "-t"]));

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    s.service.restore(&archive).unwrap();

    // Then
    assert_eq!((status(&path), files(&path), git(&path, &["ls-files", "-t"])), before);
    assert_eq!(edited.iter().filter(|name| read(&path.join(name)) == "edited\n").count(), edited.len());
}

#[test]
fn given_edit_that_a_filter_hides_when_a_cut_off_restore_is_repeated_then_it_is_not_overwritten() {
    // Given
    let mut s = setup();
    with_conversions(&s);
    let (id, path) = s.create("fix");
    write(&path.join("app.conf"), "key=changed\n");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    cut_off_restore(&s, &path);
    write(&path.join("app.conf"), "key=usersecret\n");

    // When
    let result = s.service.restore(&archive);

    // Then
    assert!(result.unwrap_err().to_string().contains("already taken"));
    assert_eq!(read(&path.join("app.conf")), "key=usersecret\n");
    assert_eq!(s.service.archives().len(), 1);
}

/// git would store these files differently today. The rules came later than the files.
#[rstest]
#[case::whole_restore(false)]
#[case::restore_that_was_cut_off(true)]
fn given_files_committed_before_their_rules_when_archiving_then_restoring_brings_them_back(#[case] is_cut_off: bool) {
    // Given
    let mut s = setup();
    write(&s.repo.join("big.bin"), "real content\n");
    write(&s.repo.join("mixed.bat"), "one\r\ntwo\n");
    git(&s.repo, &["add", "-A"]);
    git(&s.repo, &["commit", "-q", "-m", "files"]);
    git(&s.repo, &["config", "filter.ptr.clean", "echo pointer"]);
    write(&s.repo.join(".gitattributes"), "*.bin filter=ptr\n*.bat text eol=crlf\n");
    git(&s.repo, &["add", ".gitattributes"]);
    git(&s.repo, &["commit", "-q", "-m", "rules"]);
    let (id, path) = s.create("fix");
    write(&path.join(".env"), "SECRET=1\n");
    // As after a checkout that took a while: git trusts the times of the files and does not read them.
    let index = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"])).join("index");
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    std::fs::File::options().write(true).open(index).unwrap().set_modified(later).unwrap();
    let before = ["big.bin", "mixed.bat", ".env"].map(|name| read(&path.join(name)));

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    is_cut_off.then(|| cut_off_restore(&s, &path));
    s.service.restore(&archive).unwrap();

    // Then
    assert_eq!(["big.bin", "mixed.bat", ".env"].map(|name| read(&path.join(name))), before);
    assert_eq!((s.service.archives().len(), hidden(&s.world.path("worktrees/app"))), (0, 0));
}

/// A file whose time lies after the moment at which git writes the temporary index anew: with that time, git would read
/// it again and store what the filter makes of it.
#[test]
fn given_index_that_git_writes_anew_when_taking_a_snapshot_then_files_are_judged_by_the_time_it_had() {
    // Given
    let mut s = setup();
    write(&s.repo.join("big.bin"), "real content\n");
    git(&s.repo, &["add", "-A"]);
    git(&s.repo, &["commit", "-q", "-m", "files"]);
    let (_, path) = s.create("fix");
    let set_time = |path: &Path, minutes: u64| {
        let time = std::time::SystemTime::now() + std::time::Duration::from_secs(minutes * 60);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
    };
    set_time(&path.join("big.bin"), 30);
    write(&path.join("new.txt"), "new\n");
    git(&path, &["add", "-A"]);
    git(&s.repo, &["config", "filter.ptr.clean", "echo pointer"]);
    write(&s.repo.join(".git/info/attributes"), "*.bin filter=ptr\n");
    set_time(&PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"])).join("index"), 60);

    // When
    let place = CanonicalPath::new(&path).unwrap();
    let snapshot = git_adapter().snapshot(&place, "refs/killerwhale/test").unwrap();

    // Then
    assert_eq!(git(&path, &["show", &format!("{}:big.bin", snapshot.work)]), "real content");
}

#[test]
fn given_closed_file_outside_of_a_sparse_checkout_when_archiving_then_it_comes_back() {
    // Given
    let mut s = setup();
    git(&s.repo, &["sparse-checkout", "set", "packages"]);
    let (id, path) = s.create("fix");
    write(&path.join("docs/secret.txt"), "private\n");
    set_mode(&path.join("docs/secret.txt"), 0o600);

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    s.service.restore(&archive).unwrap();

    // Then
    assert_eq!(read(&path.join("docs/secret.txt")), "private\n");
    assert_eq!(status(&path), "?? docs/secret.txt");
}

#[test]
fn given_files_closed_to_others_when_archiving_then_they_come_back_closed() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("notes.txt"), "private\n");
    set_mode(&path.join("notes.txt"), 0o600);
    set_mode(&path.join("packages/web/src/main.ts"), 0o640);

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    s.service.restore(&archive).unwrap();

    // Then
    let mode = |name: &str| std::os::unix::fs::MetadataExt::mode(&path.join(name).metadata().unwrap()) & 0o777;
    assert_eq!((mode("notes.txt"), mode("packages/web/src/main.ts")), (0o600, 0o640));
}

#[test]
fn given_staged_unstaged_and_untracked_work_when_archiving_then_restore_brings_all_back() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("staged.txt"), "staged\n");
    git(&path, &["add", "staged.txt"]);
    write(&path.join("staged.txt"), "edited after staging\n");
    write(&path.join("packages/web/src/main.ts"), "two\n");
    write(&path.join("한글 파일.txt"), "untracked\n");
    git(&path, &["commit", "-q", "--allow-empty", "-m", "local"]);
    write(&path.join("later.txt"), "x");
    let before = (status(&path), git(&path, &["rev-parse", "HEAD"]), git(&path, &["ls-files", "-s"]));

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let gone = !path.exists();
    let mut reopened = s.world.service();
    let restored = reopened.restore(&archive).unwrap();

    // Then
    assert!(gone);
    assert_eq!(restored.workspace, id);
    assert_eq!((status(&path), git(&path, &["rev-parse", "HEAD"]), git(&path, &["ls-files", "-s"])), before);
    assert_eq!(read(&path.join("staged.txt")), "edited after staging\n");
    assert_eq!(read(&path.join("한글 파일.txt")), "untracked\n");
    assert_eq!(git(&path, &["branch", "--show-current"]), "fix");
    assert_eq!(git(&s.repo, &["for-each-ref", "refs/killerwhale"]), "");
}

#[test]
fn given_branch_moved_after_archiving_when_restoring_then_worktree_is_detached_at_old_commit() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("draft.txt"), "draft");
    let head = git(&path, &["rev-parse", "HEAD"]);
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    git(&s.repo, &["checkout", "-q", "fix"]);
    git(&s.repo, &["commit", "-q", "--allow-empty", "-m", "moved"]);

    // When
    s.service.restore(&archive).unwrap();

    // Then
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&path, &["branch", "--show-current"]), "");
    assert_eq!(read(&path.join("draft.txt")), "draft");
}

#[test]
fn given_archived_name_when_creating_same_name_then_its_place_stays_reserved() {
    // Given
    let mut s = setup();
    let (id, _) = s.create("fix");
    s.service.remove(&id, RemovalMode::Archive, &[]).unwrap();
    git(&s.repo, &["branch", "-D", "fix"]);

    // When
    let (_, path) = s.create("fix");

    // Then
    assert_eq!(path, s.world.path("worktrees/app/fix-2"));
}

#[rstest]
#[case::nested_repository(&["init", "-q", "tools/inner"], Blocker::HiddenChanges)]
#[case::assume_unchanged(&["update-index", "--assume-unchanged", "packages/web/src/main.ts"], Blocker::HiddenChanges)]
#[case::bisect(&["bisect", "start"], Blocker::OperationInProgress)]
fn given_state_a_snapshot_cannot_hold_when_archiving_then_it_is_refused(
    #[case] command: &[&str],
    #[case] expected: Blocker,
) {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    git(&path, command);
    write(&path.join("tools/inner/file.txt"), "x");

    // When
    let result = s.service.remove(&id, RemovalMode::Archive, &[]);

    // Then
    assert!(blocked(result).contains(&expected));
    assert!(path.exists());
}

#[test]
fn given_initialized_submodule_when_archiving_then_it_is_refused() {
    // Given
    let mut s = setup();
    let library = s.world.monorepo("library");
    let (id, path) = s.create("fix");
    let source = library.to_str().unwrap();
    git(&path, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", source, "vendor/library"]);

    // When
    let result = s.service.remove(&id, RemovalMode::Archive, &[]);

    // Then
    assert_eq!(blocked(result), [Blocker::Submodules]);
}

#[test]
fn given_unreadable_repository_when_refreshing_then_known_workspaces_are_kept() {
    // Given
    let mut s = setup();
    s.create("fix");
    std::fs::rename(s.repo.join(".git"), s.repo.join(".git-moved")).unwrap();

    // When
    let result = s.service.refresh(&s.project);

    // Then
    assert!(result.is_err());
    assert_eq!(s.service.all().len(), 2);
}

#[rstest]
#[case::usual("vendor/library")]
#[case::newline_at_the_end("vendor/library\n")]
fn given_file_in_an_uninitialized_submodule_folder_when_archiving_then_it_is_refused(#[case] folder: &str) {
    // Given
    let mut s = setup();
    let library = s.world.monorepo("library");
    let source = library.to_str().unwrap();
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q", "--name", "library", source, folder];
    git(&s.repo, &add);
    git(&s.repo, &["commit", "-qm", "submodule"]);
    let (id, path) = s.create("fix");
    write(&path.join(folder).join("draft.txt"), "only here");

    // When
    let result = s.service.remove(&id, RemovalMode::Archive, &[]);

    // Then
    assert_eq!(blocked(result), [Blocker::Submodules]);
    assert_eq!(read(&path.join(folder).join("draft.txt")), "only here");
}

#[test]
fn given_folder_git_cannot_delete_when_archiving_then_archive_is_kept_and_leftover_reported() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("target/locked/file"), "x");
    write(&path.join("target/CACHEDIR.TAG"), CACHE_TAG);
    set_mode(&path.join("target/locked"), 0o500);

    // When
    let removed = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap();

    // Then
    let leftover = removed.leftover.unwrap();
    set_mode(&leftover.join("target/locked"), 0o700);
    assert!(!path.exists());
    assert!(s.service.restore(&removed.archive.unwrap()).is_ok());
}

#[test]
fn given_restore_that_was_not_recorded_when_restoring_again_then_the_workspace_keeps_its_identity() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("draft.txt"), "draft");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let mut other = s.world.service();
    s.service.restore(&archive).unwrap();
    git(&s.repo, &["update-ref", &format!("refs/killerwhale/archive/{archive}"), "HEAD"]);

    // When
    let restored = other.restore(&archive);

    // Then
    assert_eq!(restored.unwrap().workspace, id);
    assert_eq!(other.all().iter().filter(|w| w.path.as_path() == path).count(), 1);
}

#[test]
fn given_tag_named_main_when_creating_without_base_then_current_branch_is_used() {
    // Given
    let mut s = setup();
    git(&s.repo, &["tag", "main"]);
    git(&s.repo, &["checkout", "-q", "-b", "trunk"]);
    git(&s.repo, &["branch", "-d", "main"]);
    git(&s.repo, &["commit", "-q", "--allow-empty", "-m", "newer"]);

    // When
    let (_, path) = s.create("fix");

    // Then
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), git(&s.repo, &["rev-parse", "trunk"]));
}

/// Another program may do both while the worktree is being archived.
#[test]
fn given_edit_that_is_hidden_from_git_after_the_check_when_archiving_then_it_is_not_lost() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let (file, worktree) = (path.join("packages/web/src/main.ts"), path.clone());
    s.world.after_inspection(move || {
        git(&worktree, &["update-index", "--assume-unchanged", "packages/web/src/main.ts"]);
        write(&worktree.join("packages/web/src/main.ts"), "only here");
    });

    // When
    let result = s.service.remove(&id, RemovalMode::Archive, &[]);

    // Then
    assert!(matches!(result, Err(WorkspaceError::Git(_))), "{result:?}");
    assert_eq!(read(&file), "only here");
}

#[test]
fn given_only_live_terminals_confirmed_when_a_file_appears_then_deleting_does_not_take_it() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    s.world.set_sessions(Known::Yes(1));
    s.world.after_inspection(move || write(&path.join("late.txt"), "late"));

    // When
    let result = s.service.remove(&id, RemovalMode::Delete, &[Blocker::LiveSessions]);

    // Then
    assert!(matches!(result, Err(WorkspaceError::Git(_))), "{result:?}");
    assert_eq!(read(&s.world.path("worktrees/app/fix/late.txt")), "late");
}

#[test]
fn given_ignored_files_when_archiving_then_only_what_can_be_rebuilt_is_gone_after_restoring() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("packages/web/.env"), "KEY=1");
    write(&path.join("node_modules/a/index.js"), "patched");
    write(&path.join("target/CACHEDIR.TAG"), CACHE_TAG);

    // When
    let removed = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap();
    let gone = !path.exists();
    s.service.restore(&removed.archive.unwrap()).unwrap();

    // Then
    assert!(gone);
    assert_eq!((removed.dropped, removed.leftover), (vec!["target/".into()], None));
    assert_eq!(read(&path.join("packages/web/.env")), "KEY=1");
    assert_eq!(read(&path.join("packages/web/src/main.ts")), "one\n");
    assert_eq!(
        (read(&path.join("node_modules/a/index.js")).as_str(), path.join("target").exists()),
        ("patched", false)
    );
    assert_eq!(hidden(&s.world.path("worktrees/app")), 0);
}

#[test]
fn given_bare_repository_in_an_ignored_folder_when_archiving_then_the_folder_is_kept() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let mirror = path.join("target/vendor/mirror");
    git(&s.repo, &["init", "-q", "--bare", mirror.to_str().unwrap()]);
    write(&path.join("target/CACHEDIR.TAG"), CACHE_TAG);

    // When
    let removed = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap();

    // Then
    assert_eq!(removed.dropped, Vec::<PathBuf>::new());
    assert_eq!(hidden(&s.world.path("worktrees/app")), 1);
}

#[test]
fn given_repository_deep_in_an_ignored_folder_when_archiving_then_the_folder_is_kept() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let fork = path.join("target/vendor/fork");
    write(&fork.join("a.txt"), "only here");
    git(&fork, &["init", "-q"]);
    write(&path.join("target/CACHEDIR.TAG"), CACHE_TAG);

    // When
    let removed = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap();
    s.service.restore(&removed.archive.unwrap()).unwrap();

    // Then
    assert_eq!(removed.dropped, Vec::<PathBuf>::new());
    assert_eq!(read(&fork.join("a.txt")), "only here");
    assert_eq!(git(&fork, &["rev-parse", "--show-toplevel"]), fork.to_str().unwrap());
}

#[test]
fn given_ignored_files_when_deleting_then_their_loss_must_be_confirmed() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join(".env"), "KEY=1");

    // When
    let refused = s.service.remove(&id, RemovalMode::Delete, &[]);
    let confirmed = s.service.remove(&id, RemovalMode::Delete, &[Blocker::IgnoredFiles]);

    // Then
    assert_eq!(blocked(refused), [Blocker::IgnoredFiles]);
    assert!(confirmed.is_ok());
    assert!(!path.exists());
}

#[test]
fn given_unreadable_status_when_deleting_with_every_confirmation_then_it_is_refused() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let index = git(&path, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(Path::new(&index).join("index"), "broken").unwrap();

    // When
    let result = s.service.remove(&id, RemovalMode::Delete, &[Blocker::Uncommitted, Blocker::Unverified]);

    // Then
    assert_eq!(blocked(result), [Blocker::Unverified]);
    assert!(path.exists());
}

#[test]
fn given_failing_checkout_hook_when_creating_and_restoring_then_both_work() {
    // Given
    let mut s = setup();
    let hook = s.repo.join(".git/hooks/post-checkout");
    write(&hook, "#!/bin/sh\nexit 1\n");
    set_mode(&hook, 0o755);

    // When
    let (id, path) = s.create("fix");
    write(&path.join("draft.txt"), "draft");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let restored = s.service.restore(&archive);

    // Then
    assert_eq!(restored.unwrap().workspace, id);
    assert_eq!(read(&path.join("draft.txt")), "draft");
}

#[test]
fn given_folder_deleted_by_hand_when_removing_then_the_worktree_is_forgotten() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    std::fs::remove_dir_all(&path).unwrap();

    // When
    let refused = s.service.remove(&id, RemovalMode::Archive, &[]);
    let removed = s.service.remove(&id, RemovalMode::Archive, &[Blocker::MissingFolder]).unwrap();

    // Then
    assert_eq!(blocked(refused), [Blocker::MissingFolder]);
    assert_eq!(removed.archive, None);
    assert_eq!(s.service.all().len(), 1);
    assert_eq!(git(&s.repo, &["worktree", "list"]).lines().count(), 1);
}

/// As when its disk is not mounted. git keeps the commits of its submodules in the main repository.
#[test]
fn given_missing_folder_with_a_submodule_when_removing_then_the_loss_of_its_commits_is_confirmed_on_its_own() {
    // Given
    let mut s = setup();
    let library = s.world.monorepo("library");
    let (id, path) = s.create("fix");
    let source = library.to_str().unwrap();
    git(&path, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", source, "vendor/library"]);
    std::fs::rename(&path, s.world.path("elsewhere")).unwrap();
    let kept = s.repo.join(".git/worktrees/fix/modules/vendor/library/HEAD");

    // When
    let refused = s.service.remove(&id, RemovalMode::Delete, &[Blocker::MissingFolder]);
    let survived = kept.exists();
    let confirmed = s.service.remove(&id, RemovalMode::Delete, &[Blocker::MissingFolder, Blocker::Submodules]);

    // Then
    assert_eq!(blocked(refused), [Blocker::Submodules]);
    assert!(survived && confirmed.is_ok() && !kept.exists());
}

/// The usual file system of macOS keeps the letter case of a name but does not tell names apart by it.
#[cfg(target_os = "macos")]
#[test]
fn given_worktree_renamed_in_letter_case_only_when_it_is_gone_then_it_can_be_removed_and_its_commits_stay() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("Fix");
    git(&path, &["checkout", "-q", "--detach"]);
    git(&path, &["commit", "-q", "--allow-empty", "-m", "only here"]);
    let commit = git(&path, &["rev-parse", "HEAD"]);
    let renamed = path.with_file_name("fix");
    std::fs::rename(&path, &renamed).unwrap();
    s.service.refresh(&s.project).unwrap();
    std::fs::remove_dir_all(&renamed).unwrap();

    // When
    let removed =
        s.service.remove(&id, RemovalMode::Delete, &[Blocker::MissingFolder, Blocker::OrphanCommits]).unwrap();

    // Then
    assert_eq!(git(&s.repo, &["rev-parse", &removed.preserved.unwrap()]), commit);
}

/// Its disk was not mounted when the user confirmed that it is gone.
#[test]
fn given_missing_folder_that_is_back_when_removing_then_it_is_left_alone() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let away = s.world.path("away");
    std::fs::rename(&path, &away).unwrap();
    let back = path.clone();
    s.world.after_inspection(move || std::fs::rename(away, back).unwrap());

    // When
    let result = s.service.remove(&id, RemovalMode::Delete, &[Blocker::MissingFolder]);

    // Then
    assert!(matches!(result, Err(WorkspaceError::Git(_))), "{result:?}");
    assert_eq!(read(&path.join("packages/web/src/main.ts")), "one\n");
    assert_eq!(git(&s.repo, &["worktree", "list"]).lines().count(), 2);
}

#[test]
fn given_two_folders_deleted_by_hand_when_removing_one_then_the_other_stays_on_the_list() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let (_, other) = s.create("other");
    [&path, &other].into_iter().for_each(|path| std::fs::remove_dir_all(path).unwrap());

    // When
    s.service.remove(&id, RemovalMode::Delete, &[Blocker::MissingFolder]).unwrap();

    // Then
    let list = git(&s.repo, &["worktree", "list"]);
    assert!(list.contains("other") && !list.contains("fix"), "{list}");
}

/// Another program has made one there after we looked whether the place is free.
#[test]
fn given_worktree_of_somebody_else_at_the_place_when_creating_then_it_fails_and_theirs_stays() {
    // Given
    let s = setup();
    let place = s.world.path("place");
    git(&s.repo, &["worktree", "add", "-q", "-b", "theirs", place.to_str().unwrap()]);
    let repo = CanonicalPath::new(&s.repo).unwrap();

    // When
    let new = NewWorktree { repo: &repo, path: &place, branch: "ours", base: "main" };
    let result = support::git_adapter().add_worktree(&new);

    // Then
    assert!(result.is_err());
    assert_eq!(git(&place, &["branch", "--show-current"]), "theirs");
}

#[test]
fn given_hook_that_leaves_a_process_running_when_creating_then_it_does_not_wait_for_it() {
    // Given
    let mut s = setup();
    let hook = s.repo.join(".git/hooks/post-checkout");
    let pid = s.world.path("pid");
    write(&hook, &format!("#!/bin/sh\nsleep 120 &\necho $! > {}\n", pid.display()));
    set_mode(&hook, 0o755);

    // When
    s.create("fix");

    // Then
    let still_running = std::process::Command::new("kill").arg(read(&pid).trim()).status().unwrap();
    assert!(still_running.success());
}

#[test]
fn given_worktrees_folder_behind_a_link_when_creating_again_then_the_archived_place_stays_free() {
    // Given
    let mut s = setup();
    std::fs::create_dir(s.world.path("real")).unwrap();
    std::os::unix::fs::symlink(s.world.path("real"), s.world.path("worktrees")).unwrap();
    s.service = s.world.service();
    let (id, path) = s.create("fix");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    git(&s.repo, &["branch", "-m", "fix", "renamed"]);

    // When
    let (_, second) = s.create("fix");

    // Then
    assert_ne!(second, path);
    assert!(s.service.restore(&archive).is_ok());
}

#[test]
fn given_two_projects_with_the_same_name_when_creating_then_both_get_the_name() {
    // Given
    let mut s = setup();
    let other = s.world.monorepo("other/app");
    let other = s.service.add_project(&other, false).unwrap();
    let request = CreateWorktree { name: "feat/login".into(), exact: true, base: None };

    // When
    let first = s.service.create_worktree(&s.project, &request).unwrap();
    let second = s.service.create_worktree(&other, &request).unwrap();

    // Then
    let branches = [first, second].map(|id| s.service.workspace(&id).unwrap().branch.clone());
    assert_eq!(branches, [Some("feat/login".to_owned()), Some("feat/login".to_owned())]);
}

#[test]
fn given_archive_of_a_deleted_repository_when_discarding_then_its_place_is_freed() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join(".env"), "KEY=1");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    std::fs::remove_dir_all(&s.repo).unwrap();

    // When
    s.service.discard_archive(&archive).unwrap();

    // Then
    assert!(s.service.archives().is_empty());
    assert_eq!(hidden(&s.world.path("worktrees/app")), 0);
}

#[test]
fn given_folder_somebody_made_where_kept_files_were_when_discarding_or_restoring_then_it_stays_as_it_is() {
    // Given
    let mut s = setup();
    write(&s.repo.join(".gitignore"), "*.env\n");
    git(&s.repo, &["commit", "-qam", "ignore"]);
    let (id, path) = s.create("fix");
    write(&path.join("a.env"), "KEY=1");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let place = Archive::aside(&path, &s.service.archives()[0].snapshot).unwrap();
    std::fs::rename(&place, s.world.path("moved")).unwrap();
    write(&place.join("mine.txt"), "mine");

    // When
    let restored = s.service.restore(&archive);
    let was_made = path.exists();
    s.service.discard_archive(&archive).unwrap();

    // Then
    assert!(restored.unwrap_err().to_string().contains("Move it away"));
    assert_eq!((was_made, read(&place.join("mine.txt"))), (false, "mine".to_owned()));
    assert_eq!(read(&s.world.path("moved/a.env")), "KEY=1");
}

#[rstest]
#[case::archive(RemovalMode::Archive)]
#[case::delete(RemovalMode::Delete)]
fn given_program_that_starts_there_after_the_last_look_when_removing_then_the_worktree_stays(
    #[case] mode: RemovalMode,
) {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    s.world.start_late();

    // When
    let result = s.service.remove(&id, mode, &[]);

    // Then
    assert!(result.unwrap_err().to_string().contains("a program has started"));
    assert!(path.join("packages/web/src/main.ts").exists());
    assert_eq!((s.service.archives().len(), git(&s.repo, &["worktree", "list"]).lines().count()), (0, 2));
}

/// Whoever can read the repository can read everything git stores.
#[test]
fn given_private_files_when_archiving_then_git_never_gets_them_and_they_come_back() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("key.txt"), "private one\n");
    set_mode(&path.join("key.txt"), 0o600);
    write(&path.join("packages/web/src/main.ts"), "private two\n");
    set_mode(&path.join("packages/web/src/main.ts"), 0o600);
    write(&path.join("closed/deep/note.txt"), "private three\n");
    set_mode(&path.join("closed"), 0o700);
    let before = status(&path);

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let objects = git(&s.repo, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname) %(objecttype)"]);
    let blobs = objects.lines().filter_map(|line| line.strip_suffix(" blob"));
    let stored: String = blobs.map(|id| git(&s.repo, &["cat-file", "blob", id])).collect();
    s.service.restore(&archive).unwrap();

    // Then
    assert!(!stored.contains("private"), "{stored}");
    let names = ["key.txt", "packages/web/src/main.ts", "closed/deep/note.txt"];
    assert_eq!(names.map(|name| read(&path.join(name))), ["private one\n", "private two\n", "private three\n"]);
    let mode = |name: &str| std::os::unix::fs::MetadataExt::mode(&path.join(name).metadata().unwrap()) & 0o777;
    assert_eq!((mode("key.txt"), mode("packages/web/src/main.ts"), mode("closed")), (0o600, 0o600, 0o700));
    assert_eq!(status(&path), before);
}

#[test]
fn given_worktree_closed_to_others_when_archiving_then_git_never_gets_its_new_files_and_they_come_back() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("packages/web/new.txt"), "only for me\n");
    set_mode(&path, 0o700);

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let work = s.service.archives()[0].snapshot.work.clone();
    let stored = git(&s.repo, &["ls-tree", "-r", "--name-only", &work]);
    s.service.restore(&archive).unwrap();

    // Then
    assert!(!stored.contains("new.txt"), "{stored}");
    assert_eq!(read(&path.join("packages/web/new.txt")), "only for me\n");
    assert_eq!(std::os::unix::fs::MetadataExt::mode(&path.metadata().unwrap()) & 0o777, 0o700);
}

#[test]
fn given_kept_files_that_were_copied_as_from_a_backup_when_restoring_then_they_come_back() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join(".env"), "KEY=1");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let place = Archive::aside(&path, &s.service.archives()[0].snapshot).unwrap();
    let old = s.world.path("old");
    std::fs::rename(&place, &old).unwrap();
    let copied = std::process::Command::new("cp").arg("-Rp").arg(&old).arg(&place).status().unwrap();

    // When
    s.service.restore(&archive).unwrap();

    // Then
    assert!(copied.success());
    assert_eq!((read(&path.join(".env")), hidden(path.parent().unwrap())), ("KEY=1".to_owned(), 0));
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
}

/// git writes a private file with the usual permissions first.
#[test]
fn given_archive_when_git_writes_its_files_then_nobody_else_can_open_the_folder_until_it_is_done() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    set_mode(&path, 0o750);
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let hook = s.repo.join(".git/hooks/post-index-change");
    write(&hook, &format!("#!/bin/sh\nls -ld . | cut -c1-10 >> '{}'\n", s.world.path("modes").display()));
    set_mode(&hook, 0o755);

    // When
    s.service.restore(&archive).unwrap();

    // Then
    let during = read(&s.world.path("modes"));
    assert!(during.lines().count() > 0 && during.lines().all(|mode| mode == "drwx------"), "{during}");
    assert_eq!(std::os::unix::fs::MetadataExt::mode(&path.metadata().unwrap()) & 0o777, 0o750);
}

/// Runs on every checkout in the repository.
fn checkout_hook(repo: &Path, script: &str) {
    let hook = repo.join(".git/hooks/post-checkout");
    write(&hook, &format!("#!/bin/sh\n{script}\n"));
    set_mode(&hook, 0o755);
}

#[test]
fn given_ignored_file_with_the_name_of_our_mark_when_archiving_then_it_comes_back() {
    // Given
    let mut s = setup();
    write(&s.repo.join(".gitignore"), ".killerwhale-kept\n");
    git(&s.repo, &["commit", "-qam", "ignore"]);
    let (id, path) = s.create("fix");
    write(&path.join(".killerwhale-kept"), "mine");

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    s.service.restore(&archive).unwrap();

    // Then
    assert_eq!(read(&path.join(".killerwhale-kept")), "mine");
}

/// Only Linux has file names that are no text, which a branch needs.
#[cfg(target_os = "linux")]
#[test]
fn given_branch_whose_name_is_no_text_when_deleting_its_worktree_then_a_branch_with_a_similar_name_stays() {
    use std::os::unix::ffi::OsStrExt;

    // Given
    let mut s = setup();
    let path = s.repo.with_file_name("raw");
    let mut add = std::process::Command::new("git");
    add.args(["worktree", "add", "-q", "-b"]).arg(std::ffi::OsStr::from_bytes(b"topic\xff")).arg(&path);
    let added = add.current_dir(&s.repo).status().unwrap();
    git(&s.repo, &["branch", "topic\u{fffd}"]);
    s.service.refresh(&s.project).unwrap();
    let id = s.service.all().iter().find(|w| w.path.as_path().ends_with("raw")).unwrap().id.clone();

    // When
    let removed = s.service.remove(&id, RemovalMode::Delete, &[]).unwrap();

    // Then
    assert!(added.success());
    assert_eq!((removed.branch, path.exists()), (None, false));
    git(&s.repo, &["rev-parse", "--verify", "refs/heads/topic\u{fffd}"]);
}

#[rstest]
#[case::decomposed_letters("\u{1106}\u{1162}\u{110e}\u{116e}\u{11af}/cafe\u{301}.env")]
#[case::composed_letters("매출/café.env")] // lang-ok
fn given_ignored_file_in_either_spelling_when_archiving_then_it_comes_back(#[case] name: &str) {
    // Given
    let mut s = setup();
    write(&s.repo.join(".gitignore"), "*.env\n");
    git(&s.repo, &["commit", "-qam", "ignore"]);
    let (id, path) = s.create("fix");
    write(&path.join(name), "KEY=1");

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    s.service.restore(&archive).unwrap();

    // Then
    assert_eq!(read(&path.join(name)), "KEY=1");
}

#[test]
fn given_ignored_folders_with_common_names_when_archiving_then_only_a_proven_cache_is_dropped() {
    // Given
    let mut s = setup();
    write(&s.repo.join(".gitignore"), "out/\ntarget/\n");
    git(&s.repo, &["commit", "-qam", "ignore"]);
    let (id, path) = s.create("fix");
    let files = ["out/results.json", "notes/target/plan.txt", "target/debug/app"].map(|name| path.join(name));
    files.iter().for_each(|file| write(file, "mine"));
    write(&path.join("target/CACHEDIR.TAG"), CACHE_TAG);

    // When
    let removed = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap();
    s.service.restore(&removed.archive.unwrap()).unwrap();

    // Then
    assert_eq!(removed.dropped, [PathBuf::from("target/")]);
    assert_eq!(files.map(|file| file.exists()), [true, true, false]);
}

#[test]
fn given_hook_that_writes_files_when_restoring_then_they_are_as_they_were_archived() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join(".env"), "first");
    write(&path.join("notes.txt"), "mine");
    checkout_hook(&s.repo, "echo fresh | tee .env notes.txt > packages/web/src/main.ts");

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    s.service.restore(&archive).unwrap();
    write(&path.join(".env"), "second");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    s.service.restore(&archive).unwrap();

    // Then
    let files = [".env", "notes.txt", "packages/web/src/main.ts"].map(|name| read(&path.join(name)));
    assert_eq!(files, ["second", "mine", "one\n"]);
    assert!(!path.join(".env.archived").exists());
}

#[test]
fn given_git_that_follows_the_move_when_archiving_then_ignored_files_survive() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join(".env"), "KEY=1");
    // git writes down the new place of a worktree when it has not looked for a day.
    let place = s.repo.join(".git/worktrees/fix/gitdir");
    std::process::Command::new("touch").args(["-t", "202001010000"]).arg(&place).status().unwrap();

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let listed = git(&s.repo, &["worktree", "list"]).lines().count();
    s.service.restore(&archive).unwrap();

    // Then
    assert_eq!(listed, 1);
    assert_eq!(read(&path.join(".env")), "KEY=1");
}

#[test]
fn given_confirmed_loss_when_another_file_appears_then_nothing_is_deleted() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("draft.txt"), "draft");
    let late = path.join(".env");
    s.world.after_inspection(move || write(&late, "KEY=1"));

    // When
    let result = s.service.remove(&id, RemovalMode::Delete, &[Blocker::Uncommitted]);

    // Then
    assert!(matches!(result, Err(WorkspaceError::Git(_))), "{result:?}");
    assert_eq!((read(&path.join(".env")), read(&path.join("draft.txt"))), ("KEY=1".into(), "draft".into()));
    assert_eq!(git(&path, &["branch", "--show-current"]), "fix");
}

#[test]
fn given_submodule_when_its_loss_is_confirmed_then_the_worktree_is_deleted() {
    // Given
    let mut s = setup();
    let library = s.world.monorepo("library");
    let (id, path) = s.create("fix");
    let source = library.to_str().unwrap();
    git(&path, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", source, "vendor/library"]);

    // When
    let confirmed = [Blocker::Submodules, Blocker::Uncommitted];
    let removed = s.service.remove(&id, RemovalMode::Delete, &confirmed).unwrap();

    // Then
    assert_eq!((removed.leftover, path.exists()), (None, false));
    assert_eq!(git(&s.repo, &["worktree", "list"]).lines().count(), 1);
}

#[rstest]
#[case::only_checked_out(None, true)]
#[case::partly_filled(Some(("draft.txt", "draft")), true)]
#[case::used_by_somebody(Some(("draft.txt", "something else")), false)]
fn given_restore_cut_off_after_the_checkout_when_repeating_then_it_goes_on_unless_somebody_works_there(
    #[case] found: Option<(&str, &str)>,
    #[case] expected: bool,
) {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("draft.txt"), "draft");
    write(&path.join("packages/web/src/main.ts"), "two\n");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    cut_off_restore(&s, &path);
    found.iter().for_each(|(name, content)| write(&path.join(name), content));

    // When
    let restored = s.service.restore(&archive).is_ok();

    // Then
    assert_eq!(restored, expected);
    let content = found.filter(|_| !expected).map_or("draft", |(_, content)| content);
    assert_eq!(read(&path.join("draft.txt")), content);
    assert_eq!(read(&path.join("packages/web/src/main.ts")) == "two\n", expected);
}

#[test]
fn given_edit_that_size_and_time_do_not_show_when_archiving_then_it_is_kept() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    // Compare only size and seconds, as git does everywhere when an edit falls in the second of the checkout.
    git(&s.repo, &["config", "core.checkStat", "minimal"]);
    git(&s.repo, &["config", "core.trustctime", "false"]);
    let file = path.join("packages/web/src/main.ts");
    let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let set_time = |path: &Path| std::fs::File::options().write(true).open(path).unwrap().set_modified(past).unwrap();
    set_time(&file);
    git(&path, &["update-index", "--refresh"]);
    set_time(&s.repo.join(".git/worktrees/fix/index"));
    let edited = read(&file).to_uppercase();
    write(&file, &edited);
    set_time(&file);

    // When
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    s.service.restore(&archive).unwrap();

    // Then
    assert_ne!(edited, edited.to_lowercase());
    assert_eq!(read(&file), edited);
}

#[rstest]
#[case::untracked("draft.txt")]
#[case::tracked("packages/web/src/main.ts")]
#[case::inside_an_ignored_folder("out/report.txt")]
fn given_confirmed_loss_when_the_same_file_is_saved_again_then_nothing_is_deleted(#[case] name: &str) {
    // Given
    let mut s = setup();
    write(&s.repo.join(".gitignore"), "out/\n");
    git(&s.repo, &["commit", "-qam", "ignore"]);
    let (id, path) = s.create("fix");
    let file = path.join(name);
    write(&file, "old draft");
    let again = file.clone();
    s.world.after_inspection(move || write(&again, "new draft"));

    // When
    let result = s.service.remove(&id, RemovalMode::Delete, &[Blocker::Uncommitted, Blocker::IgnoredFiles]);

    // Then
    assert!(matches!(result, Err(WorkspaceError::Git(_))), "{result:?}");
    assert_eq!(read(&file), "new draft");
}

#[test]
fn given_recreated_worktree_with_something_staged_when_restoring_then_it_is_left_alone() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("draft.txt"), "draft");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    cut_off_restore(&s, &path);
    write(&path.join("staged.txt"), "only in the index");
    git(&path, &["add", "staged.txt"]);
    std::fs::remove_file(path.join("staged.txt")).unwrap();

    // When
    let restored = s.service.restore(&archive);

    // Then
    assert!(restored.is_err());
    assert_eq!(git(&path, &["show", ":staged.txt"]), "only in the index");
}

#[test]
fn given_removal_cut_off_before_git_forgot_the_worktree_when_restoring_then_it_is_back_as_it_was() {
    // Given
    let mut s = setup();
    let (_, path) = s.create("fix");
    write(&path.join(".env"), "KEY=1");
    write(&path.join("staged.txt"), "staged");
    git(&path, &["add", "staged.txt"]);
    let (repo, place) = (CanonicalPath::new(&s.repo).unwrap(), CanonicalPath::new(&path).unwrap());
    let snapshot = support::git_adapter().snapshot(&place, "refs/killerwhale/archive/x").unwrap();
    std::fs::rename(&path, Archive::aside(&path, &snapshot).unwrap()).unwrap();

    // When
    support::git_adapter().restore(&repo, &path, Some("fix"), &snapshot).unwrap();

    // Then
    assert_eq!((read(&path.join(".env")).as_str(), status(&path).as_str()), ("KEY=1", "A  staged.txt"));
    assert_eq!(git(&path, &["branch", "--show-current"]), "fix");
    assert_eq!(git(&s.repo, &["worktree", "list"]).lines().count(), 2);
}

/// The archive has a file that the rules ignore, and somebody has made another one of that name.
#[test]
fn given_ignored_file_made_after_an_interrupted_restore_when_restoring_again_then_it_is_not_replaced() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join(".env"), "archived");
    git(&path, &["add", "-f", ".env"]);
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    cut_off_restore(&s, &path);
    write(&path.join(".env"), "newer");

    // When
    let restored = s.service.restore(&archive);

    // Then
    assert!(restored.is_err());
    assert_eq!(read(&path.join(".env")), "newer");
}

#[test]
fn given_crash_between_the_two_moves_when_restoring_then_ignored_files_come_back() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join(".env"), "KEY=1");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    let beside = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|entry| entry.unwrap().path());
    let aside = beside.into_iter().find(|p| p.to_string_lossy().contains(".fix.archived-")).unwrap();
    std::fs::rename(&aside, format!("{}-", aside.display())).unwrap();

    // When
    s.service.restore(&archive).unwrap();

    // Then
    assert_eq!(read(&path.join(".env")), "KEY=1");
}

#[rstest]
#[case::merged(&["status"], true)]
#[case::with_a_commit_of_its_own(&["commit", "-q", "--allow-empty", "-m", "more"], false)]
fn given_branch_when_its_worktree_is_deleted_then_it_goes_only_if_it_is_merged(
    #[case] command: &[&str],
    #[case] expected: bool,
) {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    git(&path, command);

    // When
    let removed = s.service.remove(&id, RemovalMode::Delete, &[]).unwrap();

    // Then
    assert_eq!(removed.branch.is_some(), expected);
    assert_eq!(git(&s.repo, &["branch", "--list", "fix"]).is_empty(), expected);
}

#[test]
fn given_merged_branch_that_is_checked_out_while_it_is_deleted_when_deleting_its_worktree_then_it_is_back() {
    // Given
    let mut s = setup();
    let (id, _) = s.create("fix");
    let (_, other) = s.create("other");
    let head = s.repo.join(".git/worktrees/other/HEAD");
    let hook = s.repo.join(".git/hooks/reference-transaction");
    let check_out = format!("echo 'ref: refs/heads/fix' > {}", head.display());
    write(&hook, &format!("#!/bin/sh\n[ $1 = committed ] && grep -q ' refs/heads/fix$' && {check_out}\nexit 0\n"));
    set_mode(&hook, 0o755);

    // When
    let removed = s.service.remove(&id, RemovalMode::Delete, &[]).unwrap();

    // Then
    assert_eq!(removed.branch, None);
    assert_eq!(git(&other, &["branch", "--show-current"]), "fix");
    assert_eq!(git(&other, &["rev-parse", "HEAD"]), git(&s.repo, &["rev-parse", "HEAD"]));
}

/// git takes the tag when it is asked for `origin/main`.
#[test]
fn given_tag_called_like_the_remote_branch_when_deleting_a_worktree_then_its_unmerged_branch_stays() {
    // Given
    let mut s = setup();
    git(&s.repo, &["remote", "add", "origin", "/nowhere"]);
    git(&s.repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let (id, path) = s.create("fix");
    git(&path, &["commit", "-q", "--allow-empty", "-m", "only here"]);
    git(&s.repo, &["tag", "origin/main", "fix"]);

    // When
    let removed = s.service.remove(&id, RemovalMode::Delete, &[]).unwrap();

    // Then
    assert_eq!(removed.branch, None);
    assert_eq!(git(&s.repo, &["log", "-1", "--format=%s", "refs/heads/fix"]), "only here");
}

#[test]
fn given_merged_branch_a_rebase_returns_to_when_deleting_its_worktree_then_it_stays() {
    // Given
    let mut s = setup();
    let (id, _) = s.create("fix");
    let (_, other) = s.create("other");
    let state = s.repo.join(".git/worktrees/other/rebase-merge");
    std::fs::create_dir_all(&state).unwrap();
    write(&state.join("head-name"), "refs/heads/fix\n");

    // When
    let removed = s.service.remove(&id, RemovalMode::Delete, &[]).unwrap();

    // Then
    assert!(other.exists());
    assert_eq!(removed.branch, None);
}

#[test]
fn given_other_branch_at_the_place_when_restoring_then_it_is_left_alone() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("draft.txt"), "draft");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    git(&s.repo, &["worktree", "add", "-q", "-b", "mine", path.to_str().unwrap(), "fix"]);

    // When
    let restored = s.service.restore(&archive);

    // Then
    assert!(restored.is_err());
    assert!(!path.join("draft.txt").exists());
}

#[test]
fn given_hook_that_leaves_a_file_when_a_restore_was_cut_off_then_it_can_be_repeated() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("draft.txt"), "draft");
    write(&path.join(".env"), "KEY=1");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    checkout_hook(&s.repo, "echo ran > setup-ran.log; echo fresh > .env");
    cut_off_restore(&s, &path);

    // When
    let restored = s.service.restore(&archive);

    // Then
    assert_eq!(restored.unwrap().workspace, id);
    let files = ["draft.txt", "setup-ran.log", ".env", ".env.archived"].map(|name| read(&path.join(name)));
    assert_eq!(files, ["draft", "ran\n", "fresh\n", "KEY=1"]);
}

#[rstest]
#[case::deleted(&["status"])]
#[case::staged_deletion(&["rm", "-q", "packages/web/src/main.ts"])]
#[case::staged_rename(&["mv", "packages/web/src/main.ts", "packages/web/src/index.ts"])]
fn given_tracked_file_that_is_gone_when_its_loss_is_confirmed_then_the_worktree_is_deleted(#[case] command: &[&str]) {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    git(&path, command);
    // Already gone in some of the cases.
    let _ = std::fs::remove_file(path.join("packages/web/src/main.ts"));

    // When
    s.service.remove(&id, RemovalMode::Delete, &[Blocker::Uncommitted]).unwrap();

    // Then
    assert!(!path.exists());
}

#[test]
fn given_worktree_somebody_made_at_the_archived_place_when_restoring_then_their_deletion_stays() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    git(&s.repo, &["worktree", "add", "-q", path.to_str().unwrap(), "fix"]);
    std::fs::remove_file(path.join("packages/web/src/main.ts")).unwrap();

    // When
    let restored = s.service.restore(&archive);

    // Then
    assert!(restored.is_err());
    assert!(!path.join("packages/web/src/main.ts").exists());
}

#[test]
fn given_new_file_where_the_archive_has_a_folder_when_restoring_then_it_is_left_alone() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("journal/day1.md"), "first day");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();
    cut_off_restore(&s, &path);
    write(&path.join("journal"), "mine");

    // When
    let restored = s.service.restore(&archive);

    // Then
    assert!(restored.is_err());
    assert_eq!(read(&path.join("journal")), "mine");
}

#[test]
fn given_archive_when_it_is_restored_then_no_note_is_left_in_the_repository() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let archive = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap().archive.unwrap();

    // When
    s.service.restore(&archive).unwrap();

    // Then
    let entries = std::fs::read_dir(s.repo.join(".git")).unwrap().map(|entry| entry.unwrap().file_name());
    let notes: Vec<_> = entries.filter(|name| name.to_string_lossy().starts_with("killerwhale-restoring")).collect();
    assert_eq!((path.exists(), notes), (true, vec![]));
}

#[rstest]
#[case::nobody_works_there("true", false)]
#[case::somebody_saved_a_file("echo mine > mine.txt", true)]
fn given_checkout_hook_that_never_ends_when_creating_then_only_an_untouched_worktree_is_taken_back(
    #[case] meanwhile: &str,
    #[case] expected: bool,
) {
    // Given
    let mut s = setup();
    checkout_hook(&s.repo, &format!("{meanwhile}\nexec sleep 60"));
    s.service = s.world.service_with_write_limit(std::time::Duration::from_secs(15));
    let request = CreateWorktree { name: "fix".into(), ..Default::default() };

    // When
    let result = s.service.create_worktree(&s.project, &request);

    // Then
    assert!(matches!(result, Err(WorkspaceError::Git(_))), "{result:?}");
    assert_eq!(s.world.path("worktrees/app/fix").exists(), expected);
}

#[rstest]
#[case::configured(&["config", "init.defaultBranch", "develop"])]
#[case::default_of_a_remote(&["symbolic-ref", "refs/remotes/company/HEAD", "refs/remotes/company/develop"])]
fn given_branch_others_start_from_when_its_worktree_is_deleted_then_it_stays(#[case] command: &[&str]) {
    // Given
    let mut s = setup();
    git(&s.repo, &["update-ref", "refs/remotes/company/develop", "HEAD"]);
    git(&s.repo, command);
    let (id, _) = s.create("develop");

    // When
    let removed = s.service.remove(&id, RemovalMode::Delete, &[]).unwrap();

    // Then
    assert_eq!(removed.branch, None);
    assert_eq!(git(&s.repo, &["branch", "--list", "develop"]).trim(), "develop");
}

#[rstest]
#[case::archive(RemovalMode::Archive)]
#[case::delete(RemovalMode::Delete)]
fn given_another_repository_where_a_deleted_worktree_was_when_removing_then_it_is_left_alone(
    #[case] mode: RemovalMode,
) {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    std::fs::remove_dir_all(&path).unwrap();
    std::fs::rename(s.world.monorepo("other"), &path).unwrap();
    write(&path.join("only-here.txt"), "mine");
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-qm", "only here"]);

    // When
    let result = s.service.remove(&id, mode, &[Blocker::MissingFolder, Blocker::Uncommitted, Blocker::Unverified]);

    // Then
    assert!(result.is_err(), "{result:?}");
    assert_eq!(git(&path, &["show", "HEAD:only-here.txt"]), "mine");
}

#[test]
fn given_another_repository_that_takes_the_place_during_the_removal_when_deleting_then_it_is_left_alone() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let (other, place) = (s.world.monorepo("other"), path.clone());
    s.world.after_inspection(move || {
        std::fs::remove_dir_all(&place).unwrap();
        std::fs::rename(&other, &place).unwrap();
    });

    // When
    let result = s.service.remove(&id, RemovalMode::Archive, &[]);

    // Then
    assert!(result.is_err(), "{result:?}");
    assert_eq!(git(&path, &["rev-parse", "--show-toplevel"]), path.to_str().unwrap());
    assert_eq!(git(&path, &["log", "--oneline"]).lines().count(), 1);
}

/// Setup scripts put an empty one into a folder only to keep it out of backups.
#[test]
fn given_target_folder_with_an_empty_cache_tag_when_archiving_then_its_files_are_kept() {
    // Given
    let mut s = setup();
    write(&s.repo.join(".gitignore"), "target/\n");
    git(&s.repo, &["commit", "-qam", "ignore"]);
    let (id, path) = s.create("fix");
    write(&path.join("target/CACHEDIR.TAG"), "");
    write(&path.join("target/results.json"), "mine");

    // When
    let removed = s.service.remove(&id, RemovalMode::Archive, &[]).unwrap();
    s.service.restore(&removed.archive.unwrap()).unwrap();

    // Then
    assert_eq!(removed.dropped, Vec::<PathBuf>::new());
    assert_eq!(read(&path.join("target/results.json")), "mine");
}

/// The user means the folder they have seen, and something else may be there by now.
#[rstest]
#[case::archive(RemovalMode::Archive)]
#[case::delete(RemovalMode::Delete)]
fn given_worktree_that_was_moved_since_the_user_saw_it_when_removing_then_nothing_is_touched(
    #[case] mode: RemovalMode,
) {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    write(&path.join("work.txt"), "mine");
    let moved = path.with_file_name("moved");
    git(&s.repo, &["worktree", "move", path.to_str().unwrap(), moved.to_str().unwrap()]);
    git(&s.repo, &["worktree", "add", "-q", "-b", "other", path.to_str().unwrap()]);

    // When
    let result = s.service.remove_with(&id, &path, mode, &[Blocker::Uncommitted], 0);

    // Then
    let message = result.unwrap_err().to_string();
    assert!(message.contains(&format!("was moved to {}", moved.display())), "{message}");
    assert_eq!(read(&moved.join("work.txt")), "mine");
    assert!(path.join("packages").exists());
}

/// The list still has the old place, where by then the folder of the other one is.
#[test]
fn given_worktree_that_is_moved_and_replaced_while_git_lists_when_refreshing_then_each_folder_keeps_its_id() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    let moved = path.with_file_name("moved");
    let (repo, old, new) = (s.repo.display(), path.display(), moved.display());
    let swap = format!("git -C '{repo}' worktree move '{old}' '{new}'; git -C '{repo}' worktree add -b other '{old}'");
    s.service = s.world.service_after_listing(&swap);

    // When
    s.service.refresh(&s.project).unwrap();

    // Then
    assert_eq!(s.service.workspace(&id).unwrap().path.as_path(), moved);
    assert!(path.join("packages").exists());
    assert_eq!(s.service.all().len(), 3);
}

/// The user confirmed the end of the terminals that were there, and those have ended.
#[test]
fn given_terminal_that_came_after_the_others_ended_when_removing_then_it_is_refused() {
    // Given
    let mut s = setup();
    let (id, path) = s.create("fix");
    s.world.set_sessions(Known::Yes(1));

    // When
    let result = s.service.remove_with(&id, &path, RemovalMode::Archive, &[Blocker::LiveSessions], 0);

    // Then
    assert_eq!(blocked(result), [Blocker::LiveSessions]);
    assert!(path.exists());
}
