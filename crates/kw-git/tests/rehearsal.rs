//! Merges of worktrees that nobody has committed yet, against real repositories.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use kw_app::ports::Rehearsals;
use kw_core::path::CanonicalPath;
use support::{git, git_adapter, write};

const THREE: &str = "one\n2\n3\n4\nfive\n";

struct Repo {
    _folder: tempfile::TempDir,
    main: PathBuf,
}

fn real(path: &Path) -> CanonicalPath {
    CanonicalPath::new(path.canonicalize().unwrap()).unwrap()
}

impl Repo {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let main = folder.path().join("app");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        write(&main.join("f.txt"), THREE);
        write(&main.join("packages/web/a.txt"), "a\n");
        write(&main.join(".gitignore"), "ignored\n");
        git(&main, &["add", "."]);
        git(&main, &["commit", "-qm", "first"]);
        Self { _folder: folder, main }
    }

    fn worktree(&self, name: &str) -> PathBuf {
        let path = self.main.with_file_name(name);
        git(&self.main, &["worktree", "add", "-q", "-b", name, path.to_str().unwrap()]);
        path
    }

    /// What two worktrees conflict in.
    fn conflict(&self, one: &Path, other: &Path) -> Vec<PathBuf> {
        let git = git_adapter();
        let bench = git.open(&real(&self.main)).unwrap();
        let (one, other) = (bench.take(&real(one)).unwrap(), bench.take(&real(other)).unwrap());
        bench.merge(&one.commit, &other.commit).unwrap().err().unwrap_or_default()
    }

    /// Everything git keeps: objects, refs, and the index of each worktree. Not when objects were made: git notes there
    /// that somebody still uses them.
    fn inside(&self) -> Vec<(PathBuf, Vec<u8>, Option<SystemTime>)> {
        let state = |path: PathBuf| {
            let time = path.metadata().unwrap().modified().unwrap();
            let is_object = path.components().any(|part| part.as_os_str() == "objects");
            (path.clone(), std::fs::read(&path).unwrap(), (!is_object).then_some(time))
        };
        walk(&self.main.join(".git")).into_iter().map(state).collect()
    }
}

fn walk(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let mut files: Vec<_> = entries.flat_map(|path| if path.is_dir() { walk(&path) } else { vec![path] }).collect();
    files.sort();
    files
}

#[test]
fn given_edits_nobody_has_committed_when_merging_two_worktrees_then_the_files_in_conflict_are_known() {
    // Given
    let repo = Repo::new();
    let (one, other) = (repo.worktree("one"), repo.worktree("other"));
    write(&one.join("f.txt"), "ONE\n2\n3\n4\nfive\n");
    write(&one.join("packages/web/a.txt"), "mine\n");
    write(&one.join("new.txt"), "mine\n");
    write(&other.join("f.txt"), "one\n2\n3\n4\nFIVE\n");
    write(&other.join("packages/web/a.txt"), "theirs\n");
    write(&other.join("new.txt"), "theirs\n");
    git(&other, &["add", "new.txt"]);

    // When
    let files = repo.conflict(&one, &other);

    // Then
    assert_eq!(files, [PathBuf::from("new.txt"), PathBuf::from("packages/web/a.txt")]);
}

#[test]
fn given_worktrees_with_edits_when_merging_them_then_nothing_in_the_repository_changes() {
    // Given
    let repo = Repo::new();
    let (one, other) = (repo.worktree("one"), repo.worktree("other"));
    write(&one.join("f.txt"), "ONE\n");
    write(&other.join("f.txt"), "OTHER\n");
    git(&other, &["add", "f.txt"]);
    let before = repo.inside();

    // When
    let files = repo.conflict(&one, &other);

    // Then
    assert_eq!(files.len(), 1);
    let changed = repo.inside().into_iter().filter(|file| !before.contains(file)).map(|(path, ..)| path);
    assert_eq!(changed.collect::<Vec<_>>(), Vec::<PathBuf>::new());
}

#[test]
fn given_worktree_when_taking_it_twice_then_it_is_another_state_only_after_an_edit() {
    // Given
    let repo = Repo::new();
    let one = repo.worktree("one");
    let git = git_adapter();
    let bench = git.open(&real(&repo.main)).unwrap();
    let clean = bench.take(&real(&one)).unwrap();
    write(&one.join("ignored"), "x");
    let same = bench.take(&real(&one)).unwrap();

    // When
    write(&one.join("f.txt"), "ONE\n2\n3\n4\nfive\n");
    let edited = bench.take(&real(&one)).unwrap();

    // Then
    assert_eq!((&same, &clean.commit), (&clean, &clean.head));
    assert_ne!(edited.tree, clean.tree);
    assert_eq!(edited.head, clean.head);
}

#[test]
fn given_new_file_that_is_very_large_when_taking_the_worktree_then_it_is_left_out() {
    // Given
    let repo = Repo::new();
    let one = repo.worktree("one");
    let git = git_adapter();
    let bench = git.open(&real(&repo.main)).unwrap();
    let clean = bench.take(&real(&one)).unwrap();
    let data = std::fs::File::create(one.join("data [1].bin")).unwrap();
    data.set_len((5 << 20) + 1).unwrap();

    // When
    let taken = bench.take(&real(&one)).unwrap();

    // Then
    assert_eq!(taken, clean);
}

#[test]
fn given_merged_commit_when_merging_a_third_into_it_then_the_work_of_both_counts() {
    // Given
    let repo = Repo::new();
    let trees = ["one", "two", "three"].map(|name| repo.worktree(name));
    write(&trees[0].join("f.txt"), "ONE\n2\n3\n4\nfive\n");
    write(&trees[1].join("f.txt"), "one\n2\n3\n4\nFIVE\n");
    write(&trees[2].join("f.txt"), "one\n2\n3\n4\nother\n");
    let git = git_adapter();
    let bench = git.open(&real(&repo.main)).unwrap();
    let [one, two, three] = trees.map(|tree| bench.take(&real(&tree)).unwrap());

    // When
    let merged = bench.merge(&one.commit, &two.commit).unwrap().unwrap();
    let third = bench.merge(&merged, &three.commit).unwrap();

    // Then
    assert_eq!(third, Err(vec![PathBuf::from("f.txt")]));
    assert!(bench.is_in(&one.commit, &merged).unwrap());
    assert!(!bench.is_in(&three.commit, &merged).unwrap());
    assert_eq!(bench.changes(&one.head, &merged).unwrap().len(), 1);
}

#[test]
fn given_branch_without_a_commit_when_taking_its_worktree_then_it_says_why() {
    // Given
    let folder = tempfile::tempdir().unwrap();
    git(folder.path(), &["init", "-q"]);
    let git = git_adapter();
    let bench = git.open(&real(folder.path())).unwrap();

    // When
    let taken = bench.take(&real(folder.path()));

    // Then
    assert_eq!(taken.map_err(|e| e.to_string()), Err("its branch has no commit".to_owned()));
}

/// Worktrees are often made inside of the main one, where git takes them for repositories of somebody else.
#[test]
fn given_worktree_inside_of_the_main_one_when_taking_that_then_it_has_no_work_of_its_own() {
    // Given
    let repo = Repo::new();
    git(&repo.main, &["worktree", "add", "-q", "-b", "inner", "trees/inner"]);
    let git = git_adapter();
    let bench = git.open(&real(&repo.main)).unwrap();

    // When
    let taken = bench.take(&real(&repo.main)).unwrap();

    // Then
    assert_eq!(taken.commit, taken.head);
}

#[test]
fn given_change_that_is_not_committed_when_copying_the_old_code_then_only_chosen_files_are_new() {
    // Given
    let repo = Repo::new();
    write(&repo.main.join("packages/web/a.test.txt"), "old test\n");
    write(&repo.main.join("packages/web/b.test.txt"), "b\n");
    git(&repo.main, &["add", "."]);
    git(&repo.main, &["commit", "-qm", "tests"]);
    let one = repo.worktree("one");
    write(&one.join("packages/web/a.txt"), "new\n");
    write(&one.join("packages/web/a.test.txt"), "new test\n");
    write(&one.join("packages/web/*.txt"), "strange name\n");
    std::fs::remove_file(one.join("packages/web/b.test.txt")).unwrap();
    let before = repo.inside();
    let git = git_adapter();
    let bench = git.open(&real(&repo.main)).unwrap();
    let taken = bench.take(&real(&one)).unwrap();
    let fork = bench.fork_of("refs/heads/main", &taken.commit).unwrap().unwrap();
    let changes = bench.changes(&fork, &taken.commit).unwrap();

    // When
    let copy = bench.copy(&fork).unwrap();
    let web = copy.path().join("packages/web");
    let old = std::fs::read_to_string(web.join("a.test.txt")).unwrap();
    let tests: Vec<_> = changes.into_iter().filter(|file| !file.path.0.ends_with("a.txt")).collect();
    copy.take(&taken.commit, &tests).unwrap();

    // Then
    let now = ["a.txt", "a.test.txt", "*.txt"].map(|name| std::fs::read_to_string(web.join(name)).unwrap());
    assert_eq!((old.as_str(), now), ("old test\n", ["a\n", "new test\n", "strange name\n"].map(str::to_owned)));
    assert!(!web.join("b.test.txt").exists());
    assert_eq!((tests.len(), repo.inside() == before), (3, true));
}
