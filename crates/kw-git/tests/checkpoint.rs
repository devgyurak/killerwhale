//! Files of a worktree that go back to how they were, against real repositories.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use kw_app::ports::{Checkpoints, GitError};
use kw_core::checkpoint::Saved;
use kw_core::evidence::Changed;
use kw_core::path::CanonicalPath;
use rstest::rstest;
use support::{git, git_adapter, write};

struct World {
    _folder: tempfile::TempDir,
    /// A linked worktree.
    tree: PathBuf,
    main: PathBuf,
    stores: [PathBuf; 2],
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

impl World {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().canonicalize().unwrap();
        let (main, tree) = (place.join("app"), place.join("fix"));
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        for (name, text) in [("f.txt", "f\n"), ("packages/web/a.txt", "a\n"), ("packages/web/b.txt", "b\n")] {
            write(&main.join(name), text);
        }
        write(&main.join(".gitignore"), "*.log\n");
        git(&main, &["add", "."]);
        git(&main, &["commit", "-qm", "first"]);
        git(&main, &["worktree", "add", "-q", "-b", "fix", tree.to_str().unwrap()]);
        let stores = ["1", "2"].map(|name| place.join("turns").join(name));
        Self { _folder: folder, tree, main, stores }
    }

    fn place(&self) -> CanonicalPath {
        CanonicalPath::new(self.tree.clone()).unwrap()
    }

    fn save(&self, store: usize) -> Saved {
        git_adapter().save(&self.place(), &self.stores[store]).unwrap()
    }

    /// From what is in the second store to what is in the first one.
    fn back(&self, now: &Saved, then: &Saved) -> Result<Vec<Changed>, GitError> {
        git_adapter().bring_back(&self.place(), [&self.stores[1], &self.stores[0]], now, then)
    }

    fn text(&self, name: &str) -> Option<String> {
        read(&self.tree.join(name))
    }

    fn web(&self, name: &str) -> PathBuf {
        self.tree.join("packages/web").join(name)
    }

    /// Every file that git keeps, without the times.
    fn inside(&self) -> Vec<(PathBuf, Vec<u8>)> {
        walk(&self.main.join(".git")).into_iter().map(|path| (path.clone(), std::fs::read(path).unwrap())).collect()
    }
}

fn walk(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let mut files: Vec<_> = entries.flat_map(|path| if path.is_dir() { walk(&path) } else { vec![path] }).collect();
    files.sort();
    files
}

#[test]
fn given_turn_that_edited_made_and_deleted_files_when_going_back_then_all_are_as_before_and_git_notices_nothing() {
    // Given
    let world = World::new();
    write(&world.web("a.txt"), "mine\n");
    write(&world.web("new.txt"), "mine, too\n");
    write(&world.tree.join("f.txt"), "staged\n");
    git(&world.tree, &["add", "f.txt"]);
    let then = world.save(0);
    write(&world.web("a.txt"), "theirs\n");
    std::fs::remove_file(world.web("b.txt")).unwrap();
    std::fs::remove_file(world.web("new.txt")).unwrap();
    write(&world.web("deep/er/more.txt"), "x\n");
    write(&world.web("build.log"), "ignored\n");
    let (now, before) = (world.save(1), world.inside());

    // When
    let changed = world.back(&now, &then).unwrap();

    // Then
    assert_eq!(world.text("packages/web/a.txt").unwrap(), "mine\n");
    assert_eq!(world.text("packages/web/b.txt").unwrap(), "b\n");
    assert_eq!(world.text("packages/web/new.txt").unwrap(), "mine, too\n");
    assert_eq!(
        (world.web("deep").exists(), world.text("packages/web/build.log").unwrap().as_str()),
        (false, "ignored\n")
    );
    assert_eq!((changed.len(), world.inside() == before), (4, true));
    assert_eq!(git(&world.tree, &["diff", "--cached", "--name-only"]), "f.txt");
}

#[test]
fn given_turn_that_changed_lines_in_a_subfolder_when_counting_then_those_of_before_do_not_count() {
    // Given
    let world = World::new();
    write(&world.web("mine.txt"), "1\n2\n3\n");
    let before = world.save(0);
    write(&world.web("a.txt"), "theirs\nmore\n");
    std::fs::remove_file(world.web("b.txt")).unwrap();
    write(&world.web("image.bin"), "\0\n\n");
    let after = world.save(1);

    // When
    let stores = [world.stores[0].as_path(), world.stores[1].as_path()];
    let lines = git_adapter().lines(&world.place(), stores, &before.tree, &after.tree).unwrap();

    // Then
    assert_eq!(lines, 4);
}

#[test]
fn given_commit_made_in_a_turn_when_going_back_then_the_files_go_and_the_commit_stays() {
    // Given
    let world = World::new();
    let then = world.save(0);
    write(&world.web("a.txt"), "theirs\n");
    git(&world.tree, &["commit", "-qam", "theirs"]);
    let (now, head) = (world.save(1), git(&world.tree, &["rev-parse", "HEAD"]));

    // When
    world.back(&now, &then).unwrap();

    // Then
    assert_eq!(world.text("packages/web/a.txt").unwrap(), "a\n");
    assert_eq!(git(&world.tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&world.tree, &["status", "--porcelain"]), "M packages/web/a.txt");
}

#[test]
fn given_ignored_file_where_one_has_to_come_back_when_going_back_then_nothing_is_touched() {
    // Given
    let world = World::new();
    write(&world.web("notes.txt"), "mine\n");
    let then = world.save(0);
    write(&world.tree.join(".gitignore"), "notes.txt\n");
    write(&world.web("notes.txt"), "only here\n");
    let now = world.save(1);

    // When
    let refused = world.back(&now, &then).unwrap_err().to_string();

    // Then
    assert!(refused.starts_with("packages/web/notes.txt is there and is not in any checkpoint"), "{refused}");
    assert_eq!(world.text("packages/web/notes.txt").unwrap(), "only here\n");
    assert_eq!(world.text(".gitignore").unwrap(), "notes.txt\n");
}

/// What git ignores and no checkpoint has stands where the file `out/report.txt` has to come back.
#[rstest]
#[case::file(|world: &World| write(&world.web("out"), "precious\n"), "packages/web/out")]
#[case::link(|world: &World| std::os::unix::fs::symlink("elsewhere", world.web("out")).unwrap(), "packages/web/out")]
#[case::folder(|world: &World| write(&world.web("out/report.txt/deep/x.log"), "precious\n"), "packages/web/out/report.txt/deep/x.log")]
fn given_ignored_thing_on_the_way_to_a_file_when_going_back_then_nothing_is_touched(
    #[case] put: fn(&World),
    #[case] named: &str,
) {
    // Given
    let world = World::new();
    write(&world.web("out/report.txt"), "mine\n");
    let then = world.save(0);
    std::fs::remove_dir_all(world.web("out")).unwrap();
    write(&world.main.join(".git/info/exclude"), "out\n*.log\n");
    put(&world);
    let now = world.save(1);
    let before = walk(&world.tree.join("packages"));

    // When
    let refused = world.back(&now, &then).unwrap_err().to_string();

    // Then
    assert_eq!(refused, format!("{named} is there and is not in any checkpoint; move it away first"));
    assert_eq!(walk(&world.tree.join("packages")), before);
}

#[test]
fn given_turn_that_made_a_folder_of_a_file_when_going_back_and_forth_then_both_come_back() {
    // Given
    let world = World::new();
    let then = world.save(0);
    std::fs::remove_file(world.web("a.txt")).unwrap();
    write(&world.web("a.txt/new.txt"), "theirs\n");
    let now = world.save(1);

    // When
    world.back(&now, &then).unwrap();
    let first = world.text("packages/web/a.txt");
    let stores = [world.stores[0].as_path(), world.stores[1].as_path()];
    git_adapter().bring_back(&world.place(), stores, &then, &now).unwrap();

    // Then
    assert_eq!(first.as_deref(), Some("a\n"));
    assert_eq!(world.text("packages/web/a.txt/new.txt").as_deref(), Some("theirs\n"));
}

#[test]
fn given_files_that_were_too_large_before_the_turn_when_going_back_then_they_stay_as_they_are_now() {
    // Given
    let world = World::new();
    let grow = |name: &str, size: u64| std::fs::File::create(world.web(name)).unwrap().set_len(size).unwrap();
    grow("b.txt", (32 << 20) + 1);
    grow("data.csv", (5 << 20) + 1);
    let then = world.save(0);
    write(&world.web("a.txt"), "theirs\n");
    write(&world.web("b.txt"), "smaller\n");
    write(&world.web("data.csv"), "smaller, too\n");
    let now = world.save(1);

    // When
    let changed = world.back(&now, &then).unwrap();

    // Then
    let names: Vec<_> = changed.iter().map(|file| file.path.shown()).collect();
    assert_eq!(names, ["packages/web/a.txt"]);
    let texts = ["a.txt", "b.txt", "data.csv"].map(|name| world.text(&format!("packages/web/{name}")).unwrap());
    assert_eq!(texts, ["a\n", "smaller\n", "smaller, too\n"]);
}

#[test]
fn given_too_large_file_that_became_a_folder_when_going_back_then_the_folder_stays() {
    // Given
    let world = World::new();
    std::fs::File::create(world.web("b.txt")).unwrap().set_len((32 << 20) + 1).unwrap();
    let then = world.save(0);
    std::fs::remove_file(world.web("b.txt")).unwrap();
    write(&world.web("b.txt/new.txt"), "theirs\n");
    write(&world.web("a.txt"), "theirs\n");
    let now = world.save(1);

    // When
    let changed = world.back(&now, &then).unwrap();

    // Then
    let names: Vec<_> = changed.iter().map(|file| file.path.shown()).collect();
    assert_eq!(names, ["packages/web/a.txt"]);
    assert_eq!(world.text("packages/web/b.txt/new.txt").as_deref(), Some("theirs\n"));
}

#[test]
fn given_folder_that_became_another_repository_when_going_back_then_nothing_is_written_into_it() {
    // Given
    let world = World::new();
    let then = world.save(0);
    std::fs::remove_dir_all(world.tree.join("packages/web")).unwrap();
    std::fs::create_dir_all(world.tree.join("packages/web")).unwrap();
    git(&world.tree.join("packages/web"), &["init", "-q", "-b", "main"]);
    let now = world.save(1);

    // When
    let refused = world.back(&now, &then).unwrap_err().to_string();

    // Then
    assert!(refused.contains("packages/web is another repository by now"), "{refused}");
    assert_eq!(world.text("packages/web/a.txt"), None);
}

#[test]
fn given_committed_file_that_is_closed_to_others_when_it_comes_back_then_it_is_closed() {
    // Given
    let world = World::new();
    std::fs::set_permissions(world.web("a.txt"), PermissionsExt::from_mode(0o600)).unwrap();
    let then = world.save(0);
    std::fs::remove_file(world.web("a.txt")).unwrap();
    let now = world.save(1);

    // When
    world.back(&now, &then).unwrap();

    // Then
    assert_eq!(world.web("a.txt").metadata().unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn given_edit_after_the_last_checkpoint_when_going_back_then_it_is_refused() {
    // Given
    let world = World::new();
    let then = world.save(0);
    write(&world.web("a.txt"), "theirs\n");
    let now = world.save(1);
    write(&world.web("b.txt"), "just now\n");

    // When
    let refused = world.back(&now, &then).unwrap_err().to_string();

    // Then
    assert_eq!(refused, "somebody is changing files there; try again");
    assert_eq!(world.text("packages/web/a.txt").unwrap(), "theirs\n");
}

#[test]
fn given_files_that_are_large_or_closed_to_others_when_going_back_then_they_stay_or_stay_closed() {
    // Given
    let world = World::new();
    let close = |name: &str| std::fs::set_permissions(world.web(name), PermissionsExt::from_mode(0o600)).unwrap();
    write(&world.web("key.txt"), "one\n");
    close("key.txt");
    let then = world.save(0);
    std::fs::remove_file(world.web("key.txt")).unwrap();
    std::fs::File::create(world.web("data.bin")).unwrap().set_len((5 << 20) + 1).unwrap();
    std::fs::File::create(world.web("b.txt")).unwrap().set_len((32 << 20) + 1).unwrap();
    let now = world.save(1);

    // When
    world.back(&now, &then).unwrap();

    // Then
    let mode = world.web("key.txt").metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!((world.text("packages/web/key.txt").unwrap().as_str(), mode), ("one\n", 0o600));
    let sizes = ["data.bin", "b.txt"].map(|name| world.web(name).metadata().unwrap().len());
    assert_eq!(sizes, [(5 << 20) + 1, (32 << 20) + 1]);
    assert_eq!(now.omitted.len(), 2);
}

/// Stands for git-lfs: git gets a pointer, and what it stands for goes into the repository.
fn with_pointers(world: &World) {
    let store = "$(git rev-parse --git-common-dir)/lfs";
    let clean =
        format!("mkdir -p \"{store}\"; f=$(mktemp \"{store}/XXXXXX\"); cat > \"$f\"; echo \"pointer ${{f##*/}}\"");
    let smudge = format!(
        "read -r kind name; if [ \"$kind\" = pointer ]; then cat \"{store}/$name\"; else echo \"$kind $name\"; cat; fi"
    );
    git(&world.main, &["config", "filter.lfs.clean", &clean]);
    git(&world.main, &["config", "filter.lfs.smudge", &smudge]);
    git(&world.main, &["config", "filter.lfs.required", "true"]);
    write(&world.tree.join(".gitattributes"), "*.bin filter=lfs\n");
    write(&world.web("a.bin"), "first version\n");
    git(&world.tree, &["add", "."]);
    git(&world.tree, &["commit", "-qm", "data"]);
}

#[test]
fn given_files_of_git_lfs_when_going_back_then_their_content_comes_back_and_the_repository_gets_no_copy() {
    // Given
    let world = World::new();
    with_pointers(&world);
    let committed = world.save(0);
    write(&world.web("a.bin"), "second version\n");
    let before = world.inside();
    let second = world.save(1);
    let is_untouched = world.inside() == before;

    // When
    world.back(&second, &committed).unwrap();
    let first_text = world.text("packages/web/a.bin");
    let stores = [world.stores[0].as_path(), world.stores[1].as_path()];
    let first = git_adapter().save(&world.place(), stores[0]).unwrap();
    git_adapter().bring_back(&world.place(), stores, &first, &second).unwrap();

    // Then
    assert_eq!(first_text.unwrap(), "first version\n");
    assert_eq!(world.text("packages/web/a.bin").unwrap(), "second version\n");
    assert!(is_untouched);
}

#[test]
fn given_content_that_git_has_cleaned_up_since_then_when_going_back_then_no_file_is_touched() {
    // Given
    let world = World::new();
    write(&world.web("a.txt"), "staged once\n");
    write(&world.web("b.txt"), "mine\n");
    git(&world.tree, &["add", "packages/web/a.txt"]);
    let then = world.save(0);
    git(&world.tree, &["reset", "-q", "--hard"]);
    git(&world.tree, &["prune", "--expire=now"]);
    let now = world.save(1);

    // When
    let refused = world.back(&now, &then).unwrap_err().to_string();

    // Then
    assert_eq!(refused, "git has cleaned up files of this checkpoint");
    assert_eq!(
        (world.text("packages/web/a.txt").unwrap(), world.text("packages/web/b.txt").unwrap()),
        ("a\n".into(), "b\n".into())
    );
}
