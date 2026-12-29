//! The files of a workspace for the editor: listing, reading, searching, and changing them.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kw_core::files::{Entry, sort};
use kw_core::id::WorkspaceId;
use kw_core::path::CanonicalPath;
use kw_core::source_control::stamp;
use kw_core::text::{Document, LARGEST_FILE};
use kw_core::toolchain;

use crate::api::{Failure, FailureKind, FileAnswer, FileAsk, FileName, FileState, FolderState, LOOK_BUSY, Seen};
use crate::ports::{FileError, FileRead, FileTree, SourceControl, Written};

/// More files than this are not offered by name.
const MOST_NAMES: usize = 100_000;
/// How long a look waits for another look of the same workspace before answering that it is busy.
const LOOK_WAIT: Duration = Duration::from_secs(2);
/// How many looks may wait on one workspace's disk at once.
const MOST_LOOKS: usize = 4;

/// A file that tells how a project is tested is not larger.
const LARGEST_MANIFEST: u64 = 1024 * 1024;

/// The folder that a question is about.
pub struct Place {
    pub workspace: WorkspaceId,
    pub root: CanonicalPath,
    /// Other worktrees of the same project inside of it. Their files are not its own.
    pub skip: Vec<CanonicalPath>,
    /// Every workspace inside of it. Nobody may move or delete one as if it were a folder like any other.
    pub nested: Vec<CanonicalPath>,
}

pub struct WorkFiles {
    disk: Arc<dyn FileTree>,
    git: Arc<dyn SourceControl>,
    /// Tells the search that runs in a workspace to stop.
    searches: Mutex<HashMap<WorkspaceId, Arc<AtomicBool>>>,
    /// The same for what is copied into one.
    copies: Mutex<Vec<(WorkspaceId, Arc<AtomicBool>)>>,
    /// Looks in flight, keyed by their paths, and how many wait on each workspace.
    looks: Mutex<LookState>,
    look_done: Condvar,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct LookKey {
    workspace: WorkspaceId,
    folders: Vec<PathBuf>,
    files: Vec<PathBuf>,
}

#[derive(Default)]
struct LookState {
    keys: HashSet<LookKey>,
    counts: HashMap<WorkspaceId, usize>,
}

struct LookGuard<'a> {
    looks: &'a Mutex<LookState>,
    look_done: &'a Condvar,
    key: LookKey,
}

impl Drop for LookGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.looks.lock().unwrap_or_else(PoisonError::into_inner);
        state.keys.remove(&self.key);
        if let Some(count) = state.counts.get_mut(&self.key.workspace) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.counts.remove(&self.key.workspace);
            }
        }
        self.look_done.notify_all();
    }
}

impl From<FileError> for Failure {
    fn from(e: FileError) -> Self {
        let kind = match e {
            FileError::Missing(_) => FailureKind::NotFound,
            FileError::Exists(_) => FailureKind::Conflict,
            FileError::Outside(_) | FileError::Unfit(..) => FailureKind::Invalid,
            FileError::Failed(..) => FailureKind::Unavailable,
        };
        Self::new(kind, e.to_string())
    }
}

/// Is this a name that a change may be made to?
fn check(path: &Path) -> Result<(), FileError> {
    let is_git = |part: Component<'_>| part.as_os_str().eq_ignore_ascii_case(".git");
    if path.as_os_str().is_empty() {
        return Err(FileError::Unfit(path.into(), "it is the workspace itself"));
    }
    if path.components().any(is_git) {
        return Err(FileError::Unfit(path.into(), "git keeps its data there"));
    }
    Ok(())
}

impl WorkFiles {
    pub fn new(disk: Arc<dyn FileTree>, git: Arc<dyn SourceControl>) -> Self {
        Self {
            disk,
            git,
            searches: Mutex::default(),
            copies: Mutex::default(),
            looks: Mutex::default(),
            look_done: Condvar::new(),
        }
    }

    fn begin_look(
        &self,
        workspace: WorkspaceId,
        mut folders: Vec<PathBuf>,
        mut files: Vec<PathBuf>,
    ) -> Result<LookGuard<'_>, Failure> {
        folders.sort();
        folders.dedup();
        files.sort();
        files.dedup();
        let key = LookKey { workspace, folders, files };
        let deadline = Instant::now() + LOOK_WAIT;
        let mut state = self.looks.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let count = state.counts.get(&key.workspace).copied().unwrap_or(0);
            if !state.keys.contains(&key) && count < MOST_LOOKS {
                state.keys.insert(key.clone());
                *state.counts.entry(key.workspace.clone()).or_default() += 1;
                return Ok(LookGuard { looks: &self.looks, look_done: &self.look_done, key });
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Failure::new(FailureKind::Unavailable, LOOK_BUSY));
            }
            let (next, _) = self
                .look_done
                .wait_timeout(state, deadline.saturating_duration_since(now))
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
    }

    /// The command that tests the project in a folder, when its files tell exactly one.
    pub fn test_command(&self, root: &CanonicalPath) -> Option<&'static str> {
        let names = self.disk.list(root, Path::new("")).ok()?;
        let names: Vec<_> =
            names.into_iter().filter_map(|entry| entry.name.into_os_string().into_string().ok()).collect();
        toolchain::test_command(&names, |name| {
            match self.disk.read(root, Path::new(name), None, LARGEST_MANIFEST).ok()? {
                FileRead::Bytes { bytes, .. } => String::from_utf8(bytes).ok(),
                FileRead::Same | FileRead::TooLarge { .. } => None,
            }
        })
    }

    pub fn answer(&self, place: &Place, ask: FileAsk) -> Result<FileAnswer, Failure> {
        let _look = match &ask {
            FileAsk::Look { folders, files } => Some(self.begin_look(
                place.workspace.clone(),
                folders.iter().map(|seen| seen.path.clone()).collect(),
                files.iter().map(|seen| seen.path.clone()).collect(),
            )?),
            _ => None,
        };
        let root = &place.root;
        Ok(match ask {
            FileAsk::Look { folders, files } => FileAnswer::Look {
                folders: folders.iter().map(|seen| self.folder(root, seen)).collect(),
                files: files.iter().map(|seen| self.file(root, seen)).collect(),
            },
            FileAsk::Names => {
                let (names, is_cut) = self.disk.names(root, &place.skip, MOST_NAMES)?;
                FileAnswer::Names { names: names.into_iter().map(FileName).collect(), is_cut }
            }
            FileAsk::Search { search } => {
                let stop = Arc::new(AtomicBool::new(false));
                let mut searches = self.searches.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(last) = searches.insert(place.workspace.clone(), stop.clone()) {
                    last.store(true, Ordering::Relaxed);
                }
                drop(searches);
                let found = self.disk.search(root, &place.skip, &search, &stop);
                let mut searches = self.searches.lock().unwrap_or_else(PoisonError::into_inner);
                if searches.get(&place.workspace).is_some_and(|last| Arc::ptr_eq(last, &stop)) {
                    searches.remove(&place.workspace);
                }
                FileAnswer::Found(found?)
            }
            FileAsk::Save { path, text, form, over, may_create } => {
                check(&path)?;
                let bytes = form.write(&text);
                match self.disk.write(root, &path, &bytes, over, may_create)? {
                    Written::Done { mark } => FileAnswer::Saved { stamp: stamp(&bytes[..]), mark },
                    Written::Changed => FileAnswer::ChangedMeanwhile,
                    Written::Missing => FileAnswer::GoneMeanwhile,
                }
            }
            FileAsk::Create { path, is_folder } => {
                check(&path)?;
                self.disk.create(root, &path, is_folder)?;
                FileAnswer::Done
            }
            FileAsk::Copy { path } => {
                check(&path)?;
                FileAnswer::Copied(FileName(self.disk.copy(root, &path)?))
            }
            FileAsk::Bring { from, into } => {
                if !into.as_os_str().is_empty() {
                    check(&into)?;
                }
                let stop = Arc::new(AtomicBool::new(false));
                self.copies().push((place.workspace.clone(), stop.clone()));
                let brought = self.disk.bring(root, &from, &into, &stop);
                self.copies().retain(|(_, other)| !Arc::ptr_eq(other, &stop));
                let (name, left_out) = brought?;
                FileAnswer::Brought { name: FileName(name), left_out }
            }
            FileAsk::StopBringing => {
                for (_, stop) in self.copies().iter().filter(|(workspace, _)| *workspace == place.workspace) {
                    stop.store(true, Ordering::Relaxed);
                }
                FileAnswer::Done
            }
            FileAsk::Move { from, to } => {
                check(&to)?;
                check(&from)?;
                self.disk.rename(root, &from, &to, &place.nested)?;
                FileAnswer::Done
            }
            FileAsk::Trash { path } => {
                check(&path)?;
                match self.disk.trash(root, &path, &place.nested) {
                    // Somebody else was faster.
                    Ok(()) | Err(FileError::Missing(_)) => FileAnswer::Done,
                    Err(FileError::Failed(_, why)) => FileAnswer::NoTrash { why },
                    Err(e) => return Err(e.into()),
                }
            }
            FileAsk::Delete { path } => {
                check(&path)?;
                match self.disk.delete(root, &path, &place.nested) {
                    Ok(()) | Err(FileError::Missing(_)) => FileAnswer::Done,
                    Err(e) => return Err(e.into()),
                }
            }
        })
    }

    fn copies(&self) -> MutexGuard<'_, Vec<(WorkspaceId, Arc<AtomicBool>)>> {
        self.copies.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn folder(&self, root: &CanonicalPath, seen: &Seen) -> FolderState {
        let mut entries = match self.disk.list(root, &seen.path) {
            Ok(entries) => entries,
            Err(FileError::Missing(_)) => return FolderState::Missing,
            Err(e) => return FolderState::Failed(e.to_string()),
        };
        sort(&mut entries);
        let mark = stamp(&entries);
        if seen.mark == Some(mark) {
            return FolderState::Same;
        }
        self.mark_ignored(root, &seen.path, &mut entries);
        FolderState::Entries { mark, entries }
    }

    /// Only for the looks: without an answer of git nothing is grey.
    fn mark_ignored(&self, root: &CanonicalPath, folder: &Path, entries: &mut [Entry]) {
        let paths: Vec<_> = entries.iter().map(|entry| folder.join(&entry.name)).collect();
        if paths.is_empty() {
            return;
        }
        let ignored = self.git.ignored(root, &paths).unwrap_or_default();
        for (entry, path) in entries.iter_mut().zip(&paths) {
            entry.is_ignored = ignored.contains(path);
        }
    }

    fn file(&self, root: &CanonicalPath, seen: &Seen) -> FileState {
        match self.disk.read(root, &seen.path, seen.mark, LARGEST_FILE) {
            Ok(FileRead::Same) => FileState::Same,
            Ok(FileRead::Bytes { bytes, mark }) => match Document::read(&bytes) {
                Some(document) => FileState::Text { mark, document: Box::new(document) },
                None => FileState::Binary { mark },
            },
            Ok(FileRead::TooLarge { mark }) => FileState::TooLarge { mark },
            Err(FileError::Missing(_)) => FileState::Missing,
            Err(e) => FileState::Failed(e.to_string()),
        }
    }
}

/// The workspaces inside of another one.
pub fn nested<'w>(root: &CanonicalPath, all: impl Iterator<Item = &'w CanonicalPath>) -> Vec<CanonicalPath> {
    all.filter(|other| *other != root && root.may_have_contained(other, true)).cloned().collect()
}
