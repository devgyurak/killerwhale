//! Merges of worktrees that nobody has committed yet, against real repositories.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::os::unix::fs::PermissionsExt;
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

    /// Everything git keeps: objects, refs, and the index of each worktree. Not the time of objects and of the shared
    /// part of an index: git notes there that somebody still uses them.
    fn inside(&self) -> Vec<(PathBuf, Vec<u8>, Option<SystemTime>)> {
        let state = |path: PathBuf| {
            let time = path.metadata().unwrap().modified().unwrap();
            let is_shared = path.components().any(|part| part.as_os_str() == "objects")
                || path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("sharedindex."));
            (path.clone(), std::fs::read(&path).unwrap(), (!is_shared).then_some(time))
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

/// A filter like the one of git-lfs, which keeps every version, and a program that merges lock files and leaves notes.
fn with_programs(repo: &Repo) {
    let clean = "d=$(git config lfs.storage || echo \"$(git rev-parse --git-common-dir)/lfs\"); mkdir -p \"$d\"; \
                 f=$(mktemp \"$d/XXXXXX\"); cat > \"$f\"; wc -c < \"$f\"";
    git(&repo.main, &["config", "filter.lfs.clean", clean]);
    git(&repo.main, &["config", "filter.lfs.smudge", "cat"]);
    git(&repo.main, &["config", "filter.lfs.required", "true"]);
    git(&repo.main, &["config", "merge.lock.driver", "echo merged > was-here; echo note >&2; cat %B >> %A; exit 0"]);
    git(&repo.main, &["config", "merge.never.driver", "echo cannot >&2; exit 1"]);
    write(&repo.main.join(".gitattributes"), "*.bin filter=lfs\n*.lock merge=lock\n*.never merge=never\n");
    for name in ["data.bin", "a.lock", "a.never"] {
        write(&repo.main.join(name), "x\n");
    }
    git(&repo.main, &["add", "."]);
    git(&repo.main, &["commit", "-qm", "programs"]);
}

/// Every file of the main worktree, without the data of git.
fn beside(repo: &Repo) -> Vec<PathBuf> {
    walk(&repo.main).into_iter().filter(|path| !path.starts_with(repo.main.join(".git"))).collect()
}

#[test]
fn given_filters_and_programs_that_merge_when_trying_a_merge_then_they_leave_nothing_in_the_repository() {
    // Given
    let repo = Repo::new();
    with_programs(&repo);
    git(&repo.main, &["config", "core.splitIndex", "true"]);
    git(&repo.main, &["config", "merge.renormalize", "true"]);
    let (one, other) = (repo.worktree("one"), repo.worktree("other"));
    git(&one, &["update-index", "--split-index"]);
    let names = ["data.bin", "a.lock", "a.never", "f.txt", "packages/web/a.txt"];
    names.iter().for_each(|name| write(&one.join(name), "mine, and longer\n"));
    names.iter().for_each(|name| write(&other.join(name), "theirs\n"));
    // So many that git would write the shared part of a split index anew.
    (0..20).for_each(|at| write(&one.join(format!("new/{at}.txt")), "new\n"));
    let before = (repo.inside(), beside(&repo));

    // When
    let files = repo.conflict(&one, &other);

    // Then
    let expected = ["a.never", "data.bin", "f.txt", "packages/web/a.txt"].map(PathBuf::from);
    assert_eq!(files, expected);
    let changed = repo.inside().into_iter().filter(|file| !before.0.contains(file)).map(|(path, ..)| path);
    assert_eq!(changed.collect::<Vec<_>>(), Vec::<PathBuf>::new());
    assert_eq!(beside(&repo), before.1);
}

#[test]
fn given_attributes_somebody_is_writing_in_the_main_worktree_when_merging_two_others_then_they_do_not_count() {
    // Given
    let repo = Repo::new();
    let (one, other) = (repo.worktree("one"), repo.worktree("other"));
    write(&one.join("f.txt"), "ONE\n");
    write(&other.join("f.txt"), "OTHER\n");
    write(&repo.main.join(".gitattributes"), "f.txt merge=union\n");

    // When
    let files = repo.conflict(&one, &other);

    // Then
    assert_eq!(files, [PathBuf::from("f.txt")]);
}

#[test]
fn given_large_file_that_both_have_changed_when_merging_then_it_is_in_conflict_without_being_copied() {
    // Given
    let repo = Repo::new();
    let size = |path: PathBuf, size: u64| std::fs::File::create(path).unwrap().set_len(size).unwrap();
    size(repo.main.join("data [1].bin"), 10);
    git(&repo.main, &["add", "."]);
    git(&repo.main, &["commit", "-qm", "data"]);
    let (one, other) = (repo.worktree("one"), repo.worktree("other"));
    size(one.join("data [1].bin"), (32 << 20) + 1);
    size(other.join("data [1].bin"), (32 << 20) + 2);
    let folder = tempfile::tempdir().unwrap();
    let git = git_adapter().with_bench(folder.path().join("bench"));
    let bench = git.open(&real(&repo.main)).unwrap();

    // When
    let [one, other] = [one, other].map(|tree| bench.take(&real(&tree)).unwrap());
    let merged = bench.merge(&one.commit, &other.commit).unwrap();

    // Then
    assert_eq!(merged, Err(vec![PathBuf::from("data [1].bin")]));
    let copied: u64 = walk(folder.path()).iter().map(|path| path.metadata().unwrap().len()).sum();
    assert!(copied < 100_000, "{copied}");
}

#[test]
fn given_worktree_inside_of_another_that_lost_its_link_when_taking_it_then_nobody_answers_for_the_other_one() {
    // Given
    let repo = Repo::new();
    let inner = repo.main.join("trees/inner");
    git(&repo.main, &["worktree", "add", "-q", "-b", "inner", inner.to_str().unwrap()]);
    write(&repo.main.join("f.txt"), "edited\n");
    std::fs::remove_file(inner.join(".git")).unwrap();
    let git = git_adapter();
    let bench = git.open(&real(&repo.main)).unwrap();

    // When
    let taken = bench.take(&real(&inner));

    // Then
    assert_eq!(taken.unwrap_err().to_string(), "it is no worktree of git any more");
}

#[test]
fn given_folder_that_an_ended_process_has_left_when_starting_again_then_only_that_is_gone() {
    // Given
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path().join("bench");
    write(&place.join("killerwhale-merge-1/objects/ab/c"), "somebody's text");
    write(&place.join("results.txt"), "of somebody else");
    let repo = Repo::new();

    // When
    let git = git_adapter().with_bench(place.clone());
    let left = place.join("killerwhale-merge-1").exists();
    let bench = git.open(&real(&repo.main)).unwrap();
    let during = place.read_dir().unwrap().count();
    drop(bench);

    // Then
    assert_eq!((left, during, place.read_dir().unwrap().count()), (false, 2, 1));
}

#[test]
fn given_empty_git_folder_inside_of_another_worktree_when_taking_it_then_the_outer_one_is_not_taken_for_it() {
    // Given
    let repo = Repo::new();
    let inner = repo.main.join("inner");
    std::fs::create_dir_all(inner.join(".git")).unwrap();
    let git = git_adapter();
    let bench = git.open(&real(&repo.main)).unwrap();

    // When
    let refused = bench.take(&real(&inner)).unwrap_err().to_string();

    // Then
    assert_eq!(refused, "it is no worktree of git any more");
}

#[test]
fn given_copy_with_a_folder_that_is_closed_when_it_is_done_then_nothing_of_it_stays() {
    // Given
    let repo = Repo::new();
    let folder = tempfile::tempdir().unwrap();
    let git = git_adapter().with_bench(folder.path().join("bench"));
    let bench = git.open(&real(&repo.main)).unwrap();
    let head = bench.commit_of("HEAD").unwrap().unwrap();
    let copy = bench.copy(&head).unwrap();
    let cache = copy.path().join("cache");
    write(&cache.join("module/file"), "x");
    std::fs::set_permissions(cache.join("module"), PermissionsExt::from_mode(0o500)).unwrap();

    // When
    drop(copy);
    drop(bench);

    // Then
    assert_eq!(folder.path().join("bench").read_dir().unwrap().count(), 0);
}
