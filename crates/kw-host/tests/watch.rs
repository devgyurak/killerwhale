//! Watching files and folders with the real file system.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kw_app::ports::{WatchError, WatchPaths, Watched, Watches};
use kw_core::path::CanonicalPath;
use kw_host::FileWatches;

fn root(path: &Path) -> CanonicalPath {
    CanonicalPath::new(path.canonicalize().unwrap()).unwrap()
}

fn targets(folders: &[&str], files: &[&str]) -> WatchPaths {
    WatchPaths {
        folders: folders.iter().map(PathBuf::from).collect(),
        files: files.iter().map(PathBuf::from).collect(),
    }
}

fn next_batch(watch: &mut Box<dyn Watched>, what: &str) -> Vec<PathBuf> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "waited in vain: {what}");
        if let Some(paths) = watch.next(left).unwrap() {
            return paths;
        }
    }
}

fn next_fails(watch: &mut Box<dyn Watched>, what: &str) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        match watch.next(left) {
            Err(_) => return true,
            Ok(Some(_)) => {}
            Ok(None) => return false,
        }
        assert!(!left.is_zero(), "waited in vain: {what}");
    }
}

#[cfg(target_os = "macos")]
fn open_fds() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

#[cfg(target_os = "linux")]
fn open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().count()
}

#[test]
fn given_watched_file_when_it_is_written_in_place_then_a_change_is_reported() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, "one").unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["a.txt"])).unwrap();

    // When
    std::fs::write(&path, "two").unwrap();
    let changed = next_batch(&mut watch, "the write");

    // Then
    assert!(changed.iter().any(|own| own == Path::new("a.txt")), "{changed:?}");
}

#[test]
fn given_watched_file_when_it_is_replaced_by_rename_then_a_later_write_is_reported_too() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    let temporary = dir.path().join(".a.txt.tmp");
    std::fs::write(&path, "one").unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["a.txt"])).unwrap();

    // When
    std::fs::write(&temporary, "two").unwrap();
    std::fs::rename(&temporary, &path).unwrap();
    let replaced = next_batch(&mut watch, "the replacement");
    std::fs::write(&path, "three").unwrap();
    let written = next_batch(&mut watch, "the later write");

    // Then
    assert!(replaced.iter().any(|own| own == Path::new("a.txt")), "{replaced:?}");
    assert!(written.iter().any(|own| own == Path::new("a.txt")), "{written:?}");
}

#[test]
fn given_watched_file_when_it_is_deleted_and_made_again_then_both_are_reported() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, "one").unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["a.txt"])).unwrap();

    // When
    std::fs::remove_file(&path).unwrap();
    let deleted = next_batch(&mut watch, "the deletion");
    std::fs::write(&path, "two").unwrap();
    let made = next_batch(&mut watch, "the new file");
    std::fs::write(&path, "three").unwrap();
    let written = next_batch(&mut watch, "the write to the new file");

    // Then
    assert!(deleted.iter().any(|own| own == Path::new("a.txt")), "{deleted:?}");
    assert!(made.iter().any(|own| own == Path::new("a.txt")), "{made:?}");
    assert!(written.iter().any(|own| own == Path::new("a.txt")), "{written:?}");
}

#[test]
fn given_watched_folder_when_an_entry_is_added_or_removed_then_both_are_reported() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("folder")).unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&["folder"], &[])).unwrap();

    // When
    let added_path = dir.path().join("folder/a.rs");
    std::fs::write(&added_path, "one").unwrap();
    let added = next_batch(&mut watch, "the new entry");
    std::fs::remove_file(&added_path).unwrap();
    let removed = next_batch(&mut watch, "the removed entry");

    // Then
    assert!(added.iter().any(|own| own.starts_with("folder")), "{added:?}");
    assert!(removed.iter().any(|own| own.starts_with("folder")), "{removed:?}");
}

#[test]
fn given_watched_link_when_its_target_is_written_then_a_change_is_reported() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real.txt");
    std::fs::write(&target, "one").unwrap();
    std::os::unix::fs::symlink("real.txt", dir.path().join("link.txt")).unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["link.txt"])).unwrap();

    // When
    std::fs::write(&target, "two").unwrap();
    let changed = next_batch(&mut watch, "the write through the link");

    // Then
    assert!(changed.iter().any(|own| own == Path::new("link.txt")), "{changed:?}");
}

#[test]
fn given_watched_folder_through_link_when_a_file_appears_then_a_change_is_reported() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("real")).unwrap();
    std::os::unix::fs::symlink("real", dir.path().join("link")).unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&["link"], &[])).unwrap();

    // When
    std::fs::write(dir.path().join("real/a.rs"), "one").unwrap();
    let added = next_batch(&mut watch, "the new entry through the link");

    // Then
    assert!(added.iter().any(|own| own.starts_with("link")), "{added:?}");
}

#[test]
fn given_more_paths_than_the_daemon_allows_when_watching_then_it_is_refused_until_others_close() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    (0..65).for_each(|at| std::fs::create_dir(dir.path().join(format!("d{at}"))).unwrap());
    let names = |from: usize, to: usize| -> Vec<String> { (from..to).map(|at| format!("d{at}")).collect() };
    let first: Vec<PathBuf> = names(0, 40).into_iter().map(PathBuf::from).collect();
    let second: Vec<PathBuf> = names(40, 65).into_iter().map(PathBuf::from).collect();
    let watches = FileWatches::new();
    let root = root(dir.path());
    let all: Vec<_> = (0..65).map(|at| PathBuf::from(format!("d{at}"))).collect();
    let huge = watches.watch(&root, &WatchPaths { folders: all, files: Vec::new() });
    let kept = watches.watch(&root, &WatchPaths { folders: first, files: Vec::new() }).unwrap();

    // When
    let refused = watches.watch(&root, &WatchPaths { folders: second.clone(), files: Vec::new() });
    drop(kept);
    let accepted = watches.watch(&root, &WatchPaths { folders: second, files: Vec::new() });

    // Then
    assert!(matches!(huge, Err(WatchError::TooMany)));
    assert!(matches!(refused, Err(WatchError::Busy)));
    assert!(accepted.is_ok());
}

fn descriptors_are_clean() -> bool {
    if std::env::var_os("KW_WATCH_FD_CHILD").is_none() {
        return Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "given_watch_when_it_is_closed_then_no_descriptors_stay_open", "--nocapture"])
            .env("KW_WATCH_FD_CHILD", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("folder")).unwrap();
    std::fs::write(dir.path().join("a.txt"), "one").unwrap();
    let watches = FileWatches::new();
    let before = open_fds();
    let watch = watches.watch(&root(dir.path()), &targets(&["folder"], &["a.txt"])).unwrap();
    drop(watch);
    let after = open_fds();
    before == after
}

#[test]
fn given_watch_when_it_is_closed_then_no_descriptors_stay_open() {
    // Given
    let clean = descriptors_are_clean();

    // When / Then
    assert!(clean);
}

#[test]
fn given_parent_traversal_when_watching_a_file_then_it_is_refused() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let watches = FileWatches::new();
    let ask = WatchPaths { folders: Vec::new(), files: vec!["../secret".into()] };

    // When
    let result = watches.watch(&root(dir.path()), &ask);

    // Then
    assert!(result.is_err());
}

#[test]
fn given_folder_link_to_the_outside_when_watching_then_it_is_refused() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("real")).unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("out")).unwrap();
    let watches = FileWatches::new();
    let ask = WatchPaths { folders: vec!["out".into()], files: Vec::new() };

    // When
    let result = watches.watch(&root(dir.path()), &ask);

    // Then
    assert!(result.is_err());
}

#[test]
fn given_link_to_git_metadata_when_watching_then_it_is_refused() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git/refs")).unwrap();
    std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::os::unix::fs::symlink(".git/refs", dir.path().join("git-folder")).unwrap();
    std::os::unix::fs::symlink(".git/HEAD", dir.path().join("git-file")).unwrap();
    let watches = FileWatches::new();
    let root = root(dir.path());

    // When
    let folder = watches.watch(&root, &WatchPaths { folders: vec!["git-folder".into()], files: Vec::new() });
    let file = watches.watch(&root, &WatchPaths { folders: Vec::new(), files: vec!["git-file".into()] });

    // Then
    assert!(folder.is_err() && file.is_err());
}

#[test]
fn given_dangling_link_when_its_target_appears_then_it_is_watched() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("docs")).unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    std::os::unix::fs::symlink("../assets/logo.png", dir.path().join("docs/logo.png")).unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["docs/logo.png"])).unwrap();

    // When
    std::fs::write(dir.path().join("assets/logo.png"), "one").unwrap();
    let made = next_batch(&mut watch, "the new target");
    std::fs::write(dir.path().join("assets/logo.png"), "two").unwrap();
    let changed = next_batch(&mut watch, "the changed target");

    // Then
    assert!(made.iter().any(|own| own == Path::new("docs/logo.png")), "{made:?}");
    assert!(changed.iter().any(|own| own == Path::new("docs/logo.png")), "{changed:?}");
}

#[test]
fn given_watched_folder_when_it_is_replaced_by_a_link_outside_then_the_watch_ends() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("folder")).unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&["folder"], &[])).unwrap();

    // When
    std::fs::remove_dir(dir.path().join("folder")).unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("folder")).unwrap();
    std::fs::write(outside.path().join("a.rs"), "one").unwrap();

    // Then
    assert!(next_fails(&mut watch, "the escaped folder"));
}

#[test]
fn given_watched_file_in_a_folder_when_the_folder_is_deleted_and_comes_back_then_it_is_watched_again() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("folder")).unwrap();
    std::fs::write(dir.path().join("folder/a.txt"), "one").unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["folder/a.txt"])).unwrap();

    // When
    std::fs::remove_dir_all(dir.path().join("folder")).unwrap();
    let gone = next_batch(&mut watch, "the deleted folder");
    std::fs::create_dir(dir.path().join("folder")).unwrap();
    let folder = next_batch(&mut watch, "the folder again");
    std::fs::write(dir.path().join("folder/a.txt"), "two").unwrap();
    let made = next_batch(&mut watch, "the new file");
    std::fs::write(dir.path().join("folder/a.txt"), "three").unwrap();
    let written = next_batch(&mut watch, "the next write");

    // Then
    assert!(gone.iter().any(|own| own == Path::new("folder/a.txt")), "{gone:?}");
    assert!(folder.iter().any(|own| own == Path::new("folder/a.txt")), "{folder:?}");
    assert!(made.iter().any(|own| own == Path::new("folder/a.txt")), "{made:?}");
    assert!(written.iter().any(|own| own == Path::new("folder/a.txt")), "{written:?}");
}

#[test]
fn given_file_through_link_when_the_link_moves_to_another_folder_then_the_new_file_is_watched() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("v1")).unwrap();
    std::fs::create_dir(dir.path().join("v2")).unwrap();
    std::fs::write(dir.path().join("v1/notes.txt"), "one").unwrap();
    std::fs::write(dir.path().join("v2/notes.txt"), "two").unwrap();
    std::os::unix::fs::symlink("v1", dir.path().join("current")).unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["current/notes.txt"])).unwrap();

    // When
    std::os::unix::fs::symlink("v2", dir.path().join("next")).unwrap();
    std::fs::rename(dir.path().join("next"), dir.path().join("current")).unwrap();
    let retargeted = next_batch(&mut watch, "the retargeted link");
    std::fs::write(dir.path().join("v2/notes.txt"), "three").unwrap();
    let written = next_batch(&mut watch, "the file in the new target");

    // Then
    assert!(retargeted.iter().any(|own| own == Path::new("current/notes.txt")), "{retargeted:?}");
    assert!(written.iter().any(|own| own == Path::new("current/notes.txt")), "{written:?}");
}

#[test]
fn given_an_empty_request_when_watching_then_it_is_refused() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let watches = FileWatches::new();

    // When
    let result = watches.watch(&root(dir.path()), &WatchPaths::default());

    // Then
    assert!(result.is_err());
}

#[test]
fn given_file_in_folders_that_are_not_there_yet_when_they_appear_then_it_is_watched() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["new/plot.txt"])).unwrap();

    // When
    std::fs::create_dir(dir.path().join("new")).unwrap();
    let folder = next_batch(&mut watch, "the new folder");
    std::fs::write(dir.path().join("new/plot.txt"), "one").unwrap();
    let made = next_batch(&mut watch, "the new file");
    std::fs::write(dir.path().join("new/plot.txt"), "two").unwrap();
    let written = next_batch(&mut watch, "the next write");

    // Then
    assert!(folder.iter().any(|own| own == Path::new("new/plot.txt")), "{folder:?}");
    assert!(made.iter().any(|own| own == Path::new("new/plot.txt")), "{made:?}");
    assert!(written.iter().any(|own| own == Path::new("new/plot.txt")), "{written:?}");
}

#[test]
fn given_two_paths_to_the_same_file_when_it_changes_then_both_paths_are_reported() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/a.txt"), "one").unwrap();
    std::os::unix::fs::symlink("src", dir.path().join("alias")).unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["src/a.txt", "alias/a.txt"])).unwrap();

    // When
    std::fs::write(dir.path().join("src/a.txt"), "two").unwrap();
    let changed = next_batch(&mut watch, "the write");

    // Then
    assert!(
        changed.iter().any(|own| own == Path::new("src/a.txt"))
            && changed.iter().any(|own| own == Path::new("alias/a.txt")),
        "{changed:?}"
    );
}

#[test]
fn given_link_inside_another_link_when_it_moves_then_the_file_is_watched_again() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    std::fs::create_dir(dir.path().join("docs")).unwrap();
    std::fs::write(dir.path().join("assets/v1.txt"), "one").unwrap();
    std::fs::write(dir.path().join("assets/v2.txt"), "two").unwrap();
    std::os::unix::fs::symlink("v1.txt", dir.path().join("assets/current")).unwrap();
    std::os::unix::fs::symlink("../assets/current", dir.path().join("docs/logo")).unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["docs/logo"])).unwrap();

    // When
    std::os::unix::fs::symlink("v2.txt", dir.path().join("assets/next")).unwrap();
    std::fs::rename(dir.path().join("assets/next"), dir.path().join("assets/current")).unwrap();
    let moved = next_batch(&mut watch, "the moved inner link");
    std::fs::write(dir.path().join("assets/v2.txt"), "three").unwrap();
    let written = next_batch(&mut watch, "the write through the new target");

    // Then
    assert!(moved.iter().any(|own| own == Path::new("docs/logo")), "{moved:?}");
    assert!(written.iter().any(|own| own == Path::new("docs/logo")), "{written:?}");
}

#[test]
fn given_more_connections_than_watches_allow_when_watching_then_it_is_refused_until_others_close() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    (0..9).for_each(|at| std::fs::create_dir(dir.path().join(format!("d{at}"))).unwrap());
    let watches = FileWatches::new();
    let root = root(dir.path());
    let kept: Vec<_> = (0..8)
        .map(|at| {
            watches
                .watch(&root, &WatchPaths { folders: vec![PathBuf::from(format!("d{at}"))], files: Vec::new() })
                .unwrap()
        })
        .collect();

    // When
    let refused = watches.watch(&root, &WatchPaths { folders: vec!["d8".into()], files: Vec::new() });
    let mut kept = kept;
    drop(kept.pop());
    let accepted = watches.watch(&root, &WatchPaths { folders: vec!["d8".into()], files: Vec::new() });

    // Then
    assert!(matches!(refused, Err(WatchError::Busy)));
    assert!(accepted.is_ok());
}

#[test]
fn given_two_paths_where_a_link_moves_to_the_other_when_it_changes_then_both_are_reported() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("v1")).unwrap();
    std::fs::create_dir(dir.path().join("v2")).unwrap();
    std::fs::write(dir.path().join("v1/n.txt"), "one").unwrap();
    std::fs::write(dir.path().join("v2/n.txt"), "two").unwrap();
    std::os::unix::fs::symlink("v1", dir.path().join("current")).unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["v2/n.txt", "current/n.txt"])).unwrap();

    // When
    std::os::unix::fs::symlink("v2", dir.path().join("next")).unwrap();
    std::fs::rename(dir.path().join("next"), dir.path().join("current")).unwrap();
    let _ = next_batch(&mut watch, "the link move");
    std::fs::write(dir.path().join("v2/n.txt"), "three").unwrap();
    let changed = next_batch(&mut watch, "the write");

    // Then
    assert!(
        changed.iter().any(|own| own == Path::new("v2/n.txt"))
            && changed.iter().any(|own| own == Path::new("current/n.txt")),
        "{changed:?}"
    );
}

#[test]
fn given_missing_folder_and_a_good_file_when_watching_then_the_file_is_still_watched() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one").unwrap();
    let watches = FileWatches::new();
    let mut watch = watches
        .watch(&root(dir.path()), &WatchPaths { folders: vec!["gone".into()], files: vec!["a.txt".into()] })
        .unwrap();

    // When
    std::fs::write(dir.path().join("a.txt"), "two").unwrap();
    let changed = next_batch(&mut watch, "the write");

    // Then
    assert!(changed.iter().any(|own| own == Path::new("a.txt")), "{changed:?}");
}

#[test]
fn given_file_link_to_the_outside_when_watching_then_it_is_refused() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "one").unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), dir.path().join("link.txt")).unwrap();
    let watches = FileWatches::new();
    let ask = WatchPaths { folders: Vec::new(), files: vec!["link.txt".into()] };

    // When
    let result = watches.watch(&root(dir.path()), &ask);

    // Then
    assert!(result.is_err());
}

#[test]
fn given_link_through_git_metadata_when_watching_then_it_is_refused() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::create_dir(dir.path().join("real")).unwrap();
    std::fs::write(dir.path().join("real/file.txt"), "one").unwrap();
    std::os::unix::fs::symlink("../real", dir.path().join(".git/link")).unwrap();
    std::os::unix::fs::symlink(".git/link/file.txt", dir.path().join("alias.txt")).unwrap();
    let watches = FileWatches::new();
    let ask = WatchPaths { folders: Vec::new(), files: vec!["alias.txt".into()] };

    // When
    let result = watches.watch(&root(dir.path()), &ask);

    // Then
    assert!(result.is_err());
}

#[test]
fn given_workspace_folder_when_it_is_replaced_then_the_watch_ends() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let moved = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one").unwrap();
    let watches = FileWatches::new();
    let mut watch = watches.watch(&root(dir.path()), &targets(&[], &["a.txt"])).unwrap();

    // When
    std::fs::rename(dir.path(), moved.path().join("old")).unwrap();
    std::fs::create_dir(dir.path()).unwrap();
    std::fs::write(dir.path().join("a.txt"), "two").unwrap();

    // Then
    assert!(next_fails(&mut watch, "the workspace folder change"));
}
