//! What the window knows: the state of the daemon, and how the window looks.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{App, AppContext, Context, EventEmitter, Subscription, Task};
use kw_app::api::{Failure, FailureKind, Reply, Request, State};
use kw_core::agent::{Activity, Agent, Outcome, cut_off_in};
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, SessionId, WorkspaceId};
use kw_core::layout::Layout;
use kw_core::project::{Millis, Project, Workspace};
use kw_core::session::Session;
use kw_core::ui::Ui;

use crate::link::{Shared, off_thread};

/// Agents show what they did in this time.
pub const HISTORY: Millis = 30 * 60 * 1000;
/// Changes of one agent that are kept. One that changes all the time would fill the memory.
const MOST_CHANGES: usize = 500;
const SAVE_AFTER: Duration = Duration::from_millis(500);
/// How long the end of the application waits for the daemon to take the last changes.
const LAST_SAVE: Duration = Duration::from_millis(300);
const TRY_AGAIN: Duration = Duration::from_secs(1);

pub fn now() -> Millis {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |at| u64::try_from(at.as_millis()).unwrap_or(0))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    /// Nothing is known yet.
    Opening,
    Live,
    Lost(String),
}

enum Update {
    State(Box<State>),
    Lost(Failure),
}

/// Something went wrong that the user asked for.
pub struct Trouble(pub Failure);

pub struct Store {
    backend: Shared,
    pub state: State,
    pub connection: Connection,
    pub ui: Ui,
    /// The stored look has arrived. Before that it must not be overwritten.
    is_ready: bool,
    is_loading: bool,
    history: HashMap<AgentId, VecDeque<(Millis, NodeState)>>,
    may_start: Arc<AtomicBool>,
    saving: Option<Task<()>>,
    is_unsaved: bool,
    saver: mpsc::Sender<Look>,
    _release: Subscription,
    _following: Task<()>,
}

impl EventEmitter<Trouble> for Store {}

/// How the window looks, on its way to the daemon.
struct Look {
    ui: Box<Ui>,
    done: mpsc::Sender<()>,
}

/// One after the other, so an older look never replaces a newer one. Of those that came in the meantime only the newest is
/// sent.
fn save_looks(backend: Shared) -> mpsc::Sender<Look> {
    let (saver, looks) = mpsc::channel::<Look>();
    std::thread::spawn(move || {
        while let Ok(first) = looks.recv() {
            let newest = looks.try_iter().last().unwrap_or(first);
            // The next change saves it again.
            drop(backend.request(Request::SaveUi { ui: newest.ui }));
            // Nobody waits for it, unless the application ends.
            let _ = newest.done.send(());
        }
    });
    saver
}

/// Projects that stand together. Those without a name come first.
pub struct Shelf<'a> {
    pub name: Option<&'a str>,
    pub is_open: bool,
    pub projects: Vec<&'a Project>,
}

/// What an agent does, as a mark shows it.
pub fn state_of(agent: &Agent) -> NodeState {
    match agent.status.activity {
        _ if !agent.is_alive() => NodeState::Stopped,
        Activity::Unknown => NodeState::Unknown,
        Activity::Working => NodeState::Working,
        Activity::NeedsYou(_) => NodeState::NeedsYou,
        Activity::Done(Outcome::Failed) => NodeState::Failed,
        // What the user has seen is not news any more.
        Activity::Done(Outcome::Completed) if agent.status.is_unseen() => NodeState::Done,
        Activity::Done(Outcome::Interrupted) => NodeState::Stopped,
        Activity::Idle | Activity::Done(Outcome::Completed) => NodeState::Idle,
    }
}

impl Store {
    pub fn new(backend: Shared, cx: &mut Context<Self>) -> Self {
        // Only the newest state matters, so a slow window never falls behind.
        let newest = Arc::new(Mutex::new(None));
        let (wake, woken) = async_channel::bounded(1);
        let may_start = Arc::new(AtomicBool::new(true));
        let (slot, following, start) = (newest.clone(), backend.clone(), may_start.clone());
        std::thread::spawn(move || {
            let tell = |update| {
                *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(update);
                !matches!(wake.try_send(()), Err(async_channel::TrySendError::Closed(())))
            };
            loop {
                // It is started once. Somebody who stops it later does not want it back at once.
                let may_start = start.swap(false, Ordering::SeqCst);
                let why = following.follow(may_start, &mut |state| tell(Update::State(Box::new(state))));
                if !tell(Update::Lost(why)) {
                    return;
                }
                std::thread::sleep(TRY_AGAIN);
            }
        });
        let saver = save_looks(backend.clone());
        let following = cx.spawn(async move |store, cx| {
            while woken.recv().await.is_ok() {
                let update = newest.lock().unwrap_or_else(PoisonError::into_inner).take();
                let Some(update) = update else { continue };
                if store.update(cx, |store, cx| store.receive(update, cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            backend,
            state: State::default(),
            connection: Connection::Opening,
            ui: Ui::default(),
            is_ready: false,
            is_loading: false,
            history: HashMap::new(),
            may_start,
            saving: None,
            is_unsaved: false,
            saver,
            _release: cx.on_release(|store, _| store.save_now()),
            _following: following,
        }
    }

    pub fn backend(&self) -> &Shared {
        &self.backend
    }

    pub fn is_ready(&self) -> bool {
        self.is_ready
    }

    /// The user wants a daemon that was stopped back.
    pub fn start_daemon(&self) {
        self.may_start.store(true, Ordering::SeqCst);
    }

    fn receive(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::State(state) => {
                self.state = *state;
                self.connection = Connection::Live;
                self.remember();
                if self.is_ready {
                    self.arrange();
                } else {
                    self.load(cx);
                }
            }
            Update::Lost(why) => self.connection = Connection::Lost(why.message),
        }
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_loading, true) {
            return;
        }
        let reply = self.request(Request::Ui, cx);
        cx.spawn(async move |store, cx| {
            let reply = reply.await;
            // An error means that the window is gone.
            if store.update(cx, |store, cx| store.loaded(reply, cx)).unwrap_or(true) {
                return;
            }
            cx.background_executor().timer(TRY_AGAIN).await;
            let _ = store.update(cx, |store, cx| {
                store.is_loading = false;
                // Otherwise the next state asks for it.
                if store.connection == Connection::Live {
                    store.load(cx);
                }
            });
        })
        .detach();
    }

    /// Without the stored look nothing is shown and nothing is stored, or an empty one would replace it.
    fn loaded(&mut self, reply: Result<Reply, Failure>, cx: &mut Context<Self>) -> bool {
        match reply {
            Ok(Reply::Ui(ui)) => {
                self.ui = *ui;
                self.is_ready = true;
                self.arrange();
                cx.notify();
            }
            Ok(_) => cx.emit(Trouble(Failure::new(FailureKind::Unavailable, "the daemon speaks another language"))),
            Err(failure) => cx.emit(Trouble(failure)),
        }
        self.is_ready
    }

    fn remember(&mut self) {
        let now = now();
        for agent in &self.state.agents {
            let changes = self.history.entry(agent.id.clone()).or_default();
            let state = state_of(agent);
            if changes.back().is_none_or(|(_, last)| *last != state) {
                changes.push_back((if changes.is_empty() { agent.status.since } else { now }, state));
            }
            // The one that was true at the beginning of the time shown stays.
            while changes.len() > MOST_CHANGES || changes.get(1).is_some_and(|(at, _)| at + HISTORY < now) {
                changes.pop_front();
            }
        }
        let known: BTreeSet<_> = self.state.agents.iter().map(|agent| agent.id.clone()).collect();
        self.history.retain(|id, _| known.contains(id));
    }

    /// Changes of an agent, oldest first.
    pub fn history(&self, agent: &AgentId) -> impl Iterator<Item = (Millis, NodeState)> {
        self.history.get(agent).into_iter().flatten().copied()
    }

    /// Fits the tabs and the selection to what there is.
    fn arrange(&mut self) {
        let archived = self.state.archives.iter().map(|archive| archive.workspace.id.clone());
        let known: BTreeSet<_> = self.state.workspaces.iter().map(|w| w.id.clone()).chain(archived).collect();
        self.ui.keep(&known);
        let is_there = |id: &WorkspaceId| self.state.workspaces.iter().any(|w| w.id == *id);
        if !self.ui.selected.as_ref().is_some_and(is_there) {
            self.ui.selected = self.state.workspaces.first().map(|w| w.id.clone());
        }
        for id in self.state.workspaces.iter().map(|w| w.id.clone()).collect::<Vec<_>>() {
            let terminals = self.terminals(&id);
            if !terminals.is_empty() || self.ui.layouts.contains_key(&id) {
                self.ui.layout(&id, &terminals);
            }
        }
    }

    fn terminals(&self, workspace: &WorkspaceId) -> Vec<SessionId> {
        let own = self.state.sessions.iter().filter(|session| session.workspace.as_ref() == Some(workspace));
        own.map(|session| session.id.clone()).collect()
    }

    pub fn selected(&self) -> Option<&Workspace> {
        let id = self.ui.selected.as_ref()?;
        self.state.workspaces.iter().find(|w| w.id == *id)
    }

    pub fn select(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        self.ui.selected = Some(workspace.clone());
        self.save(cx);
    }

    /// Tabs of the selected workspace.
    pub fn layout(&self) -> Option<&Layout> {
        self.ui.layouts.get(self.ui.selected.as_ref()?)
    }

    pub fn change_layout(&mut self, change: impl FnOnce(&mut Layout), cx: &mut Context<Self>) {
        let Some(workspace) = self.ui.selected.clone() else { return };
        change(self.ui.layouts.entry(workspace).or_default());
        self.save(cx);
    }

    /// Stores how the window looks, once it has been left alone for a moment.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if !self.is_ready {
            return;
        }
        self.is_unsaved = true;
        self.saving = Some(cx.spawn(async move |store, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            let _ = store.update(cx, |store, _| {
                drop(store.send_ui());
            });
        }));
    }

    fn send_ui(&mut self) -> mpsc::Receiver<()> {
        self.is_unsaved = false;
        let (done, is_done) = mpsc::channel();
        // The thread lives as long as the sender.
        let _ = self.saver.send(Look { ui: Box::new(self.ui.clone()), done });
        is_done
    }

    /// Stores what has not been stored yet, before the application ends.
    pub fn save_now(&mut self) {
        if self.is_ready && self.is_unsaved {
            // The application ends in any case.
            let _ = self.send_ui().recv_timeout(LAST_SAVE);
        }
    }

    /// Asks for something and tells the user when it fails.
    pub fn ask(&self, request: Request, cx: &mut Context<Self>) {
        self.ask_then(request, cx, |_, _, _| {});
    }

    /// Asks the daemon. Whoever asks deals with a failure.
    pub fn request(&self, request: Request, cx: &App) -> Task<Result<Reply, Failure>> {
        let backend = self.backend.clone();
        let reply = off_thread(move || backend.request(request));
        cx.background_spawn(async move {
            let gone = || Err(Failure::new(FailureKind::Unavailable, "the request was cut off"));
            reply.recv().await.unwrap_or_else(|_| gone())
        })
    }

    pub fn ask_then(
        &self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static,
    ) {
        let reply = self.request(request, cx);
        cx.spawn(async move |store, cx| {
            let reply = reply.await;
            store.update(cx, |store, cx| match reply {
                Ok(reply) => then(store, reply, cx),
                Err(failure) => cx.emit(Trouble(failure)),
            })
        })
        .detach();
    }

    /// Was this terminal cut off, and can it go on without running a command of the user again? An agent can when it has
    /// told which conversation it had; otherwise a new one would start. Without an agent, a shell can.
    pub fn can_go_on(&self, session: &Session) -> bool {
        let agent = cut_off_in(&self.state.agents, &session.id);
        session.is_cut_off() && agent.map_or(session.command.is_empty(), |agent| agent.conversation.is_some())
    }

    /// The projects as the sidebar shows them.
    pub fn shelves(&self) -> Vec<Shelf<'_>> {
        let names: BTreeSet<_> = self.state.projects.iter().map(|project| project.group.as_deref()).collect();
        let shelf = |name: Option<&'_ str>| Shelf {
            is_open: name.is_none_or(|name| !self.ui.collapsed_groups.contains(name)),
            projects: self.state.projects.iter().filter(|project| project.group.as_deref() == name).collect(),
            name: self.state.projects.iter().find_map(|p| p.group.as_deref().filter(|own| Some(*own) == name)),
        };
        let mut shelves: Vec<_> = names.into_iter().map(shelf).collect();
        shelves.sort_by_key(|shelf| shelf.name.map(str::to_lowercase));
        shelves
    }

    /// What the user has called a terminal.
    pub fn given_name(&self, session: Option<&SessionId>) -> Option<String> {
        let session = self.state.sessions.iter().find(|known| Some(&known.id) == session)?;
        session.name.clone().filter(|name| !name.is_empty())
    }

    /// Living agents of a workspace, oldest first.
    pub fn agents_in(&self, workspace: &WorkspaceId) -> impl Iterator<Item = &Agent> {
        self.state.agents.iter().filter(move |agent| agent.is_alive() && agent.workspace.as_ref() == Some(workspace))
    }

    /// The agent that has waited longest for the user, after the one that is shown now.
    pub fn next_waiting(&self, shown: Option<&SessionId>) -> Option<&Agent> {
        let mut waiting: Vec<_> =
            self.state.agents.iter().filter(|agent| agent.wants_attention() && agent.session.is_some()).collect();
        // Questions stop somebody's work. Finished work only waits to be read.
        waiting.sort_by_key(|agent| (!matches!(agent.status.activity, Activity::NeedsYou(_)), agent.status.since));
        let at = waiting.iter().position(|agent| agent.session.as_ref() == shown).map_or(0, |at| at + 1);
        waiting.get(at).or(waiting.first()).copied()
    }
}
