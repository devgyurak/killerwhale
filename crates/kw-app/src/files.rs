//! The files of a workspace for the editor: listing, reading, searching, and changing them.

use std::collections::HashMap;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use kw_core::files::{Entry, sort};
use kw_core::id::WorkspaceId;
use kw_core::path::CanonicalPath;
use kw_core::source_control::stamp;
use kw_core::text::{Document, LARGEST_FILE};

use crate::api::{Failure, FailureKind, FileAnswer, FileAsk, FileName, FileState, FolderState, Seen};
use crate::ports::{FileError, FileRead, FileTree, SourceControl, Written};

/// More files than this are not offered by name.
const MOST_NAMES: usize = 100_000;

/// The folder that a question is about.
pub struct Place {
    pub workspace: WorkspaceId,
    pub root: CanonicalPath,
    /// Other worktrees of the same project inside of it. Their files are not its own.
    pub skip: Vec<CanonicalPath>,
    /// Every workspace inside of it.
    pub nested: Vec<CanonicalPath>,
}

pub struct WorkFiles {
    disk: Arc<dyn FileTree>,
    git: Arc<dyn SourceControl>,
    /// Tells the search that runs in a workspace to stop.
    searches: Mutex<HashMap<WorkspaceId, Arc<AtomicBool>>>,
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

impl Place {
    /// Nobody may move or delete a worktree as if it were a folder like any other.
    fn check_free(&self, path: &Path) -> Result<(), FileError> {
        check(path)?;
        let Ok(full) = CanonicalPath::new(self.root.as_path().join(path)) else {
            return Err(FileError::Unfit(path.into(), "it is not a place in the workspace"));
        };
        // Whether the volume tells letter cases apart is not known here, so it is taken to be one that does not.
        if self.nested.iter().any(|other| full.may_have_contained(other, true)) {
            return Err(FileError::Unfit(path.into(), "a workspace is in it. Remove that first"));
        }
        Ok(())
    }
}

impl WorkFiles {
    pub fn new(disk: Arc<dyn FileTree>, git: Arc<dyn SourceControl>) -> Self {
        Self { disk, git, searches: Mutex::default() }
    }

    pub fn answer(&self, place: &Place, ask: FileAsk) -> Result<FileAnswer, Failure> {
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
            FileAsk::Move { from, to } => {
                check(&to)?;
                place.check_free(&from)?;
                self.disk.rename(root, &from, &to)?;
                FileAnswer::Done
            }
            FileAsk::Trash { path } => {
                place.check_free(&path)?;
                match self.disk.trash(root, &path) {
                    // Somebody else was faster.
                    Ok(()) | Err(FileError::Missing(_)) => FileAnswer::Done,
                    Err(FileError::Failed(_, why)) => FileAnswer::NoTrash { why },
                    Err(e) => return Err(e.into()),
                }
            }
            FileAsk::Delete { path } => {
                place.check_free(&path)?;
                match self.disk.delete(root, &path) {
                    Ok(()) | Err(FileError::Missing(_)) => FileAnswer::Done,
                    Err(e) => return Err(e.into()),
                }
            }
        })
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
