//! Changes of real working trees: nothing may be shown wrongly, and nothing may be lost that the user did not choose.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::{Path, PathBuf};

use kw_app::ports::{Gap, Git, GitError, SourceControl};
use kw_core::git::{ChangeKind, Side};
use kw_core::path::CanonicalPath;
use kw_core::source_control::{
    Area, BaseState, ChangedFile, Comparison, Content, Digest, Discard, Distance, Exchange, LineCount, Operation,
    Scope, Versions,
};
use kw_git::SystemGit;
use rstest::rstest;
use support::{World, git, git_adapter, git_command, read, write};

const FILE: &str = "packages/web/src/main.ts";

struct Repo {
    world: World,
    root: PathBuf,
    git: SystemGit,
}

fn canonical(path: &Path) -> CanonicalPath {
    CanonicalPath::new(std::fs::canonicalize(path).unwrap()).unwrap()
}

fn repo() -> Repo {
    let world = World::new();
    let root = world.monorepo("app");
    Repo { world, root, git: git_adapter() }
}

fn paths(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

fn text(content: &str) -> Content {
    Content::Text(content.into())
}

impl Repo {
    fn dir(&self) -> CanonicalPath {
        CanonicalPath::new(&self.root).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.root, args)
    }

    fn write(&self, path: &str, content: &str) {
        write(&self.root.join(path), content);
    }

    fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", message]);
    }

    /// `C path` for conflicts, `M path` for changes, `S path` for what is staged.
    fn list(&self) -> Vec<String> {
        let area = |file: &ChangedFile| match file.area {
            Area::Conflicts => "C",
            Area::Changes => "M",
            Area::Staged => "S",
        };
        let tree = self.git.working_tree(&self.dir()).unwrap();
        tree.files.iter().map(|file| format!("{} {}", area(file), file.path.display())).collect()
    }

    fn versions(&self, path: &str, comparison: Comparison) -> Versions {
        self.git.versions(&self.dir(), Path::new(path), None, &comparison).unwrap()
    }

    fn discard(&self, files: &[(&str, ChangeKind)]) -> Result<(), String> {
        let listed = self.git.working_tree(&self.dir()).unwrap().files;
        let as_seen = |(path, kind): &(&str, ChangeKind)| {
            let now = listed.iter().find(|file| file.path == Path::new(path) && file.kind == *kind);
            Discard { path: path.into(), kind: *kind, on_disk: now.map_or(0, |file| file.on_disk) }
        };
        let files: Vec<_> = files.iter().map(as_seen).collect();
        self.git.discard(&self.dir(), &files).map_err(|e| e.to_string())
    }

    /// `main` and `topic` have both changed the file.
    fn conflict(&self) {
        self.git(&["switch", "-qc", "topic"]);
        self.write(FILE, "topic\n");
        self.commit_all("topic");
        self.git(&["switch", "-q", "main"]);
        self.write(FILE, "main\n");
        self.commit_all("main");
        let merge = ["-c", "merge.conflictStyle=merge", "merge", "-q", "topic"];
        let merged = git_command(&self.root, &merge).output().unwrap();
        assert!(!merged.status.success());
    }

    /// Another repository that this one pushes to and pulls from.
    fn remote(&self) -> PathBuf {
        let remote = self.world.path("remote.git");
        git(&self.world.path(""), &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        self.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        remote
    }

    /// A commit somebody else pushes to the main branch of the remote.
    fn theirs(&self, remote: &Path, path: &str, content: &str) {
        let other = self.world.path("other");
        git(&self.world.path(""), &["clone", "-q", remote.to_str().unwrap(), "other"]);
        write(&other.join(path), content);
        git(&other, &["add", "-A"]);
        git(&other, &["commit", "-qm", "theirs"]);
        git(&other, &["push", "-q", "origin", "main"]);
    }
}

#[test]
fn given_changes_of_every_kind_when_listing_then_each_side_is_shown_with_its_own_lines() {
    // Given
    let repo = repo();
    repo.write("old.txt", "1\n2\n3\n4\n5\n6\n");
    repo.commit_all("more");
    repo.write(FILE, "one\ntwo\n");
    repo.git(&["add", FILE]);
    repo.write(FILE, "one\n");
    repo.git(&["mv", "old.txt", "new.txt"]);
    repo.write("caf\u{e9} \"x\".txt", "a\nb\n");

    // When
    let tree = repo.git.working_tree(&repo.dir()).unwrap();

    // Then
    let lines = |added, removed| Some(LineCount { added, removed });
    let seen: Vec<_> = tree.files.iter().map(|file| (file.area, file.path.to_str().unwrap(), file.lines)).collect();
    let expected = [
        (Area::Changes, "caf\u{e9} \"x\".txt", lines(2, 0)),
        (Area::Changes, FILE, lines(0, 1)),
        (Area::Staged, "new.txt", lines(0, 0)),
        (Area::Staged, FILE, lines(1, 0)),
    ];
    assert_eq!(seen, expected);
    assert_eq!(tree.files[2].original, Some("old.txt".into()));
}

#[test]
fn given_staged_and_newer_content_when_comparing_then_each_comparison_has_its_own_versions() {
    // Given
    let repo = repo();
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.write(FILE, "staged\n");
    repo.git(&["add", FILE]);
    repo.write(FILE, "newest\n");

    // When
    let kinds = [Comparison::Unstaged, Comparison::Staged, Comparison::Since(first.clone())];
    let seen = kinds.map(|kind| repo.versions(FILE, kind));
    let between = repo.versions(FILE, Comparison::Between(None, first));

    // Then
    let versions = |before: &str, after: &str| Versions { before: text(before), after: text(after) };
    assert_eq!(seen, [versions("staged\n", "newest\n"), versions("one\n", "staged\n"), versions("one\n", "newest\n")]);
    assert_eq!(between, Versions { before: Content::Missing, after: text("one\n") });
}

#[test]
fn given_staged_rename_with_a_new_edit_when_reading_one_file_then_it_keeps_its_original_path() {
    // Given
    let repo = repo();
    let renamed = "packages/web/src/renamed.ts";
    repo.write(FILE, "one\ntwo\nthree\nfour\nfive\n");
    repo.commit_all("longer");
    repo.git(&["mv", FILE, renamed]);
    repo.write(renamed, "one\ntwo\nthree\nfour\nfive\nsix\n");
    repo.write("packages/web/src/other.ts", "other\n");

    // When
    let tree = repo.git.working_file(&repo.dir(), Path::new(renamed)).unwrap();

    // Then
    let seen: Vec<_> =
        tree.files.iter().map(|file| (file.area, file.path.as_path(), file.original.as_deref())).collect();
    let renamed = Path::new(renamed);
    assert_eq!(seen, [(Area::Changes, renamed, None), (Area::Staged, renamed, Some(Path::new(FILE)))]);
}

#[test]
fn given_staged_rename_with_an_unstaged_edit_when_looking_up_its_old_path_then_both_entries_stay() {
    // Given
    let repo = repo();
    let renamed = "packages/web/src/renamed.ts";
    repo.write(FILE, "one\ntwo\nthree\nfour\nfive\n");
    repo.commit_all("longer");
    repo.git(&["mv", FILE, renamed]);
    repo.write(renamed, "one\ntwo\nthree\nfour\nfive\nsix\n");

    // When
    let tree = repo.git.working_file(&repo.dir(), Path::new(FILE)).unwrap();

    // Then
    assert!(
        tree.files.iter().any(|file| {
            file.area == Area::Staged
                && file.path == Path::new(renamed)
                && file.original.as_deref() == Some(Path::new(FILE))
        }),
        "{:?}",
        tree.files
    );
    assert!(
        tree.files.iter().any(|file| file.area == Area::Changes && file.path == Path::new(renamed)),
        "{:?}",
        tree.files
    );
}

#[test]
fn given_paths_when_reading_a_scope_then_only_those_entries_are_returned_in_one_scan() {
    // Given
    let repo = repo();
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.write(FILE, "second\n");
    repo.write("packages/web/src/other.ts", "other\n");
    repo.commit_all("second");
    let second = repo.git(&["rev-parse", "HEAD"]);
    let dir = repo.dir();
    let wanted = paths(&[FILE]);

    // When
    let commit = repo.git.changes_at_many(&dir, &Scope::Commit(second), &wanted).unwrap();
    let since = repo.git.changes_at_many(&dir, &Scope::Since(Some(first)), &wanted).unwrap();

    // Then
    assert_eq!(commit.files.iter().map(|file| file.path.as_path()).collect::<Vec<_>>(), [Path::new(FILE)]);
    assert_eq!(since.files.iter().map(|file| file.path.as_path()).collect::<Vec<_>>(), [Path::new(FILE)]);
}

#[test]
fn given_staged_rename_with_a_new_edit_when_reading_a_scope_by_old_path_then_it_is_one_renamed_file() {
    // Given
    let repo = repo();
    let renamed = "packages/web/src/renamed.ts";
    repo.write(FILE, "one\ntwo\nthree\nfour\nfive\n");
    repo.commit_all("longer");
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["mv", FILE, renamed]);
    repo.write(renamed, "one\ntwo\nthree\nfour\nfive\nsix\n");
    repo.write("packages/web/src/other.ts", "other\n");
    let dir = repo.dir();

    // When
    let scope = Scope::Since(Some(first));
    let set = repo.git.changes_at_many(&dir, &scope, &paths(&[FILE])).unwrap();

    // Then
    let seen: Vec<_> = set.files.iter().map(|file| (file.path.as_path(), file.original.as_deref())).collect();
    assert_eq!(seen, [(Path::new(renamed), Some(Path::new(FILE)))]);
}

#[rstest]
#[case::new_file("new.txt", Content::Missing, text("new\n"))]
#[case::deleted_file(FILE, text("one\n"), Content::Missing)]
#[case::binary_file("logo.png", Content::Missing, Content::Binary)]
#[case::utf16_file("wide.txt", Content::Missing, text("hi\n"))]
#[case::huge_file("huge.txt", Content::Missing, Content::TooLarge)]
#[case::link("link", Content::Missing, text("/etc/passwd"))]
#[case::file_behind_a_link("folder/passwd", Content::Missing, Content::Missing)]
#[case::name_with_wildcards("*.t?t", Content::Missing, text("star\n"))]
fn given_unusual_file_when_comparing_then_its_content_is_shown_as_what_it_is(
    #[case] path: &str,
    #[case] before: Content,
    #[case] after: Content,
) {
    // Given
    let repo = repo();
    repo.write("new.txt", "new\n");
    repo.write("*.t?t", "star\n");
    std::fs::remove_file(repo.root.join(FILE)).unwrap();
    std::fs::write(repo.root.join("logo.png"), b"\x89PNG\0\0").unwrap();
    std::fs::write(repo.root.join("wide.txt"), b"\xff\xfeh\0i\0\n\0").unwrap();
    std::fs::File::create(repo.root.join("huge.txt")).unwrap().set_len(11 * 1024 * 1024).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", repo.root.join("link")).unwrap();
    std::os::unix::fs::symlink("/etc", repo.root.join("folder")).unwrap();

    // When
    let versions = repo.versions(path, Comparison::Unstaged);

    // Then
    assert_eq!(versions, Versions { before, after });
}

#[rstest]
#[case::above("../secret")]
#[case::absolute("/etc/passwd")]
#[case::data_of_git(".git/config")]
#[case::nothing("")]
fn given_path_outside_the_working_tree_when_asking_for_anything_then_it_is_refused(#[case] path: &str) {
    // Given
    let repo = repo();
    write(&repo.world.path("secret"), "secret");
    let (dir, path) = (repo.dir(), PathBuf::from(path));

    // When
    let read = repo.git.versions(&dir, &path, None, &Comparison::Unstaged);
    let staged = repo.git.stage(&dir, std::slice::from_ref(&path));
    let discarded = repo.git.discard(&dir, &[Discard { path, kind: ChangeKind::Untracked, on_disk: 0 }]);

    // Then
    assert!(read.is_err() && staged.is_err() && discarded.is_err());
    assert_eq!(read_secret(&repo), "secret");
}

fn read_secret(repo: &Repo) -> String {
    read(&repo.world.path("secret"))
}

#[test]
fn given_commit_that_does_not_exist_when_comparing_then_it_is_an_error_and_no_empty_version() {
    // Given
    let repo = repo();
    let missing = "0123456789012345678901234567890123456789";

    // When
    let versions = repo.git.versions(&repo.dir(), Path::new(FILE), None, &Comparison::Since(missing.into()));

    // Then
    assert!(versions.unwrap_err().to_string().contains(missing));
}

#[test]
fn given_names_that_look_like_patterns_when_staging_and_unstaging_then_only_those_files_change() {
    // Given
    let repo = repo();
    ["*.txt", "a.txt", "-n", ":(top)x"].iter().for_each(|name| repo.write(name, "x\n"));
    let dir = repo.dir();

    // When
    repo.git.stage(&dir, &paths(&["*.txt", "-n", ":(top)x"])).unwrap();
    let staged = repo.list();
    repo.git.unstage(&dir, &paths(&["*.txt"])).unwrap();

    // Then
    assert_eq!(staged, ["M a.txt", "S *.txt", "S -n", "S :(top)x"]);
    assert_eq!(repo.list(), ["M *.txt", "M a.txt", "S -n", "S :(top)x"]);
}

#[test]
fn given_repository_without_commits_when_working_with_it_then_the_first_commit_can_be_made() {
    // Given
    let world = World::new();
    let root = world.path("empty");
    write(&root.join("a.txt"), "a\n");
    git(&root, &["init", "-q", "-b", "main"]);
    let repo = Repo { world, root, git: git_adapter() };
    let dir = repo.dir();

    // When
    repo.git.stage(&dir, &paths(&["a.txt"])).unwrap();
    repo.git.unstage(&dir, &paths(&["a.txt"])).unwrap();
    let unstaged = repo.list();
    repo.git.stage(&dir, &paths(&["a.txt"])).unwrap();
    let versions = repo.versions("a.txt", Comparison::Staged);
    let log = repo.git.log(&dir, 10).unwrap();
    repo.git.commit(&dir, "first\n\n# not a comment").unwrap();

    // Then
    assert_eq!(unstaged, ["M a.txt"]);
    assert_eq!(versions, Versions { before: Content::Missing, after: text("a\n") });
    assert_eq!((log.len(), repo.list().len()), (0, 0));
    assert_eq!(repo.git(&["log", "--format=%B"]), "first\n\n# not a comment");
}

#[test]
fn given_file_with_staged_and_newer_changes_when_discarding_then_what_is_staged_stays() {
    // Given
    let repo = repo();
    repo.write(FILE, "staged\n");
    repo.git(&["add", FILE]);
    repo.write(FILE, "newer\n");

    // When
    repo.discard(&[(FILE, ChangeKind::Modified)]).unwrap();

    // Then
    assert_eq!(read(&repo.root.join(FILE)), "staged\n");
    assert_eq!(repo.list(), [format!("S {FILE}")]);
}

#[test]
fn given_new_and_deleted_files_when_discarding_then_only_the_chosen_ones_change() {
    // Given
    let repo = repo();
    repo.write("notes/deep/a.txt", "a\n");
    repo.write("notes/b.txt", "b\n");
    repo.write("named.txt", "n\n");
    repo.git(&["add", "-N", "named.txt"]);
    std::fs::remove_file(repo.root.join(FILE)).unwrap();

    // When
    let files =
        [("notes/deep/a.txt", ChangeKind::Untracked), ("named.txt", ChangeKind::Added), (FILE, ChangeKind::Deleted)];
    repo.discard(&files).unwrap();

    // Then
    assert_eq!(repo.list(), ["M notes/b.txt"]);
    assert_eq!(read(&repo.root.join(FILE)), "one\n");
    assert!(!repo.root.join("notes/deep").exists() && !repo.root.join("named.txt").exists());
}

#[test]
fn given_file_that_is_not_as_the_user_saw_it_when_discarding_then_nothing_is_thrown_away() {
    // Given
    let repo = repo();
    repo.write("a.txt", "a\n");
    repo.write(FILE, "changed\n");
    repo.git(&["add", "a.txt"]);

    // When
    let refused = repo.discard(&[(FILE, ChangeKind::Modified), ("a.txt", ChangeKind::Untracked)]).unwrap_err();

    // Then
    assert!(refused.contains("a.txt has changed since"), "{refused}");
    assert_eq!((read(&repo.root.join(FILE)), read(&repo.root.join("a.txt"))), ("changed\n".into(), "a\n".into()));
}

#[rstest]
#[case::changed(FILE)]
#[case::new("new.txt")]
fn given_file_with_more_in_it_than_the_user_saw_when_discarding_then_it_stays(#[case] path: &str) {
    // Given
    let repo = repo();
    repo.write(path, "seen\n");
    let seen: Vec<_> = repo.git.working_tree(&repo.dir()).unwrap().files.iter().map(Discard::from).collect();
    repo.write(path, "seen\nand more\n");

    // When
    let refused = repo.git.discard(&repo.dir(), &seen).unwrap_err().to_string();

    // Then
    assert!(refused.contains("has changed since"), "{refused}");
    assert_eq!(read(&repo.root.join(path)), "seen\nand more\n");
}

#[rstest]
#[case::file_in_place_of_a_folder("packages/web", None)]
#[case::folder_in_place_of_the_file(FILE, Some("inside.txt"))]
fn given_something_else_in_the_place_of_a_deleted_file_when_discarding_the_deletion_then_it_stays(
    #[case] place: &str,
    #[case] inside: Option<&str>,
) {
    // Given
    let repo = repo();
    std::fs::rename(repo.root.join("packages"), repo.world.path("old")).unwrap();
    let place = inside.map_or(PathBuf::from(place), |name| Path::new(place).join(name));
    repo.write(place.to_str().unwrap(), "precious\n");

    // When
    let refused = repo.discard(&[(FILE, ChangeKind::Deleted)]).unwrap_err();

    // Then
    assert!(refused.contains("something else is in the place"), "{refused}");
    assert_eq!(read(&repo.root.join(place)), "precious\n");
}

#[test]
fn given_repository_inside_when_discarding_it_then_it_is_not_deleted() {
    // Given
    let repo = repo();
    repo.write("inner/a.txt", "a\n");
    git(&repo.root.join("inner"), &["init", "-q"]);
    git(&repo.root.join("inner"), &["add", "-A"]);
    git(&repo.root.join("inner"), &["commit", "-qm", "inner"]);
    let listed = repo.list();

    // When
    let result = repo.discard(&[("inner/", ChangeKind::Untracked)]);

    // Then
    assert_eq!(listed, ["M inner/"]);
    assert!(result.is_err());
    assert_eq!(read(&repo.root.join("inner/a.txt")), "a\n");
}

#[test]
fn given_merge_with_a_conflict_when_working_with_it_then_it_is_only_solved_by_saying_so() {
    // Given
    let repo = repo();
    repo.conflict();
    let dir = repo.dir();

    // When
    let tree = repo.git.working_tree(&dir).unwrap();
    let staged = repo.git.stage(&dir, &paths(&[FILE]));
    let still = repo.list();
    let ours = repo.versions(FILE, Comparison::Unstaged).before;
    let since = repo.git.changes_since(&dir, "main").unwrap();
    repo.write(FILE, "both\n");
    repo.git.resolve(&dir, &paths(&[FILE])).unwrap();
    let pulled = repo.git.exchange(&dir, Exchange::Pull);
    repo.git.commit(&dir, "merge both").unwrap();

    // Then
    let sides = tree.files[0].conflict.map(|conflict| (conflict.ours, conflict.theirs));
    assert_eq!((tree.operation, sides), (Some(Operation::Merge), Some((Side::Changed, Side::Changed))));
    assert_eq!(tree.files[0].lines, None);
    assert!(staged.unwrap_err().to_string().contains("resolve it first"));
    assert_eq!((still, ours), (vec![format!("C {FILE}")], text("main\n")));
    assert_eq!(since.files.len(), 1, "{since:?}");
    assert!(pulled.unwrap_err().to_string().contains("finish or abort the merge first"));
    assert_eq!(repo.git(&["log", "-1", "--format=%s %p"]).split(' ').count(), 4);
}

#[test]
fn given_branch_with_commits_and_other_changes_when_comparing_with_its_base_then_all_of_them_are_listed() {
    // Given
    let repo = repo();
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["switch", "-qc", "topic"]);
    repo.write("committed.txt", "a\nb\n");
    repo.commit_all("topic");
    repo.write(FILE, "changed\n");
    repo.write("new.txt", "n\n");
    repo.git(&["switch", "-q", "-c", "other", "main", "--merge"]);
    repo.write("other.txt", "o\n");
    repo.git(&["add", "other.txt"]);
    repo.git(&["commit", "-qm", "other"]);
    repo.git(&["branch", "-f", "main", "other"]);
    repo.git(&["switch", "-q", "topic"]);

    // When
    let set = repo.git.changes_since(&repo.dir(), "main").unwrap();
    let incoming = repo.git.changes_of(&repo.dir(), "main").unwrap();

    // Then
    let theirs = repo.git(&["rev-parse", "main"]);
    let new: Vec<_> = incoming.files.iter().map(|file| (file.path.to_str().unwrap(), file.kind)).collect();
    assert_eq!(
        (incoming.comparison, new),
        (Comparison::Between(Some(first.clone()), theirs), vec![("other.txt", ChangeKind::Added)])
    );
    let files: Vec<_> = set.files.iter().map(|file| (file.path.to_str().unwrap(), file.kind)).collect();
    let expected =
        [("committed.txt", ChangeKind::Added), ("new.txt", ChangeKind::Untracked), (FILE, ChangeKind::Modified)];
    assert_eq!((set.comparison, files), (Comparison::Since(first), expected.to_vec()));
    assert_eq!(set.files[0].lines, Some(LineCount { added: 2, removed: 0 }));
}

#[test]
fn given_commits_when_asking_what_they_changed_then_the_first_one_has_everything_as_new() {
    // Given
    let repo = repo();
    repo.git(&["mv", FILE, "moved.ts"]);
    repo.commit_all("move it");

    // When
    let log = repo.git.log(&repo.dir(), 10).unwrap();
    let sets: Vec<_> = log.iter().map(|commit| repo.git.changes_in(&repo.dir(), &commit.id).unwrap()).collect();

    // Then
    assert_eq!(log.iter().map(|commit| commit.subject.as_str()).collect::<Vec<_>>(), ["move it", "init"]);
    assert_eq!(sets[0].comparison, Comparison::Between(Some(log[1].id.clone()), log[0].id.clone()));
    assert_eq!((sets[0].files.len(), &sets[0].files[0].original), (1, &Some(FILE.into())));
    let kinds: Vec<_> = sets[1].files.iter().map(|file| file.kind).collect();
    assert_eq!(
        (&sets[1].comparison, kinds),
        (&Comparison::Between(None, log[1].id.clone()), vec![ChangeKind::Added; 2])
    );
}

#[test]
fn given_new_branch_when_pushing_and_pulling_then_it_follows_the_remote_one() {
    // Given
    let repo = repo();
    let remote = repo.remote();
    let dir = repo.dir();

    // When
    repo.git.exchange(&dir, Exchange::Push).unwrap();
    let upstream = repo.git.working_tree(&dir).unwrap().upstream;
    git(&repo.world.path(""), &["clone", "-q", remote.to_str().unwrap(), "other"]);
    let other = repo.world.path("other");
    write(&other.join("theirs.txt"), "t\n");
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-qm", "theirs"]);
    git(&other, &["push", "-q"]);
    repo.write("ours.txt", "o\n");
    repo.commit_all("ours");
    repo.git.exchange(&dir, Exchange::Fetch).unwrap();
    let apart = repo.git.working_tree(&dir).unwrap();
    repo.git.exchange(&dir, Exchange::Pull).unwrap();
    repo.git.exchange(&dir, Exchange::Push).unwrap();

    // Then
    assert_eq!((upstream.as_deref(), apart.ahead, apart.behind), (Some("origin/main"), 1, 1));
    assert!(repo.root.join("theirs.txt").exists());
    assert_eq!(git(&remote, &["rev-parse", "main"]), repo.git(&["rev-parse", "HEAD"]));
}

/// How often git was told to add something.
fn tries(trace: &Path) -> usize {
    std::fs::read_to_string(trace).unwrap_or_default().lines().filter(|line| line.contains("built-in: git add")).count()
}

/// Every command that git runs is written to `trace`.
fn traced(repo: &mut Repo) -> PathBuf {
    let trace = repo.world.path("trace");
    let mut env = support::isolated();
    env.push(("GIT_TRACE".to_owned(), trace.clone().into_os_string()));
    repo.git = SystemGit::with_env(env);
    trace
}

/// As another git does while it works. It is done when ours has begun for the second time.
fn hold_index(repo: &Repo, trace: PathBuf) -> std::thread::JoinHandle<()> {
    let lock = repo.root.join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    std::thread::spawn(move || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while tries(&trace) < 2 && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::fs::remove_file(lock).unwrap();
    })
}

#[test]
fn given_index_another_git_holds_for_a_moment_when_staging_then_it_waits() {
    // Given
    let mut repo = repo();
    repo.write("a.txt", "a\n");
    let trace = traced(&mut repo);
    let release = hold_index(&repo, trace);

    // When
    let staged = repo.git.stage(&repo.dir(), &paths(&["a.txt"]));

    // Then
    release.join().unwrap();
    staged.unwrap();
    assert_eq!(repo.list(), ["S a.txt"]);
}

#[test]
fn given_worktree_that_was_deleted_when_listing_then_the_error_names_the_folder() {
    // Given
    let repo = repo();
    let dir = repo.dir();
    std::fs::rename(&repo.root, repo.world.path("elsewhere")).unwrap();

    // When
    let tree = repo.git.working_tree(&dir);

    // Then
    let why = tree.unwrap_err().to_string();
    assert_eq!(why, format!("cannot run git: the folder {dir} is gone"));
}

#[rstest]
#[case::plain("plain", "plain/packages/web")]
#[case::line_break_inside("a\npp", "a\npp/packages/web")]
#[case::line_break_at_the_end("app\n", "app\n/packages/web")]
fn given_folder_in_a_repository_or_a_linked_worktree_when_locating_then_all_folders_are_found(
    #[case] name: &str,
    #[case] below: &str,
) {
    // Given
    let repo = repo();
    let (root, linked) = (repo.world.path(name), repo.world.path(&format!("linked {name}")));
    git(&repo.root, &["clone", "-q", ".", root.to_str().unwrap()]);
    write(&root.join("packages/web/a"), "a");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "more"]);
    git(&root, &["worktree", "add", "-q", "-b", "other", linked.to_str().unwrap()]);

    // When
    let main = repo.git.locate(&canonical(&repo.world.path(below))).unwrap();
    let other = repo.git.locate(&canonical(&linked.join("packages/web"))).unwrap();

    // Then
    let common = canonical(&root.join(".git"));
    let of = |toplevel: &Path| (Some(canonical(toplevel)), Some(canonical(&root)), common.clone());
    assert_eq!((main.toplevel, main.main_root, main.common_dir), of(&root));
    assert_eq!((other.toplevel, other.main_root, other.common_dir), of(&linked));
}

#[rstest]
#[case::root("app", "")]
#[case::deep_folder("app", "packages/web")]
#[case::folder_in_a_linked_worktree("linked", "packages/web")]
fn given_git_without_a_list_that_ends_in_nul_when_locating_then_the_worktrees_are_found(
    #[case] name: &str,
    #[case] below: &str,
) {
    // Given
    let repo = repo();
    repo.write("packages/web/a", "a");
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-qm", "more"]);
    let other = repo.world.path("linked");
    repo.git(&["worktree", "add", "-q", "-b", "other", other.to_str().unwrap()]);
    let git = repo.world.old_git();
    let top = repo.world.path(name);

    // When
    let found = git.locate(&canonical(&top.join(below))).unwrap();
    let listed = git.worktrees(&canonical(&repo.root)).unwrap();

    // Then
    assert_eq!((found.toplevel, found.main_root), (Some(canonical(&top)), Some(canonical(&repo.root))));
    let listed: Vec<_> = listed.into_iter().map(|w| (w.path, w.branch)).collect();
    let main = canonical(&repo.root).as_path().to_path_buf();
    let other = canonical(&other).as_path().to_path_buf();
    assert_eq!(listed, [(main, Some("main".to_owned())), (other, Some("other".to_owned()))]);
}

#[test]
fn given_file_that_does_not_exist_when_staging_then_it_fails_at_once() {
    // Given
    let mut repo = repo();
    let trace = traced(&mut repo);

    // When
    let staged = repo.git.stage(&repo.dir(), &paths(&["nothing.txt"]));

    // Then
    assert!(staged.is_err());
    assert_eq!(tries(&trace), 1);
}

/// Of a series of commits. Between two of them nothing else tells what goes on.
#[rstest]
#[case::reverting("revert 1234567 one\n", Operation::Revert)]
#[case::picking("pick 1234567 one\n", Operation::CherryPick)]
fn given_series_that_waits_between_two_commits_when_listing_then_its_kind_is_told(
    #[case] todo: &str,
    #[case] expected: Operation,
) {
    // Given
    let repo = repo();
    repo.write(".git/sequencer/todo", todo);

    // When
    let tree = repo.git.working_tree(&repo.dir()).unwrap();

    // Then
    assert_eq!(tree.operation, Some(expected));
}

/// Its lines are not worth the time to read all of it.
#[test]
fn given_large_new_file_when_listing_then_only_small_ones_are_counted() {
    // Given
    let repo = repo();
    repo.write("large.txt", &"\n".repeat(2 * 1024 * 1024 + 1));
    repo.write("small.txt", "a\nb\n");

    // When
    let tree = repo.git.working_tree(&repo.dir()).unwrap();

    // Then
    let lines: Vec<_> = tree.files.iter().map(|file| file.lines).collect();
    assert_eq!(lines, [None, Some(LineCount { added: 2, removed: 0 })]);
}

/// `git switch -c fix origin/main` makes such a branch. git refuses to push it, too.
#[test]
fn given_branch_made_from_the_remote_main_one_when_pushing_then_it_gets_a_branch_of_its_own() {
    // Given
    let repo = repo();
    let remote = repo.remote();
    repo.git(&["push", "-q", "-u", "origin", "main"]);
    let main = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["switch", "-q", "-c", "fix", "--track", "origin/main"]);
    repo.write("ours.txt", "o\n");
    repo.commit_all("ours");

    // When
    repo.git.exchange(&repo.dir(), Exchange::Push).unwrap();

    // Then
    assert_eq!(git(&remote, &["rev-parse", "main"]), main);
    assert_eq!(git(&remote, &["rev-parse", "fix"]), repo.git(&["rev-parse", "HEAD"]));
    assert_eq!(repo.git(&["rev-parse", "--abbrev-ref", "fix@{upstream}"]), "origin/fix");
}

/// Nobody can tell which of the two the user means.
#[rstest]
#[case::one_that_is_not_the_main_one(&["push", "-q", "-u", "origin", "main:shared"], "shared")]
#[case::one_of_the_same_name_is_there(&["push", "-q", "origin", "main:fix", "main:main"], "main")]
fn given_branch_that_follows_one_with_another_name_when_pushing_then_nothing_is_pushed(
    #[case] first: &[&str],
    #[case] followed: &str,
) {
    // Given
    let repo = repo();
    let remote = repo.remote();
    repo.git(first);
    repo.git(&["switch", "-q", "-c", "fix", "--track", &format!("origin/{followed}")]);
    repo.write("ours.txt", "o\n");
    repo.commit_all("ours");
    let before = git(&remote, &["for-each-ref"]);

    // When
    let pushed = repo.git.exchange(&repo.dir(), Exchange::Push);

    // Then
    let why = pushed.unwrap_err().to_string();
    assert!(why.contains(&format!("fix follows origin/{followed}")), "{why}");
    assert_eq!(git(&remote, &["for-each-ref"]), before);
}

/// `git push .` would write into the local branch.
#[test]
fn given_branch_that_follows_a_local_one_when_pushing_then_it_is_published() {
    // Given
    let repo = repo();
    let remote = repo.remote();
    let main = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["switch", "-q", "-c", "fix", "--track", "main"]);
    repo.write("ours.txt", "o\n");
    repo.commit_all("ours");

    // When
    repo.git.exchange(&repo.dir(), Exchange::Push).unwrap();

    // Then
    assert_eq!(repo.git(&["rev-parse", "main"]), main);
    let branches = git(&remote, &["for-each-ref", "--format=%(refname) %(objectname)"]);
    assert_eq!(branches, format!("refs/heads/fix {}", repo.git(&["rev-parse", "HEAD"])));
}

#[test]
fn given_remote_with_names_of_its_own_when_pushing_then_the_branch_gets_that_name() {
    // Given
    let repo = repo();
    let remote = repo.remote();
    repo.git(&["config", "remote.origin.push", "refs/heads/main:refs/heads/me/main"]);

    // When
    repo.git.exchange(&repo.dir(), Exchange::Push).unwrap();

    // Then
    assert_eq!(git(&remote, &["for-each-ref", "--format=%(refname)"]), "refs/heads/me/main");
}

/// As with a fork: pulled from one repository, pushed to another one.
#[test]
fn given_branch_that_is_pushed_elsewhere_when_pushing_then_it_still_follows_the_first_one() {
    // Given
    let repo = repo();
    repo.remote();
    repo.git(&["push", "-q", "-u", "origin", "main"]);
    let fork = repo.world.path("fork.git");
    git(&repo.world.path(""), &["init", "-q", "--bare", "-b", "main", "fork.git"]);
    repo.git(&["remote", "add", "fork", fork.to_str().unwrap()]);
    repo.git(&["config", "remote.pushDefault", "fork"]);
    repo.git(&["config", "push.default", "current"]);

    // When
    repo.git.exchange(&repo.dir(), Exchange::Push).unwrap();

    // Then
    assert_eq!(git(&fork, &["rev-parse", "main"]), repo.git(&["rev-parse", "HEAD"]));
    assert_eq!(repo.git(&["rev-parse", "--abbrev-ref", "main@{upstream}"]), "origin/main");
}

#[test]
fn given_linked_worktree_when_staging_a_file_in_a_subfolder_then_the_main_one_is_untouched() {
    // Given
    let repo = repo();
    let linked = repo.world.path("fix");
    repo.git(&["worktree", "add", "-q", "-b", "fix", linked.to_str().unwrap()]);
    write(&linked.join(FILE), "fixed\n");
    let dir = CanonicalPath::new(&linked).unwrap();

    // When
    repo.git.stage(&dir, &paths(&[FILE])).unwrap();
    let tree = repo.git.working_tree(&dir).unwrap();

    // Then
    assert_eq!((tree.branch.as_deref(), tree.files[0].area), (Some("fix"), Area::Staged));
    assert_eq!(repo.list(), Vec::<String>::new());
}

/// Whoever shows a comparison asks for it again when the stamp is another one.
#[rstest]
#[case::changed("first text\n", "other text\n", true)]
#[case::untouched("first text\n", "", false)]
fn given_changed_file_when_it_is_written_again_then_its_stamp_tells_even_if_the_counts_stay(
    #[case] first: &str,
    #[case] second: &str,
    #[case] is_other: bool,
) {
    // Given
    let repo = repo();
    repo.write(FILE, first);
    let before = repo.git.working_tree(&repo.dir()).unwrap().files.remove(0);

    // When
    Some(second).filter(|text| !text.is_empty()).into_iter().for_each(|text| repo.write(FILE, text));
    let after = repo.git.working_tree(&repo.dir()).unwrap().files.remove(0);

    // Then
    assert_eq!((before.lines, before.stamp != after.stamp), (after.lines, is_other));
}

#[test]
fn given_ignored_files_when_asking_about_a_folder_then_only_those_are_named() {
    // Given
    let repo = repo();
    repo.write(".gitignore", "dist/\n*.log\n");
    repo.write("dist/deep/a.js", "");
    repo.write("caf\u{e9} \n.log", "");

    // When
    let asked = paths(&["dist", "dist/deep/a.js", "caf\u{e9} \n.log", "packages", "not-there.rs"]);
    let ignored = repo.git.ignored(&repo.dir(), &asked).unwrap();
    let none = repo.git.ignored(&repo.dir(), &paths(&["packages"])).unwrap();
    let outside = repo.git.ignored(&CanonicalPath::new("/").unwrap(), &paths(&["etc"]));

    // Then
    assert_eq!(ignored, paths(&["dist", "dist/deep/a.js", "caf\u{e9} \n.log"]).into_iter().collect());
    assert!(none.is_empty());
    assert!(outside.is_err());
}

#[test]
fn given_branch_with_work_of_every_kind_when_digesting_then_its_numbers_tell_how_far_it_came() {
    // Given
    let repo = repo();
    repo.git(&["switch", "-qc", "topic"]);
    repo.write("committed.txt", "a\nb\n");
    repo.commit_all("topic");
    repo.git(&["switch", "-q", "main"]);
    repo.write("main.txt", "m\n");
    repo.commit_all("main");
    repo.git(&["switch", "-q", "topic"]);
    repo.write(FILE, "changed\n");
    repo.write("new.txt", "1\n2\n3\n");

    // When
    let digest = repo.git.digest(&repo.dir(), Some("refs/heads/main")).unwrap();

    // Then
    let lines = LineCount { added: 6, removed: 1 };
    let distance = Distance { base: "refs/heads/main".into(), ahead: 1, behind: 1, lines };
    let expected =
        Digest { branch: Some("topic".into()), uncommitted: 2, distance: Some(distance), ..Digest::default() };
    assert_eq!(digest, expected);
}

#[test]
fn given_changes_in_a_submodule_that_git_ignores_when_digesting_then_they_count_as_in_the_list_of_changes() {
    // Given
    let repo = repo();
    let own = repo.dir().as_path().to_str().unwrap().to_owned();
    repo.git(&["-c", "protocol.file.allow=always", "submodule", "add", "-q", &own, "inner"]);
    repo.git(&["config", "-f", ".gitmodules", "submodule.inner.ignore", "all"]);
    repo.commit_all("inner");
    repo.write("inner/new.txt", "n\n");

    // When
    let digest = repo.git.digest(&repo.dir(), None).unwrap();
    let tree = repo.git.working_tree(&repo.dir()).unwrap();

    // Then
    assert_eq!((digest.uncommitted, tree.files.len()), (1, 1));
}

#[test]
fn given_merge_with_a_conflict_when_digesting_then_it_is_told() {
    // Given
    let repo = repo();
    repo.conflict();

    // When
    let digest = repo.git.digest(&repo.dir(), None).unwrap();

    // Then
    assert_eq!((digest.uncommitted, digest.conflicts, digest.operation), (1, 1, Some(Operation::Merge)));
}

#[rstest]
#[case::gone("refs/remotes/origin/gone")]
#[case::looks_like_an_option("--output=stolen")]
#[case::has_nothing_in_common("refs/heads/apart")]
fn given_base_that_cannot_be_compared_with_when_digesting_then_the_rest_is_still_told(#[case] base: &str) {
    // Given
    let repo = repo();
    repo.git(&["switch", "-q", "--orphan", "apart"]);
    repo.git(&["commit", "-qm", "apart", "--allow-empty"]);
    repo.git(&["switch", "-q", "main"]);
    repo.write("new.txt", "n\n");

    // When
    let digest = repo.git.digest(&repo.dir(), Some(base)).unwrap();

    // Then
    assert_eq!(
        (digest.branch.as_deref(), digest.uncommitted, digest.distance, digest.base),
        (Some("main"), 1, None, BaseState::Unknown)
    );
    assert!(!repo.root.join("stolen").exists());
}

#[test]
fn given_repository_without_commits_when_digesting_then_its_base_has_no_commits() {
    // Given
    let world = World::new();
    let root = world.path("empty");
    write(&root.join("README.md"), "hello\n");
    git(&root, &["init", "-q", "-b", "main"]);
    let dir = canonical(&root);

    // When
    let digest = git_adapter().digest(&dir, None).unwrap();

    // Then
    assert_eq!((digest.base, digest.distance.is_none()), (BaseState::NoCommits, true));
}

#[test]
fn given_branches_here_and_on_a_remote_when_listing_then_the_last_used_comes_first_and_no_other_names() {
    // Given
    let repo = repo();
    repo.remote();
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
    repo.git(&["switch", "-qc", "feature/new"]);
    let commit = ["commit", "-qm", "later", "--allow-empty"];
    let output = git_command(&repo.root, &commit).env("GIT_COMMITTER_DATE", "2040-01-01T00:00:00Z").output();
    assert!(output.unwrap().status.success());

    // When
    let branches = repo.git.branches(&repo.dir()).unwrap();

    // Then
    let labels: Vec<_> = branches.iter().map(|branch| branch.label()).collect();
    assert_eq!(labels[0], "feature/new");
    assert_eq!(labels[1..].iter().collect::<std::collections::BTreeSet<_>>(), ["main", "origin/main"].iter().collect());
    assert_eq!(branches[0].time, 2_208_988_800);
}

#[test]
fn given_new_commits_on_the_remote_when_merging_the_base_then_they_are_fetched_and_merged() {
    // Given
    let repo = repo();
    let remote = repo.remote();
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["switch", "-qc", "topic"]);
    repo.write("ours.txt", "o\n");
    repo.commit_all("ours");
    repo.write("draft.txt", "not committed\n");
    repo.theirs(&remote, "theirs.txt", "t\n");

    // When
    repo.git.merge(&repo.dir(), "refs/remotes/origin/main").unwrap();

    // Then
    let digest = repo.git.digest(&repo.dir(), Some("refs/remotes/origin/main")).unwrap();
    let distance = digest.distance.unwrap();
    assert_eq!((distance.behind, distance.ahead), (0, 2));
    assert_eq!(
        (read(&repo.root.join("theirs.txt")), read(&repo.root.join("draft.txt"))),
        ("t\n".into(), "not committed\n".into())
    );
}

#[test]
fn given_changes_on_both_sides_when_merging_the_base_then_the_conflict_is_told_and_a_second_try_refused() {
    // Given
    let repo = repo();
    repo.git(&["switch", "-qc", "topic"]);
    repo.write(FILE, "topic\n");
    repo.commit_all("topic");
    repo.git(&["switch", "-q", "main"]);
    repo.write(FILE, "main\n");
    repo.commit_all("main");
    repo.git(&["switch", "-q", "topic"]);

    // When
    let first = repo.git.merge(&repo.dir(), "refs/heads/main").unwrap_err().to_string();
    let second = repo.git.merge(&repo.dir(), "refs/heads/main").unwrap_err().to_string();

    // Then
    assert!(first.contains("one file has a conflict") && first.contains("git merge --abort"), "{first}");
    assert!(second.contains("finish or abort the merge first"), "{second}");
}

#[test]
fn given_uncommitted_change_the_merge_would_overwrite_when_merging_then_nothing_is_lost() {
    // Given
    let repo = repo();
    repo.git(&["branch", "topic"]);
    repo.write(FILE, "main\n");
    repo.commit_all("main");
    repo.git(&["switch", "-q", "topic"]);
    repo.write(FILE, "mine\n");

    // When
    let refusal = repo.git.merge(&repo.dir(), "refs/heads/main").unwrap_err().to_string();

    // Then
    assert!(refusal.contains(FILE), "{refusal}");
    assert_eq!(read(&repo.root.join(FILE)), "mine\n");
    assert_eq!(repo.git.digest(&repo.dir(), None).unwrap().operation, None);
}

#[rstest]
#[case::no_branch(&["switch", "-q", "--detach"], "refs/heads/main", "no branch is checked out")]
#[case::option(&["status", "-s"], "--abort", "")]
fn given_nothing_to_merge_into_or_from_when_merging_then_it_is_refused(
    #[case] before: &[&str],
    #[case] base: &str,
    #[case] why: &str,
) {
    // Given
    let repo = repo();
    repo.git(before);

    // When
    let result = repo.git.merge(&repo.dir(), base);

    // Then
    assert!(result.unwrap_err().to_string().contains(why));
}

/// One takes from `upstream` and pushes to `origin`, as the manual of git describes it.
#[test]
fn given_branch_that_follows_another_remote_when_asking_where_it_goes_then_the_remote_it_is_pushed_to_counts() {
    // Given
    let repo = repo();
    repo.remote();
    let theirs = repo.world.path("theirs.git");
    git(&repo.world.path(""), &["init", "-q", "--bare", "theirs.git"]);
    repo.git(&["remote", "add", "upstream", theirs.to_str().unwrap()]);
    repo.git(&["push", "-q", "upstream", "main"]);
    repo.git(&["config", "remote.pushDefault", "origin"]);
    repo.git(&["switch", "-qc", "fix", "--track", "upstream/main"]);
    repo.git(&["commit", "-qm", "one", "--allow-empty"]);

    // When
    let before = repo.git.push_place(&repo.dir()).unwrap();
    repo.git.exchange(&repo.dir(), Exchange::Push).unwrap();
    let after = repo.git.push_place(&repo.dir()).unwrap();
    repo.git(&["commit", "-qm", "two", "--allow-empty"]);
    let more = repo.git.push_place(&repo.dir()).unwrap();

    // Then
    assert_eq!((before.remote.name.as_str(), before.branch.as_str(), before.gap), ("origin", "fix", None));
    assert_eq!(after.gap, Some(Gap { ahead: 0, behind: 0 }));
    assert_eq!(more.gap, Some(Gap { ahead: 1, behind: 0 }));
}

#[rstest]
#[case::simple("refs/remotes/origin/fix/login", Some(("origin", "fix/login")))]
#[case::remote_with_a_slash("refs/remotes/origin/fork/main", Some(("origin/fork", "main")))]
#[case::gone("refs/remotes/gone/main", None)]
#[case::own("refs/heads/origin/main", None)]
fn given_ref_of_a_remote_when_splitting_it_then_the_name_there_is_known(
    #[case] name: &str,
    #[case] expected: Option<(&str, &str)>,
) {
    // Given
    let repo = repo();
    repo.remote();
    repo.git(&["config", "remote.origin/fork.url", "/nowhere"]);

    // When
    let followed = repo.git.followed(&repo.dir(), name).unwrap();

    // Then
    assert_eq!(followed.as_ref().map(|(remote, name)| (remote.as_str(), name.as_str())), expected);
}

#[test]
fn given_branch_before_and_after_pushing_when_asking_where_it_goes_then_only_a_pushed_one_is_there() {
    // Given
    let repo = repo();
    let remote = repo.remote();
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["switch", "-qc", "fix/login", "--track", "origin/main"]);

    // When
    let before = repo.git.push_place(&repo.dir()).unwrap();
    repo.git.exchange(&repo.dir(), Exchange::Push).unwrap();
    let after = repo.git.push_place(&repo.dir()).unwrap();
    repo.git(&["switch", "-q", "--detach"]);
    let detached = repo.git.push_place(&repo.dir());

    // Then
    assert!(matches!(detached, Err(GitError::Refused(_))), "{detached:?}");
    assert_eq!((before.branch.as_str(), before.gap), ("fix/login", None));
    assert_eq!(after.gap, Some(Gap::default()));
    assert_eq!((after.branch.as_str(), after.remote.url.as_str()), ("fix/login", remote.to_str().unwrap()));
}

#[test]
fn given_place_to_push_to_when_the_branch_has_another_commit_by_then_then_nothing_is_pushed() {
    // Given
    let repo = repo();
    let remote = repo.remote();
    repo.git(&["switch", "-qc", "fix"]);
    let place = repo.git.push_place(&repo.dir()).unwrap();
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["commit", "-q", "--allow-empty", "-m", "more"]);

    // When
    let late = repo.git.push_to(&repo.dir(), &place, Some(&head));
    let early = git(&remote, &["for-each-ref"]);
    repo.git(&["switch", "-qc", "other"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.git.push_to(&repo.dir(), &place, Some(&head)).unwrap();

    // Then
    assert!(matches!(late, Err(GitError::Refused(_))), "{late:?}");
    assert_eq!(early, "");
    assert_eq!(git(&remote, &["for-each-ref", "--format=%(refname)"]), "refs/heads/fix");
}

#[test]
fn given_remote_with_a_place_for_reviews_when_asking_where_it_goes_then_that_is_no_branch() {
    // Given
    let repo = repo();
    repo.remote();
    repo.git(&["config", "remote.origin.push", "refs/heads/*:refs/for/*"]);

    // When
    let refusal = repo.git.push_place(&repo.dir()).unwrap_err().to_string();

    // Then
    assert!(refusal.contains("which is no branch"), "{refusal}");
}

#[test]
fn given_branch_of_a_remote_when_comparing_with_it_then_only_exactly_this_name_counts() {
    // Given
    let repo = repo();
    repo.remote();
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["commit", "-q", "--allow-empty", "-m", "more"]);

    // When
    let gaps = ["main", "Main", "*", ""].map(|name| repo.git.gap_to(&repo.dir(), "origin", name).unwrap());

    // Then
    assert_eq!(gaps, [Some(Gap { ahead: 1, behind: 0 }), None, None, None]);
}

#[test]
fn given_commits_and_a_merge_when_asking_for_messages_then_only_the_own_ones_come_the_newest_first() {
    // Given
    let repo = repo();
    repo.git(&["switch", "-qc", "topic"]);
    repo.git(&["commit", "-qm", "First\n\nWhy\nit is", "--allow-empty"]);
    repo.git(&["switch", "-q", "main"]);
    repo.write("main.txt", "m\n");
    repo.commit_all("theirs");
    repo.git(&["switch", "-q", "topic"]);
    repo.git.merge(&repo.dir(), "refs/heads/main").unwrap();
    repo.git(&["commit", "-qm", "Second", "--allow-empty"]);

    // When
    let messages = repo.git.messages(&repo.dir(), "refs/heads/main").unwrap();

    // Then
    assert_eq!(messages, ["Second", "First\n\nWhy\nit is"]);
}

#[test]
fn given_templates_when_looking_for_one_then_that_of_the_project_is_read_and_no_link_is_followed() {
    // Given
    let (with, stolen, linked) = (repo(), repo(), repo());
    linked.write("docs/pull_request_template.md", "the real one\n");
    std::fs::create_dir_all(linked.root.join(".github")).unwrap();
    let link = linked.root.join(".github/pull_request_template.md");
    std::os::unix::fs::symlink("../docs/pull_request_template.md", link).unwrap();
    with.write(".github/Pull_Request_Template.md", "## Why\n");
    with.write("docs/pull_request_template.md", "another\n");
    let secret = stolen.world.path("secret.md");
    write(&secret, "secret\n");
    std::os::unix::fs::symlink(&secret, stolen.root.join("pull_request_template.md")).unwrap();

    // When
    let found = [&with, &stolen, &linked].map(|repo| repo.git.pull_template(&repo.dir()));

    // Then
    assert_eq!(found.each_ref().map(Option::as_deref), [Some("## Why\n"), None, Some("the real one\n")]);
}

#[rstest]
#[case::of_a_remote("origin/main", "refs/remotes/origin/main")]
#[case::short("main", "refs/heads/main")]
#[case::whole("refs/heads/main", "refs/heads/main")]
#[case::commit("HEAD~0", "HEAD~0")]
#[case::option("--all", "--all")]
#[case::gone("gone", "gone")]
#[case::own_branch_with_the_name_of_one_of_a_remote("origin/next", "refs/remotes/origin/next")]
#[case::tag_with_the_name_of_a_branch("next", "refs/heads/next")]
fn given_name_the_user_wrote_when_completing_it_then_only_branches_get_their_whole_name(
    #[case] name: &str,
    #[case] expected: &str,
) {
    // Given
    let repo = repo();
    repo.remote();
    repo.git(&["push", "-q", "origin", "main", "main:next"]);
    repo.git(&["branch", "origin/next"]);
    repo.git(&["branch", "next"]);
    repo.git(&["tag", "next"]);

    // When
    let full = repo.git.full_name(&repo.dir(), name).unwrap();

    // Then
    assert_eq!(full, expected);
}
