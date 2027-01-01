//! What is done with the answers of the disk. The disk itself is tested in `kw-host`, and both together in `sr`.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use kw_app::api::{Failure, FailureKind, FileAnswer, FileAsk, LOOK_BUSY, Seen};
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
    look_begun: Mutex<Option<mpsc::Sender<()>>>,
    look_release: Mutex<Option<mpsc::Receiver<()>>>,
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
        let begun = self.look_begun.lock().unwrap().take();
        if let Some(begun) = begun {
            begun.send(()).unwrap();
            let wait = self.look_release.lock().unwrap().take();
            if let Some(wait) = wait {
                wait.recv().unwrap();
            }
        }
        Ok(Vec::new())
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
    let disk = Disk { searches, look_begun: Mutex::new(None), look_release: Mutex::new(None) };
    (Arc::new(WorkFiles::new(Arc::new(disk), Arc::new(NoGit))), begun)
}

fn blocking_files() -> (Arc<WorkFiles>, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (searches, _) = mpsc::channel();
    let (begun_sender, begun) = mpsc::channel();
    let (release, release_receiver) = mpsc::channel();
    let disk =
        Disk { searches, look_begun: Mutex::new(Some(begun_sender)), look_release: Mutex::new(Some(release_receiver)) };
    (Arc::new(WorkFiles::new(Arc::new(disk), Arc::new(NoGit))), begun, release)
}

fn look_folder() -> FileAsk {
    FileAsk::Look { folders: vec![Seen { path: "".into(), mark: None }], files: Vec::new() }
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

fn keep_looking_elsewhere(files: Arc<WorkFiles>) {
    std::thread::spawn(move || {
        let mut other = place();
        other.workspace = WorkspaceId::new("ws_2");
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(300));
            let _ = files.answer(&other, look_folder());
        }
    });
}

#[test]
fn given_look_waiting_when_another_workspace_keeps_finishing_then_it_still_answers_busy_after_two_seconds() {
    // Given
    let (files, begun, release) = blocking_files();
    let own = files.clone();
    let first = std::thread::spawn(move || own.answer(&place(), look_folder()).is_ok());
    begun.recv().unwrap();
    keep_looking_elsewhere(files.clone());

    // When
    let started = Instant::now();
    let second = files.answer(&place(), look_folder());
    let waited = started.elapsed();
    release.send(()).unwrap();
    let first = first.join().unwrap();

    // Then
    assert!(first);
    assert!(waited < Duration::from_millis(2_500), "{waited:?}");
    assert_eq!(second.map(|_| ()).unwrap_err(), Failure::new(FailureKind::Unavailable, LOOK_BUSY));
}

#[test]
fn given_look_that_is_still_waiting_when_another_begins_then_it_waits_before_answering_busy() {
    // Given
    let (files, begun, release) = blocking_files();
    let own = files.clone();
    let first = std::thread::spawn(move || own.answer(&place(), look_folder()).is_ok());
    begun.recv().unwrap();

    // When
    let started = Instant::now();
    let second = files.answer(&place(), look_folder());
    let waited = started.elapsed();
    let mut other = place();
    other.workspace = WorkspaceId::new("ws_2");
    let elsewhere = files.answer(&other, look_folder()).is_ok();
    release.send(()).unwrap();
    let first = first.join().unwrap();

    // Then
    assert!(first);
    assert!(waited >= Duration::from_millis(1_500), "{waited:?}");
    assert_eq!(second.map(|_| ()).unwrap_err(), Failure::new(FailureKind::Unavailable, LOOK_BUSY));
    assert!(elsewhere);
}

#[test]
fn given_look_stuck_on_one_path_when_another_path_is_looked_at_then_it_is_answered() {
    // Given
    let (files, begun, release) = blocking_files();
    let own = files.clone();
    let first = std::thread::spawn(move || own.answer(&place(), look_folder()).is_ok());
    begun.recv().unwrap();

    // When
    let second = files.answer(
        &place(),
        FileAsk::Look { folders: vec![Seen { path: "other".into(), mark: None }], files: Vec::new() },
    );

    // Then
    release.send(()).unwrap();
    assert!(second.is_ok());
    assert!(first.join().unwrap());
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
