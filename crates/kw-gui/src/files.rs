//! What is on the disk, for the parts of the window that show it: the open folders of the explorer and the open files.
//! Only the selected workspace is looked at.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{AppContext as _, Context, EventEmitter, Task};
use kw_app::api::{Failure, FailureKind, FileAnswer, FileAsk, FileState, FolderState, LOOK_BUSY, Reply, Request, Seen};
use kw_app::ports::WatchPaths;
use kw_core::explorer::{Listing, Listings};
use kw_core::id::WorkspaceId;

use crate::link::{Shared, Watch, WatchNews, off_thread};
use crate::trees::pause;

/// How often watched paths are looked at although the watcher reports changes.
const WATCH_SWEEP: Duration = Duration::from_secs(30);
/// How long a watch stays open before its retry backoff starts from the beginning.
const WATCH_STABLE: Duration = Duration::from_secs(30);
/// Shortest pause between two looks that a watch report asks for.
const EVENT_GAP: Duration = Duration::from_millis(50);
/// The same while the window is in the background.
const EVENT_GAP_BACKGROUND: Duration = Duration::from_secs(15);
const TIMES_SLOWER: u32 = 20;
const LONGEST_GAP: Duration = Duration::from_secs(120);
/// How many watched slots pictures may use together with open files and folders, under the daemon's 64.
const MOST_WATCH_SLOTS: usize = 56;
/// Picture news never waits longer than this, whatever the focus or the last look took.
const MOST_PICTURE_NEWS: Duration = Duration::from_secs(2);

fn event_gap(took: Duration, is_window_active: bool) -> Duration {
    let least = if is_window_active { EVENT_GAP } else { EVENT_GAP_BACKGROUND };
    took.saturating_mul(TIMES_SLOWER).max(least).min(LONGEST_GAP)
}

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
    /// Folder of the workspace. A different folder means a different watch, even when the id stays.
    pub root: Option<PathBuf>,
    pub folders: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    /// Pictures that a preview reads itself. The daemon only says when to read them again.
    pub pictures: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wake {
    Now,
    Timer(u64),
    Event,
}

enum Action {
    Wait,
    Skip,
    Ask { round: u64, workspace: WorkspaceId, ask: FileAsk, full: bool },
}

fn watch_slots(folders: &[PathBuf], files: &[PathBuf], pictures: &[PathBuf]) -> usize {
    let mut dirs = BTreeSet::new();
    let mut file_slots = BTreeSet::new();
    for folder in folders {
        dirs.insert(PathBuf::new());
        let mut current = PathBuf::new();
        for part in folder.components() {
            current.push(part);
            dirs.insert(current.clone());
        }
    }
    for file in files.iter().chain(pictures) {
        dirs.insert(PathBuf::new());
        let mut current = PathBuf::new();
        if let Some(parent) = file.parent() {
            for part in parent.components() {
                current.push(part);
                dirs.insert(current.clone());
            }
        }
        file_slots.insert(file.clone());
    }
    dirs.len() + file_slots.len()
}

/// Gives folders and open files priority, then adds pictures while the request fits under the daemon limit.
fn select_pictures(folders: &[PathBuf], files: &[PathBuf], pictures: &[PathBuf]) -> Vec<PathBuf> {
    let mut selected = Vec::new();
    for picture in pictures {
        selected.push(picture.clone());
        if watch_slots(folders, files, &selected) > MOST_WATCH_SLOTS {
            selected.pop();
        }
    }
    selected
}

fn touched_folder(folder: &Path, pending: &BTreeSet<PathBuf>) -> bool {
    pending.iter().any(|path| path == folder || path.parent() == Some(folder))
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
    /// A wake for a requested look is already queued.
    look_wake_pending: bool,
    wake: async_channel::Sender<Wake>,
    woken: async_channel::Receiver<Wake>,
    wait_round: u64,
    /// Which watch request is the newest. An answer for an older one is dropped.
    watch_round: u64,
    /// The round whose request is in flight, or waiting to try again.
    watch_opening: Option<u64>,
    /// The round of the watch that is open now.
    watch_active_round: u64,
    watch_task: Option<Task<()>>,
    is_watching: bool,
    /// Grows when pictures should be checked again, after a watch opens or after the event gap.
    watch_serial: u64,
    /// How long the last look took, for spacing the news that pictures should be checked again.
    last_took: Duration,
    /// A watch report concerns a watched picture.
    pictures_pending: bool,
    /// A timer for the picture news is already running.
    pictures_timer: bool,
    /// Invalidates an older picture news timer.
    pictures_gen: u64,
    /// Pictures that fit in the watch request sent last.
    watched_pictures: BTreeSet<PathBuf>,
    /// Pictures in the watch request that is being opened.
    opening_pictures: BTreeSet<PathBuf>,
    /// The last watch was too large with pictures, so open files and folders are watched without them.
    skip_pictures: bool,
    /// Folders that the open watch left out, so they are looked at every couple of seconds.
    poll_folders: Vec<PathBuf>,
    /// Files that the open watch left out, so they are looked at every couple of seconds.
    poll_files: Vec<PathBuf>,
    /// A polling look is due now.
    poll_due: bool,
    /// Paths that a watch reported since the last look.
    pending_paths: BTreeSet<PathBuf>,
    /// The next look asks about everything, not only the reported paths.
    full_look: bool,
    /// Consecutive recovery tries after an open watch closed.
    watch_retries: u32,
    /// Invalidates an older retry timer.
    watch_retry_gen: u64,
    /// The look loop is still running after this one. It only starts one loop.
    _look_guard: (),
}

impl EventEmitter<FileNews> for Files {}

impl Files {
    pub fn new(backend: Shared) -> Self {
        let (wake, woken) = async_channel::bounded(64);
        Self {
            backend,
            watched: Watched::default(),
            folders: HashMap::new(),
            marks: HashMap::new(),
            round: 0,
            written: HashMap::new(),
            is_window_active: true,
            looking: None,
            look_wake_pending: false,
            wake,
            woken,
            wait_round: 0,
            watch_round: 0,
            watch_opening: None,
            watch_active_round: 0,
            watch_task: None,
            is_watching: false,
            watch_serial: 0,
            last_took: Duration::ZERO,
            pictures_pending: false,
            pictures_timer: false,
            pictures_gen: 0,
            watched_pictures: BTreeSet::new(),
            opening_pictures: BTreeSet::new(),
            skip_pictures: false,
            poll_folders: Vec::new(),
            poll_files: Vec::new(),
            poll_due: false,
            pending_paths: BTreeSet::new(),
            full_look: true,
            watch_retries: 0,
            watch_retry_gen: 0,
            _look_guard: (),
        }
    }

    pub fn listings(&self, workspace: &WorkspaceId) -> Option<&Listings> {
        self.folders.get(workspace).map(|folder| &folder.listings)
    }

    pub(crate) fn watch_serial(&self) -> u64 {
        self.watch_serial
    }

    pub(crate) fn is_watching(&self) -> bool {
        self.is_watching
    }

    pub(crate) fn is_picture_watched(&self, relative: &Path) -> bool {
        self.watched_pictures.contains(relative)
    }

    pub fn watch(&mut self, watched: Watched, cx: &mut Context<Self>) {
        if self.watched == watched {
            return;
        }
        let old = std::mem::replace(&mut self.watched, watched);
        self.skip_pictures = false;
        if let Some(workspace) = &self.watched.workspace {
            // A folder that is opened again shows what was there until the answer comes, and is read anew.
            let known = self.folders.entry(workspace.clone()).or_default();
            let is_same = old.workspace.as_ref() == Some(workspace);
            let is_seen = |folder: &Path| is_same && old.folders.iter().any(|own| own == folder);
            known.marks.retain(|folder, _| is_seen(folder));
        }
        let affects_files = old.workspace != self.watched.workspace
            || old.root != self.watched.root
            || old.folders != self.watched.folders
            || old.files != self.watched.files;
        if affects_files {
            self.watch_round += 1;
            self.watch_retries = 0;
            self.watch_retry_gen += 1;
            self.clear_polling();
            self.watched_pictures.clear();
            self.opening_pictures.clear();
            self.looking = None;
            self.reconcile_watch(cx);
            self.restart_look(cx);
        } else {
            self.connect_watch(cx);
        }
    }

    fn restart_look(&mut self, cx: &mut Context<Self>) {
        self.look(cx);
    }

    /// Opens a watch for the newest targets, and keeps the old one until the new one is open.
    fn connect_watch(&mut self, cx: &mut Context<Self>) {
        self.watch_round += 1;
        self.watch_retries = 0;
        self.watch_retry_gen += 1;
        self.reconcile_watch(cx);
    }

    /// Starts one watch open when the current targets have none, and only one at a time.
    fn reconcile_watch(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.watched.workspace.clone() else {
            self.watch_retries = 0;
            self.watch_retry_gen += 1;
            self.stop_watching();
            cx.notify();
            return;
        };
        let pictures = if self.skip_pictures {
            Vec::new()
        } else {
            select_pictures(&self.watched.folders, &self.watched.files, &self.watched.pictures)
        };
        self.opening_pictures = pictures.iter().cloned().collect();
        let mut files = self.watched.files.clone();
        files.extend(pictures);
        let paths = WatchPaths { folders: self.watched.folders.clone(), files };
        if paths.folders.is_empty() && paths.files.is_empty() {
            self.watch_retries = 0;
            self.watch_retry_gen += 1;
            self.stop_watching();
            cx.notify();
            return;
        }
        if self.is_watching && self.watch_active_round == self.watch_round {
            return;
        }
        if self.watch_opening.is_some() {
            return;
        }
        let round = self.watch_round;
        self.watch_opening = Some(round);
        let backend = self.backend.clone();
        let opening = off_thread(move || backend.watch(&workspace, &paths));
        cx.spawn(async move |files, cx| {
            let Ok(result) = opening.recv().await else {
                let _ = files.update(cx, |files, cx| files.watch_aborted(round, cx));
                return;
            };
            let _ = files.update(cx, |files, cx| files.watch_opened(round, result, cx));
        })
        .detach();
    }

    fn stop_watching(&mut self) {
        self.watch_task = None;
        self.watch_active_round = 0;
        self.is_watching = false;
        self.watched_pictures.clear();
        self.opening_pictures.clear();
        self.clear_polling();
    }

    fn clear_polling(&mut self) {
        self.poll_folders.clear();
        self.poll_files.clear();
        self.poll_due = false;
    }

    fn has_poll_targets(&self) -> bool {
        self.is_watching && (!self.poll_folders.is_empty() || !self.poll_files.is_empty())
    }

    fn watch_aborted(&mut self, round: u64, cx: &mut Context<Self>) {
        if self.watch_opening == Some(round) {
            self.watch_opening = None;
        }
        if round != self.watch_round {
            self.reconcile_watch(cx);
        } else {
            self.schedule_recovery(cx);
        }
    }

    fn watch_opened(&mut self, round: u64, result: Result<Watch, Failure>, cx: &mut Context<Self>) {
        if self.watch_opening == Some(round) {
            self.watch_opening = None;
        }
        if round != self.watch_round {
            // Drop the superseded watch; the slot is free now for the newest targets.
            drop(result);
            self.reconcile_watch(cx);
            return;
        }
        match result {
            Ok(watch) => {
                let dropped = watch.dropped.clone();
                let reader = cx.spawn(async move |files, cx| {
                    let watch = watch;
                    loop {
                        match watch.news.recv().await {
                            Ok(WatchNews::Changed(paths)) => {
                                let _ = files.update(cx, |files, cx| files.watch_news(paths, cx));
                            }
                            Ok(WatchNews::Closed) | Err(_) => {
                                let _ = files.update(cx, |files, cx| files.watch_ended(round, cx));
                                return;
                            }
                        }
                    }
                });
                self.watch_task = Some(reader);
                self.watch_active_round = round;
                self.is_watching = true;
                self.watched_pictures = self.opening_pictures.clone();
                self.poll_folders =
                    dropped.folders.into_iter().filter(|path| self.watched.folders.contains(path)).collect();
                self.poll_files =
                    dropped.files.iter().filter(|path| self.watched.files.contains(path)).cloned().collect();
                for path in &dropped.files {
                    self.watched_pictures.remove(path);
                }
                self.poll_due = false;
                self.watch_retry_gen += 1;
                let generation = self.watch_retry_gen;
                cx.spawn(async move |files, cx| {
                    cx.background_executor().timer(WATCH_STABLE).await;
                    let _ = files.update(cx, |files, _| {
                        if files.watch_retry_gen == generation && files.is_watching {
                            files.watch_retries = 0;
                        }
                    });
                })
                .detach();
                // Pictures recheck what changed while the new watch was being registered.
                self.publish_pictures(cx);
                // The watches were registered after the last look. Look once more for what changed in between.
                self.look(cx);
            }
            Err(failure) => {
                let was_watching = self.is_watching;
                let had_pictures = !self.opening_pictures.is_empty();
                self.stop_watching();
                cx.notify();
                if was_watching {
                    self.look(cx);
                }
                match failure.kind {
                    FailureKind::Conflict if had_pictures && self.watch_retries > 0 => {
                        // Other connections may hold the shared slots; pictures make this request larger.
                        self.skip_pictures = true;
                        self.reconcile_watch(cx);
                    }
                    FailureKind::Conflict | FailureKind::Pending => {
                        // Another connection may hold the slots, or the old watch may not have closed yet.
                        self.schedule_conflict(cx);
                    }
                    FailureKind::Busy if had_pictures => {
                        // Descriptor shortage: pictures may be what pushed the request past the reserve.
                        self.skip_pictures = true;
                        self.reconcile_watch(cx);
                    }
                    FailureKind::Busy => self.schedule_recovery(cx),
                    FailureKind::Unavailable | FailureKind::Timeout | FailureKind::NotFound => {
                        self.schedule_recovery(cx);
                    }
                    FailureKind::TooMany if had_pictures => {
                        self.skip_pictures = true;
                        self.reconcile_watch(cx);
                    }
                    FailureKind::Remote | FailureKind::Invalid => self.watch_retries = 0,
                    _ => self.watch_retries = 0,
                }
            }
        }
    }

    fn retry_after(&mut self, wait: Duration, cx: &mut Context<Self>) {
        self.watch_retry_gen += 1;
        let generation = self.watch_retry_gen;
        cx.spawn(async move |files, cx| {
            cx.background_executor().timer(wait).await;
            let _ = files.update(cx, |files, cx| {
                if files.watch_retry_gen == generation {
                    files.reconcile_watch(cx);
                }
            });
        })
        .detach();
    }

    fn schedule_conflict(&mut self, cx: &mut Context<Self>) {
        let attempt = self.watch_retries;
        let wait = Duration::from_millis(500u64.saturating_mul(1u64 << attempt.min(4)).min(5_000));
        self.watch_retries = attempt.saturating_add(1);
        self.retry_after(wait, cx);
    }

    fn schedule_recovery(&mut self, cx: &mut Context<Self>) {
        let attempt = self.watch_retries;
        let seconds = 1u64 << attempt.min(4);
        let wait = Duration::from_secs(seconds.min(30));
        self.watch_retries = attempt.saturating_add(1);
        self.retry_after(wait, cx);
    }

    fn watch_news(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let was_empty = self.pending_paths.is_empty();
        let is_all = paths.is_empty();
        let touches_pictures =
            is_all || self.watched.pictures.iter().any(|picture| paths.iter().any(|path| picture == path));
        if is_all {
            self.full_look = true;
        } else {
            self.pending_paths.extend(paths);
        }
        if touches_pictures {
            self.pictures_pending = true;
            self.schedule_pictures(cx);
        }
        if was_empty || is_all {
            let _ = self.wake.try_send(Wake::Event);
        }
    }

    fn schedule_pictures(&mut self, cx: &mut Context<Self>) {
        if self.pictures_timer {
            return;
        }
        self.pictures_timer = true;
        self.pictures_gen = self.pictures_gen.wrapping_add(1);
        let generation = self.pictures_gen;
        let wait = event_gap(self.last_took, self.is_window_active).min(MOST_PICTURE_NEWS);
        cx.spawn(async move |files, cx| {
            cx.background_executor().timer(wait).await;
            let _ = files.update(cx, |files, cx| {
                if files.pictures_gen == generation {
                    files.pictures_timer = false;
                    if files.pictures_pending {
                        files.publish_pictures(cx);
                    }
                }
            });
        })
        .detach();
    }

    fn publish_pictures(&mut self, cx: &mut Context<Self>) {
        self.pictures_pending = false;
        self.pictures_timer = false;
        self.pictures_gen = self.pictures_gen.wrapping_add(1);
        self.watch_serial = self.watch_serial.wrapping_add(1);
        cx.notify();
    }

    fn watch_ended(&mut self, round: u64, cx: &mut Context<Self>) {
        if round != self.watch_active_round {
            return;
        }
        self.watch_active_round = 0;
        self.is_watching = false;
        self.watched_pictures.clear();
        self.opening_pictures.clear();
        self.clear_polling();
        self.wake();
        cx.notify();
        self.schedule_recovery(cx);
    }

    fn wake(&self) {
        let _ = self.wake.try_send(Wake::Now);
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
                if self.pictures_pending {
                    self.publish_pictures(cx);
                }
                self.look(cx);
            }
        }
    }

    /// What the next look asks for: everything on a sweep, or only the paths a watch reported.
    fn next_action(&mut self) -> Action {
        let Watched { workspace, folders, files, .. } = self.watched.clone();
        let Some(workspace) = workspace.filter(|_| !folders.is_empty() || !files.is_empty()) else {
            self.pending_paths.clear();
            self.full_look = false;
            return Action::Wait;
        };
        let full = std::mem::take(&mut self.full_look);
        let pending = std::mem::take(&mut self.pending_paths);
        let poll_due = std::mem::take(&mut self.poll_due);
        let (folders, files) = if full {
            (folders, files)
        } else {
            let mut folders: Vec<_> = folders.into_iter().filter(|folder| touched_folder(folder, &pending)).collect();
            let mut files: Vec<_> = files.into_iter().filter(|file| pending.contains(file)).collect();
            if poll_due {
                for folder in &self.poll_folders {
                    if !folders.contains(folder) {
                        folders.push(folder.clone());
                    }
                }
                for file in &self.poll_files {
                    if !files.contains(file) {
                        files.push(file.clone());
                    }
                }
            }
            (folders, files)
        };
        if folders.is_empty() && files.is_empty() {
            return Action::Skip;
        }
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
        Action::Ask { round: self.round, workspace, ask, full }
    }

    /// Looks now, and again and again. A watch report wakes the loop before its time.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        self.full_look = true;
        if self.looking.is_some() {
            if !self.look_wake_pending {
                self.look_wake_pending = true;
                self.wake();
            }
            return;
        }
        self.look_wake_pending = false;
        self.looking = Some(cx.spawn(async move |files, cx| {
            let mut sweep_armed: Option<u64> = None;
            let mut poll_armed: Option<u64> = None;
            let mut busy_streak = 0usize;
            loop {
                let Ok(action) = files.update(cx, |files, _| files.next_action()) else { return };
                let started = cx.background_executor().now();
                let (full, failed, busy) = match action {
                    Action::Wait => {
                        sweep_armed = None;
                        poll_armed = None;
                        let Ok(woken) = files.read_with(cx, |files, _| files.woken.clone()) else { return };
                        match woken.recv().await {
                            Ok(Wake::Now) => {
                                let _ = files.update(cx, |files, _| {
                                    files.look_wake_pending = false;
                                    files.full_look = true;
                                });
                            }
                            Ok(Wake::Timer(_)) => {
                                let _ = files.update(cx, |files, _| files.full_look = true);
                            }
                            Ok(Wake::Event) => {}
                            Err(_) => return,
                        }
                        continue;
                    }
                    Action::Ask { round, workspace, ask, full } => {
                        let Ok(backend) = files.read_with(cx, |files, _| files.backend.clone()) else { return };
                        let (asked, request) = (ask.clone(), Request::Files { workspace: workspace.clone(), ask });
                        let reply = off_thread(move || backend.request(request)).recv().await;
                        let failed = !matches!(&reply, Ok(Ok(Reply::Files(_))));
                        let busy = matches!(&reply, Ok(Err(failure))
                            if failure.kind == FailureKind::Unavailable && failure.message == LOOK_BUSY);
                        if busy {
                            busy_streak += 1;
                        } else {
                            busy_streak = 0;
                        }
                        let show_busy = busy && busy_streak >= 2;
                        let Ok(()) = files.update(cx, |files, cx| {
                            match reply {
                                Ok(Ok(Reply::Files(answer))) => files.receive(round, &workspace, asked, answer, cx),
                                Ok(Err(failure))
                                    if failure.kind == FailureKind::Unavailable && failure.message == LOOK_BUSY =>
                                {
                                    if show_busy {
                                        files.refused(&workspace, asked, &failure.message, cx);
                                    }
                                }
                                Ok(Err(failure))
                                    if failure.kind != FailureKind::Unavailable
                                        && failure.kind != FailureKind::Conflict =>
                                {
                                    files.refused(&workspace, asked, &failure.message, cx);
                                }
                                Ok(Err(_)) => {}
                                // Everything stays as it was.
                                _ => {}
                            }
                            if failed {
                                files.pending_paths.clear();
                            }
                        }) else {
                            return;
                        };
                        (full, failed, busy)
                    }
                    Action::Skip => (false, false, false),
                };
                let elapsed = cx.background_executor().now().saturating_duration_since(started);
                let took = if busy { Duration::ZERO } else { elapsed };
                let _ = files.update(cx, |files, _| files.last_took = took);
                let full = full || failed;
                if full {
                    let Ok((wait, generation, wake)) = files.update(cx, |files, _| {
                        files.wait_round += 1;
                        let generation = files.wait_round;
                        let wait = if failed {
                            pause(took, files.is_window_active)
                        } else {
                            let wait = pause(took, files.is_window_active);
                            if files.is_watching && files.watch_active_round == files.watch_round {
                                wait.max(WATCH_SWEEP)
                            } else {
                                wait
                            }
                        };
                        (wait, generation, files.wake.clone())
                    }) else {
                        return;
                    };
                    sweep_armed = Some(generation);
                    let executor = cx.background_executor().clone();
                    let timer = executor.timer(wait);
                    let timer_wake = wake;
                    cx.background_spawn(async move {
                        timer.await;
                        let _ = timer_wake.try_send(Wake::Timer(generation));
                    })
                    .detach();
                }
                let has_poll = !failed && files.read_with(cx, |files, _| files.has_poll_targets()).unwrap_or(false);
                if !has_poll {
                    poll_armed = None;
                } else if poll_armed.is_none() {
                    let Ok((wait, generation, wake)) = files.update(cx, |files, _| {
                        files.wait_round += 1;
                        let generation = files.wait_round;
                        let wait = pause(took, files.is_window_active);
                        (wait, generation, files.wake.clone())
                    }) else {
                        return;
                    };
                    poll_armed = Some(generation);
                    let executor = cx.background_executor().clone();
                    let timer = executor.timer(wait);
                    let timer_wake = wake;
                    cx.background_spawn(async move {
                        timer.await;
                        let _ = timer_wake.try_send(Wake::Timer(generation));
                    })
                    .detach();
                }
                let mut gap_armed = None;
                if !failed {
                    let Ok((wait, generation, wake)) = files.update(cx, |files, _| {
                        files.wait_round += 1;
                        let generation = files.wait_round;
                        let wait = event_gap(took, files.is_window_active);
                        (wait, generation, files.wake.clone())
                    }) else {
                        return;
                    };
                    gap_armed = Some(generation);
                    let executor = cx.background_executor().clone();
                    let timer = executor.timer(wait);
                    let timer_wake = wake;
                    cx.background_spawn(async move {
                        timer.await;
                        let _ = timer_wake.try_send(Wake::Timer(generation));
                    })
                    .detach();
                }
                let Ok(woken) = files.read_with(cx, |files, _| files.woken.clone()) else { return };
                loop {
                    match woken.recv().await {
                        Ok(Wake::Now) => {
                            let _ = files.update(cx, |files, _| {
                                files.look_wake_pending = false;
                                files.full_look = true;
                            });
                            break;
                        }
                        Ok(Wake::Timer(round)) if Some(round) == sweep_armed => {
                            let _ = files.update(cx, |files, _| files.full_look = true);
                            sweep_armed = None;
                            break;
                        }
                        Ok(Wake::Timer(round)) if Some(round) == poll_armed => {
                            let _ = files.update(cx, |files, _| files.poll_due = true);
                            poll_armed = None;
                            break;
                        }
                        Ok(Wake::Timer(round)) if Some(round) == gap_armed => {
                            gap_armed = None;
                            let go = files
                                .update(cx, |files, _| files.full_look || !files.pending_paths.is_empty())
                                .unwrap_or(false);
                            if go {
                                break;
                            }
                            continue;
                        }
                        Ok(Wake::Timer(_)) => continue,
                        Ok(Wake::Event) => {
                            if failed {
                                continue;
                            }
                            if gap_armed.is_none() {
                                break;
                            }
                        }
                        Err(_) => return,
                    }
                }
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
