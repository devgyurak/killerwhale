//! What is on the disk, for the parts of the window that show it: the open folders of the explorer and the open files.
//! Only the selected workspace is looked at.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui::{Context, EventEmitter, Task};
use kw_app::api::{Failure, FailureKind, FileAnswer, FileAsk, FileState, FolderState, Reply, Request, Seen};
use kw_core::explorer::{Listing, Listings};
use kw_core::id::WorkspaceId;

use crate::link::{Shared, off_thread};
use crate::trees::pause;

/// A file has changed, or was read for the first time.
pub struct FileNews {
    pub workspace: WorkspaceId,
    pub path: PathBuf,
    pub state: FileState,
}

#[derive(Default)]
struct Folder {
    listings: Listings,
    marks: HashMap<PathBuf, u64>,
}

/// What somebody wants to know about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Watched {
    pub workspace: Option<WorkspaceId>,
    pub folders: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
}

pub struct Files {
    backend: Shared,
    watched: Watched,
    /// Of every workspace that was shown, so that it is there at once when the user comes back.
    folders: HashMap<WorkspaceId, Folder>,
    marks: HashMap<(WorkspaceId, PathBuf), u64>,
    /// Looks are numbered. What one of them says about a file that was written after it had begun is old.
    round: u64,
    written: HashMap<(WorkspaceId, PathBuf), u64>,
    is_window_active: bool,
    looking: Option<Task<()>>,
}

impl EventEmitter<FileNews> for Files {}

impl Files {
    pub fn new(backend: Shared) -> Self {
        Self {
            backend,
            watched: Watched::default(),
            folders: HashMap::new(),
            marks: HashMap::new(),
            round: 0,
            written: HashMap::new(),
            is_window_active: true,
            looking: None,
        }
    }

    pub fn listings(&self, workspace: &WorkspaceId) -> Option<&Listings> {
        self.folders.get(workspace).map(|folder| &folder.listings)
    }

    pub fn watch(&mut self, watched: Watched, cx: &mut Context<Self>) {
        if self.watched == watched {
            return;
        }
        let old = std::mem::replace(&mut self.watched, watched);
        if let Some(workspace) = &self.watched.workspace {
            // A folder that is opened again shows what was there until the answer comes, and is read anew.
            let known = self.folders.entry(workspace.clone()).or_default();
            let is_same = old.workspace.as_ref() == Some(workspace);
            let is_seen = |folder: &Path| is_same && old.folders.iter().any(|own| own == folder);
            known.marks.retain(|folder, _| is_seen(folder));
        }
        self.look(cx);
    }

    /// Forgets workspaces that are not there any more.
    pub fn keep(&mut self, known: impl Fn(&WorkspaceId) -> bool) {
        self.folders.retain(|workspace, _| known(workspace));
        self.marks.retain(|(workspace, _), _| known(workspace));
        self.written.retain(|(workspace, _), _| known(workspace));
    }

    /// Whoever shows this file now has nothing yet.
    pub fn forget(&mut self, workspace: &WorkspaceId, path: &Path, cx: &mut Context<Self>) {
        self.marks.remove(&(workspace.clone(), path.to_path_buf()));
        self.look(cx);
    }

    /// This window has written the file, or is about to.
    pub fn wrote(&mut self, workspace: &WorkspaceId, path: &Path, mark: Option<u64>) {
        let key = (workspace.clone(), path.to_path_buf());
        self.written.insert(key.clone(), self.round);
        match mark {
            Some(mark) => drop(self.marks.insert(key, mark)),
            None => drop(self.marks.remove(&key)),
        }
    }

    pub fn set_active(&mut self, is_window_active: bool, cx: &mut Context<Self>) {
        if self.is_window_active != is_window_active {
            self.is_window_active = is_window_active;
            if is_window_active {
                self.look(cx);
            }
        }
    }

    /// The question about everything that is watched.
    fn question(&mut self) -> Option<(u64, WorkspaceId, FileAsk)> {
        let Watched { workspace, folders, files } = self.watched.clone();
        let workspace = workspace.filter(|_| !folders.is_empty() || !files.is_empty())?;
        self.round += 1;
        let known = self.folders.get(&workspace);
        let folders = folders.into_iter().map(|path| {
            let mark = known.and_then(|known| known.marks.get(&path)).copied();
            Seen { path, mark }
        });
        let files = files.into_iter().map(|path| {
            let mark = self.marks.get(&(workspace.clone(), path.clone())).copied();
            Seen { path, mark }
        });
        let ask = FileAsk::Look { folders: folders.collect(), files: files.collect() };
        Some((self.round, workspace, ask))
    }

    /// Looks now, and again and again.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        self.looking = Some(cx.spawn(async move |files, cx| {
            loop {
                let started = Instant::now();
                let Ok(Some((round, workspace, ask))) = files.update(cx, |files, _| files.question()) else { return };
                let Ok(backend) = files.read_with(cx, |files, _| files.backend.clone()) else { return };
                let (asked, request) = (ask.clone(), Request::Files { workspace: workspace.clone(), ask });
                let reply = off_thread(move || backend.request(request)).recv().await;
                let took = started.elapsed();
                let Ok(pause) = files.update(cx, |files, cx| {
                    match reply {
                        Ok(Ok(Reply::Files(answer))) => files.receive(round, &workspace, asked, answer, cx),
                        Ok(Err(failure)) if failure.kind != FailureKind::Unavailable => {
                            files.refused(&workspace, asked, &failure.message, cx);
                        }
                        // Everything stays as it was. A lost connection has its own message.
                        _ => {}
                    }
                    pause(took, files.is_window_active)
                }) else {
                    return;
                };
                cx.background_executor().timer(pause).await;
            }
        }));
    }

    /// What is known already stays. Nobody waits for the rest.
    fn refused(&mut self, workspace: &WorkspaceId, asked: FileAsk, why: &str, cx: &mut Context<Self>) {
        let FileAsk::Look { folders, files } = asked else { return };
        let known = self.folders.entry(workspace.clone()).or_default();
        let mut is_new = false;
        for folder in folders {
            known.listings.entry(folder.path).or_insert_with(|| {
                is_new = true;
                Listing::Failed(why.to_owned())
            });
        }
        for file in files.into_iter().filter(|file| file.mark.is_none()) {
            let state = FileState::Failed(why.to_owned());
            cx.emit(FileNews { workspace: workspace.clone(), path: file.path, state });
        }
        if is_new {
            cx.notify();
        }
    }

    fn receive(
        &mut self,
        round: u64,
        workspace: &WorkspaceId,
        asked: FileAsk,
        answer: FileAnswer,
        cx: &mut Context<Self>,
    ) {
        let (FileAsk::Look { folders: asked_folders, files: asked_files }, FileAnswer::Look { folders, files }) =
            (asked, answer)
        else {
            return;
        };
        let known = self.folders.entry(workspace.clone()).or_default();
        let mut is_new = false;
        for (seen, state) in asked_folders.into_iter().zip(folders) {
            let (mark, listing) = match state {
                FolderState::Same => continue,
                FolderState::Entries { mark, entries } => (Some(mark), Some(Listing::Entries(entries))),
                FolderState::Failed(why) => (None, Some(Listing::Failed(why))),
                // The folder above will say the same. The root has none.
                FolderState::Missing if seen.path.as_os_str().is_empty() => {
                    (None, Some(Listing::Failed(t!("The folder of this workspace is not there").to_owned())))
                }
                FolderState::Missing => (None, None),
            };
            match mark {
                Some(mark) => drop(known.marks.insert(seen.path.clone(), mark)),
                None => drop(known.marks.remove(&seen.path)),
            }
            is_new |= known.listings.get(&seen.path) != listing.as_ref();
            match listing {
                Some(listing) => drop(known.listings.insert(seen.path, listing)),
                None => drop(known.listings.remove(&seen.path)),
            }
        }
        for (seen, state) in asked_files.into_iter().zip(files) {
            let key = (workspace.clone(), seen.path);
            if self.written.get(&key).is_some_and(|written| *written >= round) {
                continue;
            }
            self.written.remove(&key);
            let mark = match &state {
                FileState::Same => continue,
                FileState::Text { mark, .. } | FileState::Binary { mark } | FileState::TooLarge { mark } => Some(*mark),
                FileState::Missing | FileState::Failed(_) => None,
            };
            match mark {
                Some(mark) => drop(self.marks.insert(key.clone(), mark)),
                None => drop(self.marks.remove(&key)),
            }
            cx.emit(FileNews { workspace: key.0, path: key.1, state });
        }
        if is_new {
            cx.notify();
        }
    }

    /// Asks for something that is done once, and looks again after it.
    pub fn ask(&self, workspace: WorkspaceId, ask: FileAsk, cx: &Context<Self>) -> Task<Result<FileAnswer, String>> {
        let backend = self.backend.clone();
        let reply = off_thread(move || backend.request(Request::Files { workspace, ask }));
        cx.spawn(async move |files, cx| {
            let gone = || Err(Failure::new(FailureKind::Unavailable, t!("the request was cut off")));
            let reply = reply.recv().await.unwrap_or_else(|_| gone());
            // The window may be gone, and nobody looks then.
            let _ = files.update(cx, |files, cx| files.look(cx));
            match reply {
                Ok(Reply::Files(answer)) => Ok(answer),
                Ok(_) => Err(t!("the daemon gave an answer to something else").to_owned()),
                Err(failure) => Err(failure.message),
            }
        })
    }
}
