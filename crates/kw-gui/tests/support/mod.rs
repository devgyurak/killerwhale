//! Windows without a screen, for tests.

#![allow(dead_code, clippy::unwrap_used, reason = "each test file uses a part of this")]

pub mod desk;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, HeadlessAppContext};
use kw_app::api::{Failure, FailureKind, FileAsk, Reply, Request, SettingsView, State};
use kw_app::ports::WatchPaths;
use kw_core::id::{SessionId, WorkspaceId};
use kw_core::session::GridSize;
use kw_core::words::{Language, Text, Words, try_out};
use kw_gui::assets::Assets;
use kw_gui::emulator::Emulator;
use kw_gui::ghostty::Settings;
use kw_gui::link::{Attached, Backend, Keyboard, Keys, Output, Typed, Watch, WatchNews};
use kw_gui::terminal::Wire;
use kw_gui::theme::{self, Palette};
use libghostty_vt::Terminal;

pub const SIZE: GridSize = GridSize { cols: 60, rows: 12 };

/// Uses the fonts of this computer.
pub fn application() -> HeadlessAppContext {
    #[cfg(target_os = "macos")]
    let text = gpui_platform_apple::AppleTextSystem::new();
    #[cfg(not(target_os = "macos"))]
    let text = gpui_renderer_wgpu::CosmicTextSystem::new("DejaVu Sans");
    let mut cx =
        HeadlessAppContext::with_platform(Arc::new(text), Arc::new(Assets), gpui_platform::current_headless_renderer);
    // Only to look at the pictures: tests that read texts know the English ones.
    if let Ok(tag) = std::env::var("KW_GUI_LANGUAGE") {
        cx.update(|cx| kw_gui::words::of_system(&[tag], cx));
    }
    if std::env::var_os("KW_GUI_LONG").is_some() {
        lengthen();
    }
    cx
}

/// Gives every text of the window at least half as much again, and short ones twice as much: no language needs more.
pub fn lengthen() {
    let english = include_str!("../../../kw-core/locales/en.json");
    let texts = Words::read(Language::English, english).unwrap();
    let longer: HashMap<_, _> = texts.texts().iter().map(|(key, text)| (key, longer(text))).collect();
    try_out(Words::read(Language::English, &serde_json::to_string(&longer).unwrap()).unwrap());
}

fn longer(text: &Text) -> Text {
    let grown = |text: &String| {
        let more = if text.len() < 20 { text.len() } else { text.len() / 2 };
        format!("{text} {}", "l\u{f6}nger ".repeat(more.div_ceil(7)).trim_end())
    };
    match text {
        Text::Same(text) => Text::Same(grown(text)),
        Text::Counted(forms) => Text::Counted(forms.iter().map(|(form, text)| (form.clone(), grown(text))).collect()),
    }
}

/// A terminal that has shown this.
pub fn emulator(output: &str, settings: &Settings) -> Emulator {
    let blank = Terminal::new(SIZE.cols, SIZE.rows).unwrap().encode_snapshot_alloc(None).unwrap().unwrap().to_vec();
    let mut emulator = Emulator::new(&blank, SIZE, settings).unwrap();
    emulator.feed(output.as_bytes());
    emulator
}

/// Keeps what a view sends.
#[derive(Clone, Default)]
pub struct Sent {
    pub bytes: Rc<RefCell<Vec<u8>>>,
    pub sizes: Rc<RefCell<Vec<GridSize>>>,
}

impl Sent {
    pub fn text(&self) -> String {
        String::from_utf8(self.bytes.borrow().clone()).unwrap()
    }
}

impl Wire for Sent {
    fn send(&self, bytes: Vec<u8>) {
        self.bytes.borrow_mut().extend(bytes);
    }

    fn resize(&self, size: GridSize) {
        self.sizes.borrow_mut().push(size);
    }
}

/// The picture of a window. With `KW_GUI_SHOTS` it is also written into that folder, for somebody to look at.
pub fn shot(cx: &mut HeadlessAppContext, window: AnyWindowHandle, name: &str) -> image::RgbaImage {
    let picture = cx.capture_screenshot(window).unwrap();
    if let Some(folder) = std::env::var_os("KW_GUI_SHOTS") {
        let folder = std::path::Path::new(&folder);
        picture.save(folder.join(format!("{name}.png"))).unwrap();
        // Only to look at them: a test that counts requests sees more of them after a change of the colors.
        if std::env::var_os("KW_GUI_DARK").is_some() {
            cx.update_window(window, |_, window, cx| theme::paint(Palette::dark(), window, cx)).unwrap();
            // Code gets its new colors on another thread.
            let until = Instant::now() + Duration::from_millis(500);
            wait_for(cx, "the colors", |_| Instant::now() > until);
            cx.capture_screenshot(window).unwrap().save(folder.join(format!("{name}-dark.png"))).unwrap();
            cx.update_window(window, |_, window, cx| theme::paint(Palette::light(), window, cx)).unwrap();
        }
    }
    picture
}

/// What the window did with a terminal.
pub struct Opened {
    pub output: async_channel::Sender<Output>,
    pub typed: Keys,
}

type Answer = Arc<dyn Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync>;

/// What happened to a watch of the fake daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchLog {
    Opened(u64, WorkspaceId, WatchPaths),
    Closed(u64),
}

/// A watch that the fake daemon opened.
pub struct TestWatch {
    pub id: u64,
    pub workspace: WorkspaceId,
    pub paths: WatchPaths,
    pub sender: async_channel::Sender<WatchNews>,
    pub is_closed: Arc<AtomicBool>,
}

type LookKey = (WorkspaceId, Vec<std::path::PathBuf>, Vec<std::path::PathBuf>);

struct LookInFlight<'a> {
    looks: &'a Mutex<HashSet<LookKey>>,
    key: LookKey,
}

impl Drop for LookInFlight<'_> {
    fn drop(&mut self) {
        self.looks.lock().unwrap().remove(&self.key);
    }
}

/// A daemon that does what the test says.
#[derive(Default)]
pub struct FakeDaemon {
    pub states: Mutex<Option<mpsc::Receiver<State>>>,
    pub settings: Mutex<SettingsView>,
    pub requests: Mutex<Vec<Request>>,
    /// How many requests have no answer yet.
    pub open_requests: AtomicUsize,
    pub answer: Mutex<Option<Answer>>,
    /// What each terminal shows at first.
    pub screens: Mutex<HashMap<SessionId, String>>,
    pub opened: Mutex<HashMap<SessionId, Vec<Opened>>>,
    /// None: it says nothing about itself, as most tests do not care.
    pub version: Mutex<Option<String>>,
    /// How often it was started again, and whether everything in it was to end.
    pub restarts: Mutex<Vec<bool>>,
    pub refusal: Mutex<Option<Failure>>,
    /// Terminals it cannot show.
    pub broken: Mutex<Vec<SessionId>>,
    /// Whether watches open. False by default, like a daemon that does not know them.
    pub allows_watch: AtomicBool,
    /// Refuses watches with this failure while set.
    pub watch_refusal: Mutex<Option<Failure>>,
    /// Refuses watches that include this path with this failure.
    pub watch_refusal_with: Mutex<Option<(std::path::PathBuf, Failure)>>,
    /// Where the daemon keeps its files, when a test names it.
    pub home: Mutex<Option<std::path::PathBuf>>,
    /// Paths that the next watch leaves out, as the real watcher does for unsafe paths.
    pub watch_dropped: Mutex<WatchPaths>,
    /// Looks in flight, keyed by workspace and paths.
    pub looks: Mutex<HashSet<LookKey>>,
    /// Holds the next look while set, as a hung disk would.
    pub look_gate: Mutex<Option<mpsc::Receiver<()>>>,
    pub look_blocked: AtomicBool,
    /// Looks refused because another one is still running.
    pub look_conflicts: AtomicUsize,
    pub watches: Mutex<Vec<TestWatch>>,
    pub watch_log: Arc<Mutex<Vec<WatchLog>>>,
    /// Zero means no limit of open watches.
    pub watch_limit: AtomicUsize,
    /// Waits before opening the next watch while set.
    pub watch_gate: Mutex<Option<mpsc::Receiver<()>>>,
    pub watch_blocked: AtomicBool,
    pub watch_attempts: AtomicUsize,
    /// Ends the state connection after the next state, as a daemon that has gone.
    pub end_follow: AtomicBool,
    next_watch: AtomicUsize,
}

impl FakeDaemon {
    /// Also returns where the states come from. The connection ends with it.
    pub fn new() -> (Arc<Self>, mpsc::Sender<State>) {
        let (sender, states) = mpsc::channel();
        (Arc::new(Self { states: Mutex::new(Some(states)), ..Self::default() }), sender)
    }

    pub fn asked(&self, wanted: impl Fn(&Request) -> bool) -> bool {
        self.requests.lock().unwrap().iter().any(wanted)
    }

    pub fn count(&self, wanted: impl Fn(&Request) -> bool) -> usize {
        self.requests.lock().unwrap().iter().filter(|request| wanted(request)).count()
    }

    pub fn times_opened(&self, session: &str) -> usize {
        self.opened.lock().unwrap().get(&SessionId::new(session)).map_or(0, Vec::len)
    }

    /// Everything typed into the newest view of a terminal.
    pub fn typed(&self, session: &str) -> String {
        let mut opened = self.opened.lock().unwrap();
        let last = opened.get_mut(&SessionId::new(session)).unwrap().last_mut().unwrap();
        let keys = std::iter::from_fn(|| last.typed.try_next());
        let bytes = keys.filter_map(|typed| match typed {
            Typed::Bytes(bytes) => Some(bytes),
            Typed::Size(_) => None,
        });
        String::from_utf8(bytes.flatten().collect()).unwrap()
    }

    /// The sizes that the newest view of a terminal has asked for since the last call. What was typed is gone then.
    pub fn sizes(&self, session: &str) -> Vec<GridSize> {
        let mut opened = self.opened.lock().unwrap();
        let last = opened.get_mut(&SessionId::new(session)).unwrap().last_mut().unwrap();
        let keys = std::iter::from_fn(|| last.typed.try_next());
        keys.filter_map(|typed| if let Typed::Size(size) = typed { Some(size) } else { None }).collect()
    }

    pub fn print(&self, session: &str, output: Output) {
        self.opened.lock().unwrap()[&SessionId::new(session)].last().unwrap().output.send_blocking(output).unwrap();
    }

    pub fn watch_attempts(&self) -> usize {
        self.watch_attempts.load(Ordering::SeqCst)
    }

    pub fn watch_targets(&self) -> Option<WatchPaths> {
        let watches = self.watches.lock().unwrap();
        watches.iter().rev().find(|watch| !watch.is_closed.load(Ordering::SeqCst)).map(|watch| watch.paths.clone())
    }

    pub fn is_watching(&self, path: &str) -> bool {
        let path = std::path::Path::new(path);
        self.watch_targets().is_some_and(|paths| paths.files.iter().chain(&paths.folders).any(|own| own == path))
    }

    pub fn open_watches(&self) -> usize {
        self.watches.lock().unwrap().iter().filter(|watch| !watch.is_closed.load(Ordering::SeqCst)).count()
    }

    pub fn watch_log(&self) -> Vec<WatchLog> {
        self.watch_log.lock().unwrap().clone()
    }

    /// Tells the newest watch that these paths changed.
    pub fn change_watch(&self, paths: &[&str]) -> bool {
        let watches = self.watches.lock().unwrap();
        let Some(watch) = watches.iter().rev().find(|watch| !watch.is_closed.load(Ordering::SeqCst)) else {
            return false;
        };
        watch.sender.try_send(WatchNews::Changed(paths.iter().map(std::path::PathBuf::from).collect())).is_ok()
    }

    /// Ends the newest watch as a closed connection would.
    pub fn close_watch(&self) -> bool {
        let watches = self.watches.lock().unwrap();
        let Some(watch) = watches.iter().rev().find(|watch| !watch.is_closed.load(Ordering::SeqCst)) else {
            return false;
        };
        watch.sender.try_send(WatchNews::Closed).is_ok()
    }
}

impl Backend for FakeDaemon {
    fn request(&self, request: Request) -> Result<Reply, Failure> {
        self.open_requests.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(request.clone());
        let _look = match &request {
            Request::Files { workspace, ask: FileAsk::Look { folders, files } } => {
                let mut folder_paths: Vec<_> = folders.iter().map(|seen| seen.path.clone()).collect();
                folder_paths.sort();
                folder_paths.dedup();
                let mut file_paths: Vec<_> = files.iter().map(|seen| seen.path.clone()).collect();
                file_paths.sort();
                file_paths.dedup();
                let key = (workspace.clone(), folder_paths, file_paths);
                let mut looks = self.looks.lock().unwrap();
                if !looks.insert(key.clone()) {
                    self.look_conflicts.fetch_add(1, Ordering::SeqCst);
                    self.open_requests.fetch_sub(1, Ordering::SeqCst);
                    return Err(Failure::new(FailureKind::Unavailable, kw_app::api::LOOK_BUSY));
                }
                drop(looks);
                Some(LookInFlight { looks: &self.looks, key })
            }
            _ => None,
        };
        let gate = match &request {
            Request::Files { ask: FileAsk::Look { .. }, .. } => self.look_gate.lock().unwrap().take(),
            _ => None,
        };
        if let Some(gate) = gate {
            self.look_blocked.store(true, Ordering::SeqCst);
            let _ = gate.recv();
            self.look_blocked.store(false, Ordering::SeqCst);
        }
        // One that takes its time must not keep the others waiting.
        let answer = self.answer.lock().unwrap().clone();
        let answer = answer.and_then(|answer| answer(&request));
        self.open_requests.fetch_sub(1, Ordering::SeqCst);
        answer.unwrap_or_else(|| match request {
            Request::Ui => Ok(Reply::Ui(Box::default())),
            Request::ChangeSettings { from, to } => {
                let mut view = self.settings.lock().unwrap();
                view.settings = view.settings.with_changes(&from, &to);
                view.revision += 1;
                Ok(Reply::Settings(Box::new(view.clone())))
            }
            _ => Ok(Reply::Done),
        })
    }

    fn follow(&self, _: bool, each: &mut dyn FnMut(State) -> bool) -> Failure {
        let Some(states) = self.states.lock().unwrap().take() else {
            return Failure::new(FailureKind::Unavailable, "the daemon is not running");
        };
        while let Ok(mut state) = states.recv() {
            // Most tests are not about them, and do not have to repeat them.
            let mut own = self.settings.lock().unwrap();
            if state.settings != SettingsView::default() {
                let revision = own.revision + 1;
                *own = SettingsView { revision, ..std::mem::take(&mut state.settings) };
            }
            state.settings = own.clone();
            drop(own);
            if !each(state) {
                break;
            }
            if self.end_follow.swap(false, Ordering::SeqCst) {
                *self.states.lock().unwrap() = Some(states);
                break;
            }
        }
        Failure::new(FailureKind::Unavailable, "the daemon is not running")
    }

    fn daemon_version(&self) -> Option<String> {
        self.version.lock().unwrap().clone()
    }

    fn home(&self) -> Option<std::path::PathBuf> {
        self.home.lock().unwrap().clone()
    }

    fn restart_daemon(&self, ends_all: bool) -> Result<(), Failure> {
        self.restarts.lock().unwrap().push(ends_all);
        self.refusal.lock().unwrap().clone().map_or(Ok(()), Err)
    }

    fn watch(&self, workspace: &WorkspaceId, paths: &WatchPaths) -> Result<Watch, Failure> {
        self.watch_attempts.fetch_add(1, Ordering::SeqCst);
        if !self.allows_watch.load(Ordering::SeqCst) {
            return Err(Failure::new(FailureKind::Invalid, "the running daemon does not know this"));
        }
        if let Some(failure) = self.watch_refusal.lock().unwrap().clone() {
            return Err(failure);
        }
        let refusal = self.watch_refusal_with.lock().unwrap().clone();
        if let Some((path, failure)) = refusal
            && paths.files.contains(&path)
        {
            return Err(failure);
        }
        let limit = self.watch_limit.load(Ordering::SeqCst);
        if limit > 0 && self.open_watches() >= limit {
            return Err(Failure::new(FailureKind::Conflict, "other watches hold the slots"));
        }
        let gate = self.watch_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            self.watch_blocked.store(true, Ordering::SeqCst);
            let _ = gate.recv();
            self.watch_blocked.store(false, Ordering::SeqCst);
        }
        let configured = self.watch_dropped.lock().unwrap().clone();
        let dropped = WatchPaths {
            folders: paths.folders.iter().filter(|path| configured.folders.contains(path)).cloned().collect(),
            files: paths.files.iter().filter(|path| configured.files.contains(path)).cloned().collect(),
        };
        let accepted = WatchPaths {
            folders: paths.folders.iter().filter(|path| !dropped.folders.contains(path)).cloned().collect(),
            files: paths.files.iter().filter(|path| !dropped.files.contains(path)).cloned().collect(),
        };
        let id = self.next_watch.fetch_add(1, Ordering::SeqCst) as u64 + 1;
        let (sender, news) = async_channel::bounded(16);
        let is_closed = Arc::new(AtomicBool::new(false));
        self.watch_log.lock().unwrap().push(WatchLog::Opened(id, workspace.clone(), accepted.clone()));
        self.watches.lock().unwrap().push(TestWatch {
            id,
            workspace: workspace.clone(),
            paths: accepted,
            sender,
            is_closed: is_closed.clone(),
        });
        let log = self.watch_log.clone();
        Ok(Watch::new(news, move || {
            is_closed.store(true, Ordering::SeqCst);
            log.lock().unwrap().push(WatchLog::Closed(id));
        })
        .with_dropped(dropped))
    }

    fn attach(&self, session: &SessionId, _: Option<GridSize>) -> Result<Attached, Failure> {
        if self.broken.lock().unwrap().contains(session) {
            return Err(Failure::new(FailureKind::Unavailable, "it cannot be shown"));
        }
        let mut terminal = Terminal::new(SIZE.cols, SIZE.rows).unwrap();
        let screen = self.screens.lock().unwrap().get(session).cloned().unwrap_or_default();
        terminal.vt_write(screen.as_bytes());
        let snapshot = terminal.encode_snapshot_alloc(None).unwrap().unwrap().to_vec();
        let (output, shown) = async_channel::unbounded();
        let (keyboard, typed) = Keyboard::new();
        self.opened.lock().unwrap().entry(session.clone()).or_default().push(Opened { output, typed });
        Ok(Attached { size: SIZE, snapshot, output: shown, keyboard })
    }
}

/// Other threads do a part of the work, so a test waits for what it expects and not for a time.
pub fn wait_for(cx: &mut HeadlessAppContext, what: &str, mut is_there: impl FnMut(&mut HeadlessAppContext) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        cx.run_until_parked();
        if is_there(cx) {
            return;
        }
        assert!(Instant::now() < until, "waited in vain: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}
