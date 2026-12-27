//! What is done with the answers of the disk. The disk itself is tested in `kw-host`, and both together in `kw`.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use kw_app::api::{FileAnswer, FileAsk};
use kw_app::files::{Place, WorkFiles};
use kw_app::ports::{FileError, FileRead, FileTree, Gap, GitError, PushPlace, SourceControl, Written};
use kw_core::files::{Entry, Found, Search};
use kw_core::forge::Remote;
use kw_core::id::WorkspaceId;
use kw_core::path::CanonicalPath;
use kw_core::source_control::{
    Branch, ChangeSet, Commit, Comparison, Digest, Discard, Exchange, Versions, WorkingTree,
};

/// Has no trash, and searches until it is told to stop.
struct Disk {
    searches: mpsc::Sender<()>,
}

type Done<T> = Result<T, FileError>;

fn nothing<T>() -> Done<T> {
    Err(FileError::Unfit(PathBuf::new(), "not part of this test"))
}

/// Fails when nobody stops it.
fn until_stopped<T: Default>(stop: &AtomicBool) -> Done<T> {
    let until = Instant::now() + Duration::from_secs(30);
    while !stop.load(Ordering::Relaxed) {
        if Instant::now() > until {
            return nothing();
        }
        std::thread::yield_now();
    }
    Ok(T::default())
}

impl FileTree for Disk {
    fn list(&self, _: &CanonicalPath, _: &Path) -> Done<Vec<Entry>> {
        nothing()
    }
    fn read(&self, _: &CanonicalPath, _: &Path, _: Option<u64>, _: u64) -> Done<FileRead> {
        nothing()
    }
    fn write(&self, _: &CanonicalPath, _: &Path, _: &[u8], _: Option<u64>, _: bool) -> Done<Written> {
        nothing()
    }
    fn create(&self, _: &CanonicalPath, _: &Path, _: bool) -> Done<()> {
        nothing()
    }
    fn copy(&self, _: &CanonicalPath, _: &Path) -> Done<PathBuf> {
        nothing()
    }
    fn bring(&self, _: &CanonicalPath, _: &Path, _: &Path, stop: &AtomicBool) -> Done<(PathBuf, usize)> {
        self.searches.send(()).unwrap();
        until_stopped(stop)
    }
    fn rename(&self, _: &CanonicalPath, _: &Path, _: &Path, _: &[CanonicalPath]) -> Done<()> {
        nothing()
    }
    fn trash(&self, _: &CanonicalPath, path: &Path, _: &[CanonicalPath]) -> Done<()> {
        Err(FileError::Failed(path.into(), "this volume has no trash".into()))
    }
    fn delete(&self, _: &CanonicalPath, _: &Path, _: &[CanonicalPath]) -> Done<()> {
        nothing()
    }
    fn names(&self, _: &CanonicalPath, _: &[CanonicalPath], _: usize) -> Done<(Vec<PathBuf>, bool)> {
        nothing()
    }
    fn search(&self, _: &CanonicalPath, _: &[CanonicalPath], search: &Search, stop: &AtomicBool) -> Done<Found> {
        self.searches.send(()).unwrap();
        if search.text == "first" { until_stopped(stop) } else { Ok(Found::default()) }
    }
}

struct NoGit;

fn no_git<T>() -> Result<T, GitError> {
    Err(GitError::NotARepository(PathBuf::new()))
}

type Asked<T> = Result<T, GitError>;

impl SourceControl for NoGit {
    fn working_tree(&self, _: &CanonicalPath) -> Asked<WorkingTree> {
        no_git()
    }
    fn versions(&self, _: &CanonicalPath, _: &Path, _: Option<&Path>, _: &Comparison) -> Asked<Versions> {
        no_git()
    }
    fn stage(&self, _: &CanonicalPath, _: &[PathBuf]) -> Asked<()> {
        no_git()
    }
    fn unstage(&self, _: &CanonicalPath, _: &[PathBuf]) -> Asked<()> {
        no_git()
    }
    fn resolve(&self, _: &CanonicalPath, _: &[PathBuf]) -> Asked<()> {
        no_git()
    }
    fn discard(&self, _: &CanonicalPath, _: &[Discard]) -> Asked<()> {
        no_git()
    }
    fn commit(&self, _: &CanonicalPath, _: &str) -> Asked<()> {
        no_git()
    }
    fn exchange(&self, _: &CanonicalPath, _: Exchange) -> Asked<()> {
        no_git()
    }
    fn changes_since(&self, _: &CanonicalPath, _: &str) -> Asked<ChangeSet> {
        no_git()
    }
    fn changes_of(&self, _: &CanonicalPath, _: &str) -> Asked<ChangeSet> {
        no_git()
    }
    fn changes_in(&self, _: &CanonicalPath, _: &str) -> Asked<ChangeSet> {
        no_git()
    }
    fn ignored(&self, _: &CanonicalPath, _: &[PathBuf]) -> Asked<HashSet<PathBuf>> {
        no_git()
    }
    fn log(&self, _: &CanonicalPath, _: u32) -> Asked<Vec<Commit>> {
        no_git()
    }
    fn digest(&self, _: &CanonicalPath, _: Option<&str>) -> Asked<Digest> {
        no_git()
    }
    fn full_name(&self, _: &CanonicalPath, _: &str) -> Asked<String> {
        no_git()
    }
    fn branches(&self, _: &CanonicalPath) -> Asked<Vec<Branch>> {
        no_git()
    }
    fn merge(&self, _: &CanonicalPath, _: &str) -> Asked<()> {
        no_git()
    }
    fn push_place(&self, _: &CanonicalPath) -> Asked<PushPlace> {
        no_git()
    }
    fn push_to(&self, _: &CanonicalPath, _: &PushPlace, _: Option<&str>) -> Asked<()> {
        no_git()
    }
    fn sources(&self, _: &CanonicalPath) -> Asked<Vec<Remote>> {
        no_git()
    }
    fn gap_to(&self, _: &CanonicalPath, _: &str, _: &str) -> Asked<Option<Gap>> {
        no_git()
    }
    fn followed(&self, _: &CanonicalPath, _: &str) -> Asked<Option<(String, String)>> {
        no_git()
    }
    fn messages(&self, _: &CanonicalPath, _: &str) -> Asked<Vec<String>> {
        no_git()
    }
    fn pull_template(&self, _: &CanonicalPath) -> Option<String> {
        None
    }
}

/// The second value hears of every search and copy that begins.
fn files() -> (Arc<WorkFiles>, mpsc::Receiver<()>) {
    let (searches, begun) = mpsc::channel();
    (Arc::new(WorkFiles::new(Arc::new(Disk { searches }), Arc::new(NoGit))), begun)
}

fn place() -> Place {
    let root = CanonicalPath::new("/code/shop").unwrap();
    Place { workspace: WorkspaceId::new("ws_1"), root, skip: Vec::new(), nested: Vec::new() }
}

fn search(text: &str) -> FileAsk {
    FileAsk::Search { search: Search { text: text.to_owned(), ..Search::default() } }
}

#[test]
fn given_volume_without_a_trash_when_deleting_then_the_window_hears_why_and_can_ask() {
    // Given
    let (files, _begun) = files();

    // When
    let answer = files.answer(&place(), FileAsk::Trash { path: "notes.txt".into() }).unwrap();

    // Then
    assert_eq!(answer, FileAnswer::NoTrash { why: "this volume has no trash".into() });
}

#[test]
fn given_search_that_runs_when_another_one_begins_in_the_workspace_then_the_first_one_ends() {
    // Given
    let (files, begun) = files();
    let own = files.clone();
    let first = std::thread::spawn(move || own.answer(&place(), search("first")).is_ok());
    begun.recv().unwrap();

    // When
    let second = files.answer(&place(), search("second")).is_ok();

    // Then
    assert!(second);
    assert!(first.join().unwrap(), "it was not told to stop");
}

#[test]
fn given_file_that_is_copied_when_told_to_stop_then_it_ends_and_that_of_another_workspace_does_not() {
    // Given
    let (files, begun) = files();
    let bring = || FileAsk::Bring { from: "/tmp/large".into(), into: PathBuf::new() };
    let start = |place: Place| {
        let own = files.clone();
        std::thread::spawn(move || own.answer(&place, bring()).is_ok())
    };
    let other = || Place { workspace: WorkspaceId::new("ws_2"), ..place() };
    let (first, second) = (start(place()), start(other()));
    let _ = [(); 2].map(|()| begun.recv().unwrap());

    // When
    let answer = files.answer(&place(), FileAsk::StopBringing);
    let has_ended = first.join().unwrap();
    let goes_on = !second.is_finished();
    files.answer(&other(), FileAsk::StopBringing).unwrap();

    // Then
    assert_eq!((answer.unwrap(), has_ended, goes_on), (FileAnswer::Done, true, true));
    assert!(second.join().unwrap());
}
