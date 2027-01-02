//! What the window knows: the state of the daemon, and how the window looks.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{App, AppContext, Context, EventEmitter, Subscription, Task};
use kw_app::api::{Failure, FailureKind, Reply, Request, SettingsView, State};
use kw_core::absence::{Event, LookedAt, Subject};
use kw_core::agent::{Activity, Agent, AgentKind, Outcome, cut_off_in};
use kw_core::attendance::{Attendance, Entry, Reminder};
use kw_core::closed::ClosedTabs;
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, ProjectId, SessionId, WorkspaceId};
use kw_core::layout::{Border, Layout};
use kw_core::limits::Limits;
use kw_core::notes::{Note, describe};
use kw_core::order::{Place, put_at};
use kw_core::project::{Millis, Project, Workspace};
use kw_core::session::Session;
use kw_core::settings::Settings;
use kw_core::ui::{StartsWith, TestsQuestion, Ui};

use crate::link::{Shared, off_thread};
use crate::news::Told;

/// Agents show what they did in this time.
pub const HISTORY: Millis = 30 * 60 * 1000;
/// Changes of one agent that are kept. One that changes all the time would fill the memory.
const MOST_CHANGES: usize = 500;
const SAVE_AFTER: Duration = Duration::from_millis(500);
/// Whoever never pauses would otherwise lose everything since the last pause when the window crashes.
pub const LONGEST_UNSAVED: Duration = Duration::from_secs(3);
/// How long the end of the application waits for the daemon to take the last changes.
const LAST_SAVE: Duration = Duration::from_millis(300);
/// The same while the window can still ask the user what to do.
const LAST_QUESTION: Duration = Duration::from_secs(2);
const TRY_AGAIN: Duration = Duration::from_secs(1);
/// How long a folder that had no repository root is looked up again.
const ROOT_AGAIN: Duration = Duration::from_secs(30);

pub fn now() -> Millis {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |at| u64::try_from(at.as_millis()).unwrap_or(0))
}

/// Which of the notes of a workspace one is, while notes with the same words can stand beside each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NoteId(u64);

/// A note taken for one send or agent launch, with the version that was taken.
#[derive(Debug, Clone)]
pub struct HeldNote {
    id: NoteId,
    revision: u64,
    note: Note,
}

impl HeldNote {
    pub fn note(&self) -> &Note {
        &self.note
    }
}

/// Notes that one send or agent launch has taken, so nothing else sends them meanwhile.
#[derive(Debug, Clone)]
pub struct HeldNotes {
    workspace: WorkspaceId,
    notes: Vec<HeldNote>,
}

impl HeldNotes {
    pub fn notes(&self) -> impl Iterator<Item = &Note> {
        self.notes.iter().map(|held| &held.note)
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }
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

struct PendingSeen {
    revision: u64,
    seen: LookedAt,
}

/// What the background connection has ready for the window. A loss stays before a later state, so a restart is never
/// missed while the window was busy.
#[derive(Default)]
struct Inbox {
    state: Option<Box<State>>,
    lost: Option<Failure>,
}

fn absorb(inbox: &mut Inbox, update: Update) {
    match update {
        Update::State(state) => inbox.state = Some(state),
        Update::Lost(why) => {
            inbox.lost = Some(why);
            inbox.state = None;
        }
    }
}

/// Something went wrong that the user asked for.
pub struct Trouble(pub Failure);

pub struct Store {
    backend: Shared,
    pub state: State,
    pub connection: Connection,
    pub ui: Ui,
    /// An id for every note, in the same order as its workspace's notes.
    note_ids: HashMap<WorkspaceId, Vec<NoteId>>,
    next_note_id: u64,
    /// How often the words or lines of a note have changed, by its identity.
    note_revisions: HashMap<NoteId, u64>,
    /// Notes on their way to an agent, with the version that left, so no other view sends them again.
    sending_notes: HashMap<WorkspaceId, Vec<(NoteId, u64)>>,
    /// New agents still receiving their launch notes, by workspace.
    start_deliveries: HashMap<SessionId, HeldNotes>,
    /// How often all of them were taken back. An agent that was being started before has no terminal in the list yet.
    starts_taken_back: u64,
    /// Why the last note could not be sent, and what was typed without being submitted.
    note_errors: HashMap<WorkspaceId, String>,
    /// Review drafts held for staged-row or body verification, by workspace and review token.
    held_reviews: HashMap<WorkspaceId, HashSet<u64>>,
    /// What the user has chosen, also what the daemon has not heard yet.
    pub settings: Settings,
    /// The settings the daemon has told, or taken from us.
    pub(crate) settled: Settings,
    settings_revision: u64,
    /// The change of settings that the daemon has not answered yet, from and to.
    pub(crate) sent_settings: Option<(Settings, Settings)>,
    /// The stored look has arrived. Before that it must not be overwritten.
    is_ready: bool,
    is_loading: bool,
    history: HashMap<AgentId, VecDeque<(Millis, NodeState)>>,
    /// Repository roots of folders outside every workspace, looked up off the window thread.
    repo_roots: HashMap<PathBuf, (Option<PathBuf>, Instant)>,
    repo_pending: HashSet<PathBuf>,
    may_start: Arc<AtomicBool>,
    saving: Option<Task<()>>,
    /// Counts the changes of the look.
    revision: u64,
    /// The newest change that the daemon has said to have.
    kept: Arc<AtomicU64>,
    /// Since when a change waits to be sent.
    waits_since: Option<Instant>,
    saver: mpsc::Sender<Look>,
    pub(crate) closed: ClosedTabs,
    pub(crate) told: Told,
    pub(crate) attendance: Attendance,
    /// Counts selections, layouts, and other views, so that an answer for an older one can be ignored.
    pub(crate) view_turn: u64,
    /// The reminder of a window that closed while the application stayed in the menu bar.
    pub(crate) closed_reminder: Option<Reminder>,
    /// Counts losses of the daemon, so an answer from an older one is not taken for the new one.
    pub(crate) connection_epoch: u64,
    /// Worktrees whose saved look is on its way before the daemon is told that they were seen.
    pending_seen: HashMap<WorkspaceId, PendingSeen>,
    /// Handled walk steps the daemon has not accepted as seen yet.
    pending_handled: Vec<Event>,
    /// Whether the task sending pending handled steps is running.
    handling_handled: bool,
    /// A closed window returned with nothing left, but news may still arrive for its first state.
    pub(crate) closed_idle_return: bool,
    /// The window was loaded before it ever came to the front, so its first front preserves a saved put-off list or walk.
    pub(crate) awaiting_front: bool,
    /// The user wants to start a daemon of this version later.
    pub(crate) put_off: Option<String>,
    /// The last answer to a question about new versions that the user asked for, with the try it belongs to.
    pub(crate) version_check: Option<(Millis, crate::versions::Check)>,
    /// A question to GitHub is underway, automatic or asked by hand.
    pub(crate) version_asking: bool,
    /// The question underway was asked by hand, or the user asked to see its answer.
    pub(crate) version_manual: bool,
    /// The user asked for a check before the stored look was loaded; it starts as soon as it is there.
    pub(crate) version_pending: bool,
    /// A check failed and waits for its backoff before the next automatic one.
    pub(crate) version_retrying: bool,
    /// How long the next retry waits, and when it is due.
    pub(crate) version_pause: Duration,
    pub(crate) version_retry_at: Option<Instant>,
    /// Whether the automatic loop has still to evaluate its question at a start.
    pub(crate) version_start: bool,
    /// Which press of the check button is waiting for the stored look.
    pub(crate) version_wait: u64,
    /// The task that redraws the limit countdown, replaced by a newer one.
    pub(crate) version_refresh: Option<Task<()>>,
    _release: Subscription,
    _following: Task<()>,
}

impl EventEmitter<Trouble> for Store {}

/// How the window looks, on its way to the daemon.
struct Look {
    ui: Box<Ui>,
    revision: u64,
    done: mpsc::Sender<Result<(), Failure>>,
}

/// One after the other, so an older look never replaces a newer one. Of those that came in the meantime only the newest is
/// sent.
fn save_looks(backend: Shared, kept: Arc<AtomicU64>) -> mpsc::Sender<Look> {
    let (saver, looks) = mpsc::channel::<Look>();
    std::thread::spawn(move || {
        while let Ok(first) = looks.recv() {
            let mut pending = vec![first];
            pending.extend(looks.try_iter());
            let Some(last) = pending.pop() else { continue };
            let Look { ui, revision, done } = last;
            let mut dones: Vec<_> = pending.into_iter().map(|look| look.done).collect();
            dones.push(done);
            let outcome = backend.request(Request::SaveUi { ui }).map(|_| ());
            if outcome.is_ok() {
                kept.store(revision, Ordering::SeqCst);
            }
            for done in dones {
                // Nobody waits for it, unless the application ends.
                let _ = done.send(outcome.clone());
            }
        }
    });
    saver
}

/// How long to wait for the end of a row of changes. `since` is when the first of them came.
pub fn moment(since: &mut Option<Instant>, pause: Duration, cx: &App) -> Duration {
    let now = cx.background_executor().now();
    let waited = now.saturating_duration_since(*since.get_or_insert(now));
    pause.min(LONGEST_UNSAVED.saturating_sub(waited))
}

/// Projects that stand together: those of a group, or without a name those of none between two groups.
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
        Activity::Background => NodeState::Background,
        Activity::NeedsYou(_) => NodeState::NeedsYou,
        Activity::Done(Outcome::Failed) => NodeState::Failed,
        // What the user has seen is not news any more.
        Activity::Done(Outcome::Completed) if agent.status.is_unseen() => NodeState::Done,
        Activity::Done(Outcome::Interrupted) => NodeState::Stopped,
        Activity::Idle | Activity::Done(Outcome::Completed) => NodeState::Idle,
    }
}

/// The folder in `path` that is `root`. A shell writes its folder as the user has typed it, so it may lead there through a
/// link or in other letters. Then the name tells.
fn top_folder<'a>(path: &'a Path, root: &'a Path) -> Option<&'a Path> {
    if path.starts_with(root) {
        return Some(root);
    }
    let name = root.file_name()?.to_string_lossy().to_lowercase();
    let has_name = |folder: &&Path| folder.file_name().is_some_and(|own| own.to_string_lossy().to_lowercase() == name);
    // A folder further in can have the same name.
    path.ancestors().filter(has_name).last()
}

impl Store {
    pub fn new(backend: Shared, cx: &mut Context<Self>) -> Self {
        // Only the newest state matters, so a slow window never falls behind. A loss stays before any later state.
        let newest = Arc::new(Mutex::new(Inbox::default()));
        let (wake, woken) = async_channel::bounded(1);
        let may_start = Arc::new(AtomicBool::new(true));
        let (slot, following, start) = (newest.clone(), backend.clone(), may_start.clone());
        std::thread::spawn(move || {
            let tell = |update| {
                let mut inbox = slot.lock().unwrap_or_else(PoisonError::into_inner);
                absorb(&mut inbox, update);
                drop(inbox);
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
        let kept = Arc::new(AtomicU64::new(0));
        let saver = save_looks(backend.clone(), kept.clone());
        let following = cx.spawn(async move |store, cx| {
            while woken.recv().await.is_ok() {
                let (lost, state) = {
                    let mut inbox = newest.lock().unwrap_or_else(PoisonError::into_inner);
                    (inbox.lost.take(), inbox.state.take())
                };
                if let Some(why) = lost
                    && store.update(cx, |store, cx| store.receive(Update::Lost(why), cx)).is_err()
                {
                    return;
                }
                if let Some(state) = state
                    && store.update(cx, |store, cx| store.receive(Update::State(state), cx)).is_err()
                {
                    return;
                }
            }
        });
        Self {
            backend,
            state: State::default(),
            connection: Connection::Opening,
            ui: Ui::default(),
            note_ids: HashMap::new(),
            next_note_id: 1,
            note_revisions: HashMap::new(),
            sending_notes: HashMap::new(),
            start_deliveries: HashMap::new(),
            starts_taken_back: 0,
            note_errors: HashMap::new(),
            held_reviews: HashMap::new(),
            settings: Settings::default(),
            settled: Settings::default(),
            settings_revision: 0,
            sent_settings: None,
            is_ready: false,
            is_loading: false,
            history: HashMap::new(),
            repo_roots: HashMap::new(),
            repo_pending: HashSet::new(),
            may_start,
            saving: None,
            revision: 0,
            kept,
            waits_since: None,
            saver,
            closed: ClosedTabs::default(),
            told: Told::default(),
            attendance: Attendance::default(),
            view_turn: 0,
            closed_reminder: None,
            connection_epoch: 0,
            pending_seen: HashMap::new(),
            pending_handled: Vec::new(),
            handling_handled: false,
            closed_idle_return: false,
            awaiting_front: false,
            put_off: None,
            version_check: None,
            version_asking: false,
            version_manual: false,
            version_pending: false,
            version_retrying: false,
            version_pause: crate::versions::LOOK,
            version_retry_at: None,
            version_start: true,
            version_wait: 0,
            version_refresh: None,
            _release: cx.on_release(|store, _| {
                store.save_now();
            }),
            _following: following,
        }
    }

    pub fn backend(&self) -> &Shared {
        &self.backend
    }

    /// Where the daemon keeps its files.
    pub(crate) fn home(&self) -> Option<PathBuf> {
        self.backend.home()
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
                let known = std::mem::take(&mut self.state.settings);
                let projects = std::mem::take(&mut self.state.projects);
                self.state = *state;
                // The window shows what runs in it. The daemon knows also the others, for example before it removes a worktree.
                self.state.agents.retain(|agent| agent.session.is_some());
                self.remember_repo_roots(cx);
                let was_live = self.connection == Connection::Live;
                self.connection = Connection::Live;
                let skip_on_screen = self.attendance.going().is_some_and(|going| going.is_finished());
                let selected = self.ui.selected.clone();
                let there: Vec<_> = self
                    .state
                    .news
                    .events
                    .iter()
                    .filter(|event| self.state.workspaces.iter().any(|workspace| workspace.id == event.workspace))
                    .filter(|event| {
                        !(skip_on_screen
                            && selected.as_ref() == Some(&event.workspace)
                            && matches!(event.subject, Subject::Agent(_) | Subject::Decision(_)))
                    })
                    .cloned()
                    .collect();
                if self.attendance.keep_walk(&there) {
                    self.save(cx);
                }
                let view = std::mem::replace(&mut self.state.settings, known);
                self.settle(view, cx);
                crate::words::follow(self.settings.language, cx);
                self.remember();
                if self.is_ready && self.settle_missing_put_off() {
                    self.save(cx);
                }
                if self.is_ready
                    && self.closed_idle_return
                    && self.attendance.show_return_card(&self.state.news.events, &self.state.news.open_pulls, now())
                {
                    self.closed_idle_return = false;
                    self.save(cx);
                }
                if self.is_ready {
                    let resolve = {
                        let events = &self.state.news.events;
                        let agents = &self.state.agents;
                        let decisions = &self.state.teams.decisions;
                        self.attendance.resolve_answered_pulls_with(events, self.state.revision, agents, decisions)
                    };
                    if resolve {
                        self.save(cx);
                    }
                    let review = {
                        let events = &self.state.news.events;
                        let agents = &self.state.agents;
                        let decisions = &self.state.teams.decisions;
                        self.attendance.review_put_off_with(events, agents, decisions)
                    };
                    if review {
                        self.save(cx);
                    }
                    let dropped = {
                        let events = &self.state.news.events;
                        let agents = &self.state.agents;
                        let decisions = &self.state.teams.decisions;
                        self.attendance.drop_answered_questions_with(events, agents, decisions)
                    };
                    if dropped {
                        self.save(cx);
                    }
                }
                self.tell_news(cx);
                if self.is_ready {
                    if !was_live {
                        self.confirm_handled(cx);
                    }
                    self.tell_late_news(cx);
                    self.arrange(&projects, cx);
                } else {
                    self.load(cx);
                }
            }
            Update::Lost(why) => {
                self.connection = Connection::Lost(why.message);
                self.connection_epoch = self.connection_epoch.wrapping_add(1);
                self.attendance.doubt();
                // The next daemon counts from the beginning.
                self.settings_revision = 0;
            }
        }
        cx.notify();
    }

    /// Where each agent is now: its worktree, or the worktree of its registered terminal.
    pub(crate) fn agent_workspaces(&self) -> BTreeMap<AgentId, WorkspaceId> {
        self.state
            .agents
            .iter()
            .filter_map(|agent| {
                let workspace = agent.workspace.clone().or_else(|| {
                    agent
                        .session
                        .as_ref()
                        .and_then(|session| self.state.sessions.iter().find(|own| own.id == *session))
                        .and_then(|session| session.workspace.clone())
                });
                workspace.map(|workspace| (agent.id.clone(), workspace))
            })
            .collect()
    }

    /// Drops put-off entries whose worktree the daemon no longer lists.
    pub(crate) fn settle_missing_put_off(&mut self) -> bool {
        let workspaces: Vec<_> = self.state.workspaces.iter().map(|workspace| workspace.id.clone()).collect();
        let agents = self.agent_workspaces();
        self.attendance.forget_missing_workspaces(&self.state.news.events, &agents, &workspaces)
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
                let mut ui = *ui;
                let before = ui.versions.clone();
                if let Some(saved) = self
                    .home()
                    .and_then(|home| crate::versions::read_limit(&home))
                    .and_then(|saved| crate::versions::plausible_limit(saved, now()))
                    && saved > ui.versions.limited_until
                {
                    ui.versions.limited_until = saved;
                }
                let changed = ui.versions != before;
                self.ui = ui;
                self.sync_note_ids();
                self.is_ready = true;
                if changed {
                    self.save(cx);
                }
                if matches!(self.version_check.as_ref(), Some((_, crate::versions::Check::Daemon))) {
                    self.version_check = None;
                }
                if std::mem::take(&mut self.version_pending) {
                    let releases = cx.try_global::<crate::versions::Releases>().cloned();
                    self.check_versions_now(releases, cx);
                }
                self.follow_versions(cx);
                self.arrange(&[], cx);
                let at = now();
                self.attendance.resume(self.ui.last_input, at);
                let saved = self.ui.reminder.clone();
                let dropped = self.restore_reminder(saved, at, cx);
                if self.settle_missing_put_off() || dropped {
                    self.save(cx);
                }
                self.awaiting_front = !self.attendance.is_front();
                cx.notify();
            }
            Ok(_) => cx.emit(Trouble(Failure::new(FailureKind::Unavailable, t!("the daemon speaks another language")))),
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
    fn arrange(&mut self, projects_before: &[Project], cx: &mut Context<Self>) {
        let archived = self.state.archives.iter().map(|archive| archive.workspace.id.clone());
        let mut known: BTreeSet<_> = self.state.workspaces.iter().map(|w| w.id.clone()).chain(archived).collect();
        known.extend(self.held_reviews.keys().cloned());
        self.ui.keep(&known);
        self.ui.project_order.retain(|id| self.state.projects.iter().any(|project| project.id == *id));
        let is_there = |id: &WorkspaceId| self.state.workspaces.iter().any(|w| w.id == *id && self.is_shown(w));
        if !self.ui.selected.as_ref().is_some_and(is_there) {
            self.ui.selected = self.state.workspaces.iter().find(|w| self.is_shown(w)).map(|w| w.id.clone());
        }
        for id in self.state.workspaces.iter().map(|w| w.id.clone()).collect::<Vec<_>>() {
            let terminals = self.terminals(&id);
            if !terminals.is_empty() || self.ui.layouts.contains_key(&id) {
                self.ui.layout(&id, &terminals);
            }
        }
        // Otherwise what is new now could not be told from the rest the next time.
        if self.ui.follow_projects(projects_before, &self.state.projects) {
            self.save(cx);
        }
        let projects = &self.state.projects;
        self.ui.leaving.retain(|id| projects.iter().any(|project| project.id == *id && project.group.is_some()));
    }

    /// A worktree whose folder was deleted is out of the way, unless something is left in it. The daemon still knows it,
    /// because the folder may only be on a disk that is not there now.
    pub fn is_shown(&self, workspace: &Workspace) -> bool {
        let id = &workspace.id;
        workspace.present
            || workspace.is_main
            || self.state.sessions.iter().any(|session| session.workspace.as_ref() == Some(id))
            || self.state.agents.iter().any(|agent| agent.workspace.as_ref() == Some(id))
            || self.ui.files.get(id).is_some_and(|files| !files.drafts.is_empty())
            || !self.notes(id).is_empty()
    }

    /// The worktrees of a project that the window shows.
    pub fn workspaces_of(&self, project: &ProjectId) -> impl Iterator<Item = &Workspace> {
        self.state.workspaces.iter().filter(move |w| w.project == *project && self.is_shown(w))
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
        self.view_turn = self.view_turn.wrapping_add(1);
        self.ui.selected = Some(workspace.clone());
        self.open_news(workspace, cx);
        self.save(cx);
    }

    /// Selects a worktree without marking all of its news as looked at.
    pub(crate) fn select_quiet(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        self.view_turn = self.view_turn.wrapping_add(1);
        self.ui.selected = Some(workspace.clone());
        self.save(cx);
    }

    /// Tabs of the selected workspace.
    pub fn layout(&self) -> Option<&Layout> {
        self.ui.layouts.get(self.ui.selected.as_ref()?)
    }

    pub fn change_layout(&mut self, change: impl FnOnce(&mut Layout), cx: &mut Context<Self>) {
        let Some(workspace) = self.ui.selected.clone() else { return };
        self.view_turn = self.view_turn.wrapping_add(1);
        change(self.ui.layouts.entry(workspace).or_default());
        self.save(cx);
    }

    /// Only when that changes something, because all of the window follows the layout.
    pub fn move_border(&mut self, workspace: &WorkspaceId, border: &Border, to: i32, cx: &mut Context<Self>) {
        let Some(layout) = self.ui.layouts.get_mut(workspace) else { return };
        let before = layout.clone();
        if layout.drag(border, to) && *layout != before {
            self.save(cx);
        }
    }

    pub fn notes(&self, workspace: &WorkspaceId) -> &[Note] {
        self.ui.notes.get(workspace).map_or(&[], Vec::as_slice)
    }

    /// Gives every note an id, keeping the ids that are there.
    fn sync_note_ids(&mut self) {
        let workspaces: Vec<WorkspaceId> = self.ui.notes.keys().cloned().collect();
        let dropped: Vec<NoteId> = self
            .note_ids
            .iter()
            .filter(|(workspace, _)| !workspaces.contains(workspace))
            .flat_map(|(_, ids)| ids.iter().copied())
            .collect();
        for id in dropped {
            self.note_revisions.remove(&id);
        }
        self.note_ids.retain(|workspace, _| workspaces.contains(workspace));
        for workspace in workspaces {
            self.sync_workspace_ids(&workspace);
        }
    }

    fn sync_workspace_ids(&mut self, workspace: &WorkspaceId) {
        let count = self.ui.notes.get(workspace).map_or(0, Vec::len);
        let ids = self.note_ids.entry(workspace.clone()).or_default();
        while ids.len() < count {
            let id = NoteId(self.next_note_id);
            self.next_note_id += 1;
            self.note_revisions.insert(id, 0);
            ids.push(id);
        }
        while ids.len() > count {
            if let Some(id) = ids.pop() {
                self.note_revisions.remove(&id);
            }
        }
        if ids.is_empty() {
            self.note_ids.remove(workspace);
        }
    }

    pub fn note_ids(&self, workspace: &WorkspaceId) -> &[NoteId] {
        self.note_ids.get(workspace).map_or(&[], Vec::as_slice)
    }

    pub fn note_id_at(&self, workspace: &WorkspaceId, index: usize) -> Option<NoteId> {
        self.note_ids.get(workspace)?.get(index).copied()
    }

    /// Adds a note and says which one it is from now on.
    pub fn add_note(&mut self, workspace: &WorkspaceId, note: Note, cx: &mut Context<Self>) -> NoteId {
        self.sync_workspace_ids(workspace);
        let id = NoteId(self.next_note_id);
        self.next_note_id += 1;
        self.note_revisions.insert(id, 0);
        self.ui.notes.entry(workspace.clone()).or_default().push(note);
        self.note_ids.entry(workspace.clone()).or_default().push(id);
        self.note_errors.remove(workspace);
        self.save(cx);
        id
    }

    /// The version of one note, while it is still there.
    pub fn note_revision(&self, workspace: &WorkspaceId, id: NoteId) -> Option<u64> {
        let index = self.note_ids.get(workspace)?.iter().position(|own| *own == id)?;
        self.ui.notes.get(workspace)?.get(index)?;
        Some(self.note_revisions.get(&id).copied().unwrap_or(0))
    }

    /// Rewrites one note in its place, only while it is still the version the editor began with.
    pub fn replace_note(
        &mut self,
        workspace: &WorkspaceId,
        id: NoteId,
        expected: u64,
        note: Note,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.note_revisions.get(&id).copied() != Some(expected) {
            return false;
        }
        let Some(index) = self.note_ids.get(workspace).and_then(|ids| ids.iter().position(|own| *own == id)) else {
            return false;
        };
        let Some(own) = self.ui.notes.get_mut(workspace).and_then(|notes| notes.get_mut(index)) else {
            return false;
        };
        *own = note;
        *self.note_revisions.entry(id).or_insert(0) += 1;
        self.note_errors.remove(workspace);
        self.save(cx);
        true
    }

    /// Removes one note by its identity, and never another one with the same words.
    pub fn remove_note(&mut self, workspace: &WorkspaceId, id: NoteId, cx: &mut Context<Self>) -> Option<Note> {
        let index = self.note_ids.get(workspace)?.iter().position(|own| *own == id)?;
        let note = self.remove_at(workspace, index)?;
        if !self.ui.notes.contains_key(workspace) {
            self.note_errors.remove(workspace);
        }
        self.save(cx);
        Some(note)
    }

    fn remove_at(&mut self, workspace: &WorkspaceId, index: usize) -> Option<Note> {
        let note = self.ui.notes.get_mut(workspace)?.remove(index);
        if let Some(ids) = self.note_ids.get_mut(workspace) {
            if index < ids.len() {
                let id = ids.remove(index);
                self.note_revisions.remove(&id);
            }
            if ids.is_empty() {
                self.note_ids.remove(workspace);
            }
        }
        if self.ui.notes.get(workspace).is_some_and(Vec::is_empty) {
            self.ui.notes.remove(workspace);
        }
        Some(note)
    }

    /// Keeps the notes that are on their way, and forgets the rest.
    pub fn clear_notes_except_sending(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        let sending = self.sending_notes.get(workspace).cloned().unwrap_or_default();
        let Some(notes) = self.ui.notes.get(workspace) else { return };
        let ids = self.note_ids.get(workspace).cloned().unwrap_or_default();
        let kept: Vec<Note> = notes
            .iter()
            .zip(ids.iter())
            .filter(|(_, id)| sending.iter().any(|(own, _)| own == *id))
            .map(|(note, _)| note.clone())
            .collect();
        let (kept_ids, gone): (Vec<NoteId>, Vec<NoteId>) =
            ids.into_iter().partition(|id| sending.iter().any(|(own, _)| own == id));
        for id in gone {
            self.note_revisions.remove(&id);
        }
        if kept.is_empty() {
            self.ui.notes.remove(workspace);
            self.note_ids.remove(workspace);
            self.note_errors.remove(workspace);
        } else {
            self.ui.notes.insert(workspace.clone(), kept);
            self.note_ids.insert(workspace.clone(), kept_ids);
        }
        self.save(cx);
    }

    /// Remembers the terminal receiving the notes of a new agent.
    pub fn track_start_delivery(&mut self, session: SessionId, notes: HeldNotes) {
        self.start_deliveries.insert(session, notes);
    }

    pub fn untrack_start_delivery(&mut self, session: &SessionId) {
        self.start_deliveries.remove(session);
    }

    /// The terminal of the new agent that this note is for, while it waits for that agent.
    pub fn start_delivery_of(&self, workspace: &WorkspaceId, note: NoteId) -> Option<&SessionId> {
        let holds = |held: &HeldNotes| held.workspace == *workspace && held.notes.iter().any(|held| held.id == note);
        self.start_deliveries.iter().find(|(_, held)| holds(held)).map(|(session, _)| session)
    }

    /// Takes back the notes a new agent has not received yet.
    pub fn cancel_start_delivery(&self, session: SessionId) {
        let backend = self.backend.clone();
        std::thread::spawn(move || {
            let _ = backend.request(Request::CancelStartNotes { session });
        });
    }

    /// Cancels all waiting launch deliveries before the window ends, synchronously so they do not outlive it.
    pub fn cancel_all_start_deliveries(&mut self) {
        self.starts_taken_back += 1;
        let backend = self.backend.clone();
        for session in self.start_deliveries.keys() {
            let _ = backend.request(Request::CancelStartNotes { session: session.clone() });
        }
        self.start_deliveries.clear();
    }

    pub(crate) fn starts_taken_back(&self) -> u64 {
        self.starts_taken_back
    }

    pub fn is_note_sending(&self, workspace: &WorkspaceId, id: NoteId) -> bool {
        self.sending_notes.get(workspace).is_some_and(|ids| ids.iter().any(|(own, _)| *own == id))
    }

    /// Whether any note of this workspace is on its way to an agent or a new one.
    pub fn any_note_sending(&self, workspace: &WorkspaceId) -> bool {
        self.sending_notes.get(workspace).is_some_and(|ids| !ids.is_empty())
    }

    pub fn note_error(&self, workspace: &WorkspaceId) -> Option<&str> {
        self.note_errors.get(workspace).map(String::as_str)
    }

    /// The notes that can be sent now, in the order they are kept.
    pub fn unsent_note_ids(&self, workspace: &WorkspaceId) -> Vec<NoteId> {
        self.note_ids
            .get(workspace)
            .map(|ids| ids.iter().copied().filter(|id| !self.is_note_sending(workspace, *id)).collect())
            .unwrap_or_default()
    }

    /// Takes these notes for one send or agent launch, so nothing else sends them meanwhile.
    pub fn reserve_notes(&mut self, workspace: &WorkspaceId, ids: &[NoteId]) -> HeldNotes {
        self.sync_workspace_ids(workspace);
        let own = self.ui.notes.get(workspace).cloned().unwrap_or_default();
        let own_ids = self.note_ids.get(workspace).cloned().unwrap_or_default();
        let already = self.sending_notes.get(workspace).cloned().unwrap_or_default();
        let mut chosen: Vec<(NoteId, u64)> = Vec::new();
        let mut held: Vec<HeldNote> = Vec::new();
        for id in ids {
            if chosen.iter().any(|(own, _)| own == id) || already.iter().any(|(own, _)| own == id) {
                continue;
            }
            let Some(index) = own_ids.iter().position(|own| own == id) else { continue };
            let Some(note) = own.get(index).cloned() else { continue };
            let revision = self.note_revisions.get(id).copied().unwrap_or(0);
            chosen.push((*id, revision));
            held.push(HeldNote { id: *id, revision, note });
        }
        if !held.is_empty() {
            self.sending_notes.entry(workspace.clone()).or_default().extend(chosen);
        }
        HeldNotes { workspace: workspace.clone(), notes: held }
    }

    fn finish_sending(&mut self, workspace: &WorkspaceId, ids: &[NoteId]) {
        let Some(sending) = self.sending_notes.get_mut(workspace) else { return };
        sending.retain(|(id, _)| !ids.contains(id));
        if sending.is_empty() {
            self.sending_notes.remove(workspace);
        }
    }

    /// Gives held notes back, and forgets those that were sent without being changed meanwhile.
    pub fn finish_notes(&mut self, held: &HeldNotes, sent: bool, cx: &mut Context<Self>) {
        let ids: Vec<NoteId> = held.notes.iter().map(|own| own.id).collect();
        self.finish_sending(&held.workspace, &ids);
        let mut changed = false;
        if sent {
            for own in &held.notes {
                let unchanged = self.note_revisions.get(&own.id).copied() == Some(own.revision);
                let index = self.note_ids.get(&held.workspace).and_then(|all| all.iter().position(|id| *id == own.id));
                if unchanged && let Some(index) = index {
                    changed |= self.remove_at(&held.workspace, index).is_some();
                }
            }
        }
        if changed {
            if !self.ui.notes.contains_key(&held.workspace) {
                self.note_errors.remove(&held.workspace);
            }
            self.save(cx);
        }
        cx.notify();
    }

    /// Stores the look as it is now and lets the caller wait until the daemon has it.
    pub(crate) fn saved_ack(&mut self, cx: &App) -> Task<Result<(), Failure>> {
        let cut_off = t!("the request was cut off").to_owned();
        if self.is_ready && !self.is_kept() {
            if self.connection != Connection::Live {
                return cx.background_spawn(async move { Err(Failure::new(FailureKind::Unavailable, cut_off)) });
            }
            let done = self.send_ui();
            let wait = cut_off.clone();
            let outcome =
                off_thread(move || done.recv().unwrap_or_else(|_| Err(Failure::new(FailureKind::Unavailable, wait))));
            return cx.background_spawn(async move {
                outcome.recv().await.unwrap_or_else(|_| Err(Failure::new(FailureKind::Unavailable, cut_off)))
            });
        }
        cx.background_spawn(async { Ok(()) })
    }

    /// Sends exactly these notes to one agent, each marked on its way before the request leaves.
    pub fn send_notes(
        &mut self,
        workspace: &WorkspaceId,
        ids: &[NoteId],
        agent: AgentId,
        cx: &mut Context<Self>,
    ) -> bool {
        let held = self.reserve_notes(workspace, ids);
        if held.is_empty() {
            return false;
        }
        self.note_errors.remove(workspace);
        let notes: Vec<Note> = held.notes().cloned().collect();
        let request =
            Request::ReviewAgent { agent, text: describe(&notes), unsure: false, workspace: Some(workspace.clone()) };
        let saved = self.saved_ack(cx);
        let backend = self.backend.clone();
        let cut_off = t!("the request was cut off").to_owned();
        let workspace = workspace.clone();
        let fail_held = held.clone();
        cx.spawn(async move |store, cx| {
            let reply = match saved.await {
                Ok(()) => {
                    let reply = off_thread(move || backend.request(request));
                    reply.recv().await.unwrap_or_else(|_| Err(Failure::new(FailureKind::Unavailable, cut_off)))
                }
                Err(failure) => Err(failure),
            };
            let _ = store.update(cx, |store, cx| match reply {
                Ok(_) => store.finish_notes(&held, true, cx),
                Err(failure) => {
                    store.finish_notes(&fail_held, false, cx);
                    store.note_errors.insert(workspace, failure.message);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
        true
    }

    /// The window has notes that somebody put there themselves, as a test does.
    pub fn sync_notes(&mut self) {
        self.sync_note_ids();
    }

    /// Keeps or releases one review of a workspace while it holds a draft waiting for verification.
    pub fn hold_review(&mut self, workspace: &WorkspaceId, token: u64, held: bool) {
        if held {
            self.held_reviews.entry(workspace.clone()).or_default().insert(token);
        } else if let Some(tokens) = self.held_reviews.get_mut(workspace) {
            tokens.remove(&token);
            if tokens.is_empty() {
                // What is left of a workspace that has gone goes with the next state, and not with the note just saved.
                self.held_reviews.remove(workspace);
            }
        }
    }

    /// Is there a commit message or a remark that the daemon does not have as it is now?
    pub fn has_unkept_remarks(&self) -> bool {
        !self.is_kept() && !(self.ui.messages.is_empty() && self.ui.notes.is_empty())
    }

    fn is_kept(&self) -> bool {
        self.revision == self.kept.load(Ordering::SeqCst)
    }

    /// Stores how the window looks, once it has been left alone for a moment. Tries again until the daemon has it.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if !self.is_ready {
            return;
        }
        self.revision += 1;
        let wait = moment(&mut self.waits_since, SAVE_AFTER, cx);
        self.saving = Some(cx.spawn(async move |store, cx| {
            cx.background_executor().timer(wait).await;
            let mut on_its_way: Option<mpsc::Receiver<Result<(), Failure>>> = None;
            // An error means that the application ends, which has stored it itself.
            while let Ok(true) = store.update(cx, |store, _| {
                let is_waiting =
                    on_its_way.as_ref().is_some_and(|sent| sent.try_recv() == Err(mpsc::TryRecvError::Empty));
                if !is_waiting && !store.is_kept() && store.connection == Connection::Live {
                    on_its_way = Some(store.send_ui());
                }
                !store.is_kept()
            }) {
                cx.background_executor().timer(TRY_AGAIN).await;
            }
        }));
    }

    fn send_ui(&mut self) -> mpsc::Receiver<Result<(), Failure>> {
        self.waits_since = None;
        self.ui.reminder = self.attendance.reminder().clone();
        let (done, is_done) = mpsc::channel();
        // The thread lives as long as the sender.
        let _ = self.saver.send(Look { ui: Box::new(self.ui.clone()), revision: self.revision, done });
        is_done
    }

    /// Saves the look in the background, then tells the daemon about a worktree seen only once it was stored.
    pub(crate) fn save_then_tell(&mut self, workspace: WorkspaceId, seen: LookedAt, cx: &mut Context<Self>) {
        if !self.is_ready {
            self.request(Request::SeeNews { seen }, cx).detach();
            return;
        }
        self.save(cx);
        let wanted = self.revision;
        self.pending_seen
            .entry(workspace.clone())
            .and_modify(|pending| {
                if wanted >= pending.revision {
                    pending.revision = wanted;
                    pending.seen = seen.clone();
                }
            })
            .or_insert(PendingSeen { revision: wanted, seen });
        let done = self.send_ui();
        cx.spawn(async move |store, cx| {
            // The loop below looks at what was kept, so the reason of a failure is not needed.
            let stored = off_thread(move || done.recv().is_ok_and(|outcome| outcome.is_ok()));
            let _ = stored.recv().await;
            loop {
                let next = store.update(cx, |store, cx| {
                    let Some(pending) = store.pending_seen.get(&workspace) else {
                        return (3, None, None);
                    };
                    if store.connection != Connection::Live {
                        return (0, None, None);
                    }
                    if store.kept.load(Ordering::SeqCst) < pending.revision {
                        return (1, None, None);
                    }
                    let (needed, seen) = (pending.revision, pending.seen.clone());
                    let request = store.request(Request::SeeNews { seen }, cx);
                    (2, Some(needed), Some(request))
                });
                let Ok((code, needed, request)) = next else { return };
                match code {
                    3 => return,
                    0 | 1 => cx.background_executor().timer(TRY_AGAIN).await,
                    2 => {
                        let Some(request) = request else { continue };
                        if request.await.is_ok() {
                            let Some(needed) = needed else { continue };
                            let _ = store.update(cx, |store, _| {
                                if store.pending_seen.get(&workspace).is_some_and(|pending| pending.revision <= needed)
                                {
                                    store.pending_seen.remove(&workspace);
                                }
                            });
                        } else {
                            cx.background_executor().timer(TRY_AGAIN).await;
                        }
                    }
                    _ => return,
                }
            }
        })
        .detach();
    }

    /// Whether the daemon has not yet been told that a worktree was seen because its look is still being saved.
    pub(crate) fn has_pending_seen(&self, workspace: &WorkspaceId) -> bool {
        self.pending_seen.contains_key(workspace)
    }

    /// Restores a saved reminder with the current agents and decisions, and tells the daemon about handled steps
    /// of a restored walk that it still lists.
    pub(crate) fn restore_reminder(&mut self, saved: Reminder, now: Millis, cx: &mut Context<Self>) -> bool {
        let handled: Vec<Event> = saved
            .going
            .as_ref()
            .map(|going| {
                going
                    .handled()
                    .filter_map(|entry| match entry {
                        Entry::Event(event) => {
                            self.state.news.events.iter().find(|live| live.same_result(event)).cloned()
                        }
                        Entry::Unknown(_) => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let dropped = {
            let events = &self.state.news.events;
            let agents = &self.state.agents;
            let decisions = &self.state.teams.decisions;
            self.attendance.restore_with(saved, events, agents, decisions, now)
        };
        self.queue_handled(handled);
        self.send_pending_handled(cx);
        dropped
    }

    fn queue_handled(&mut self, events: impl IntoIterator<Item = Event>) {
        for event in events {
            if !self.pending_handled.iter().any(|own| own.same_result(&event)) {
                self.pending_handled.push(event);
            }
        }
    }

    fn send_pending_handled(&mut self, cx: &mut Context<Self>) {
        if self.pending_handled.is_empty() || self.handling_handled || self.connection != Connection::Live {
            return;
        }
        self.handling_handled = true;
        cx.spawn(async move |store, cx| {
            loop {
                let next = store.update(cx, |store, cx| {
                    if store.pending_handled.is_empty() {
                        store.handling_handled = false;
                        return None;
                    }
                    if store.connection != Connection::Live {
                        return None;
                    }
                    let events = store.pending_handled.clone();
                    let request = store.request(Request::SeeNews { seen: LookedAt::These(events.clone()) }, cx);
                    Some((events, request))
                });
                match next {
                    Ok(Some((events, request))) => {
                        if request.await.is_ok() {
                            let _ = store.update(cx, |store, _| {
                                store.pending_handled.retain(|own| !events.iter().any(|sent| sent.same_result(own)));
                            });
                        } else {
                            cx.background_executor().timer(TRY_AGAIN).await;
                        }
                    }
                    Ok(None) => {
                        let empty = store.update(cx, |store, _| store.pending_handled.is_empty()).unwrap_or(true);
                        if empty {
                            return;
                        }
                        cx.background_executor().timer(TRY_AGAIN).await;
                    }
                    Err(_) => return,
                }
            }
        })
        .detach();
    }

    /// Queues seen events to be told until the daemon accepts them.
    pub(crate) fn queue_seen_events(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        self.queue_handled(events);
        self.send_pending_handled(cx);
    }

    /// Tells the daemon again about handled walk steps it still lists, after a lost connection or a restore.
    fn confirm_handled(&mut self, cx: &mut Context<Self>) {
        let handled: Vec<Event> = self
            .attendance
            .going()
            .map(|going| {
                going
                    .handled()
                    .filter_map(|entry| match entry {
                        Entry::Event(event) => {
                            self.state.news.events.iter().find(|live| live.same_result(event)).cloned()
                        }
                        Entry::Unknown(_) => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.queue_handled(handled);
        self.send_pending_handled(cx);
    }

    /// Stores what has not been stored yet, before the application ends.
    pub fn save_now(&mut self) {
        self.save_within(LAST_SAVE);
    }

    /// Would something the user has typed be gone with the application?
    pub(crate) fn would_lose(&mut self) -> bool {
        let has_drafts = self.ui.files.values().any(|files| !files.drafts.is_empty());
        (has_drafts || self.has_unkept_remarks()) && !(self.connection == Connection::Live && self.has_kept_all())
    }

    /// Does the daemon have everything? Waits for it a little, before the user is asked whether the window may go.
    pub fn has_kept_all(&mut self) -> bool {
        self.save_within(LAST_QUESTION)
    }

    fn save_within(&mut self, time: Duration) -> bool {
        if self.is_ready && !self.is_kept() {
            // Without an answer in time it is not kept, which is what counts.
            let _ = self.send_ui().recv_timeout(time);
        }
        self.is_kept()
    }

    /// Takes over what counts for the daemon, except where the user has just chosen something else here.
    fn settle(&mut self, view: SettingsView, cx: &mut Context<Self>) {
        // An answer can be faster than the state that was made before it.
        if view.revision >= self.settings_revision {
            self.settings_revision = view.revision;
            self.settings = match &self.sent_settings {
                // The view may be from before that change, or from after it.
                Some((from, to)) => view.settings.with_changes(from, to).with_changes(to, &self.settings),
                None => view.settings.with_changes(&self.settled, &self.settings),
            };
            self.settled = view.settings.clone();
            self.drop_unwanted_news(cx);
            self.state.settings = view;
        }
    }

    /// A file that cannot be read is never written, so its settings stay as they are.
    pub fn may_change_settings(&self) -> bool {
        let view = &self.state.settings;
        // A daemon of an earlier version says neither.
        view.is_readable || view.problems.is_empty()
    }

    /// Counts at once here, and as soon as the daemon has it in the file.
    pub fn change_settings(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        if !self.may_change_settings() {
            let why = t!("settings.toml cannot be read, so no setting changes until it is repaired");
            let first = self.state.settings.problems.first().map(|first| format!(": {first}")).unwrap_or_default();
            let why = format!("{why}{first}");
            cx.emit(Trouble(Failure::new(FailureKind::Unavailable, why)));
            return;
        }
        change(&mut self.settings);
        crate::words::follow(self.settings.language, cx);
        cx.notify();
        self.send_settings(cx);
    }

    /// One change after the other, so that an older one never comes last.
    fn send_settings(&mut self, cx: &mut Context<Self>) {
        if self.sent_settings.is_some() || self.settings == self.settled {
            return;
        }
        let (from, to) = (self.settled.clone(), self.settings.clone());
        self.sent_settings = Some((from.clone(), to.clone()));
        let reply = self.request(Request::ChangeSettings { from: from.clone().into(), to: to.clone().into() }, cx);
        cx.spawn(async move |store, cx| {
            let reply = reply.await;
            // An error means that the window is gone.
            let _ = store.update(cx, |store, cx| {
                store.sent_settings = None;
                match reply {
                    Ok(Reply::Settings(view)) => {
                        if view.settings.with_changes(&from, &to) != view.settings {
                            let why = t!("the daemon is from an earlier version and does not know this setting. Restart it once you do not need its terminals");
                            cx.emit(Trouble(Failure::new(FailureKind::Unavailable, why)));
                        }
                        store.settled = store.settled.with_changes(&from, &to);
                        store.settle(*view, cx);
                        store.send_settings(cx);
                    }
                    Ok(_) => cx.emit(Trouble(Failure::new(FailureKind::Unavailable, t!("the settings were not changed")))),
                    Err(failure) => {
                        // What does not stay must not look as if it did.
                        // But what was changed after it still has to be asked for.
                        store.settings = store.settled.with_changes(&to, &store.settings);
                        cx.emit(Trouble(failure));
                        store.send_settings(cx);
                    }
                }
                crate::words::follow(store.settings.language, cx);
                store.tell_held(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the file with the settings where the user edits such files. The daemon makes it when there is none.
    pub fn open_settings(&self, cx: &mut Context<Self>) {
        let same = self.settled.clone();
        let reply = self.request(Request::ChangeSettings { from: same.clone().into(), to: same.into() }, cx);
        cx.spawn(async move |store, cx| {
            let reply = reply.await;
            // An error means that the window is gone.
            let _ = store.update(cx, |store, cx| match reply {
                Ok(Reply::Settings(view)) => cx.open_with_system(Path::new(&view.file)),
                Ok(_) => cx.emit(Trouble(Failure::new(FailureKind::Unavailable, t!("the daemon gave no answer")))),
                // One that cannot be read is what the user wants to repair.
                Err(_) if Path::new(&store.state.settings.file).exists() => {
                    cx.open_with_system(Path::new(&store.state.settings.file));
                }
                Err(failure) => cx.emit(Trouble(failure)),
            });
        })
        .detach();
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
            let gone = || Err(Failure::new(FailureKind::Unavailable, t!("the request was cut off")));
            reply.recv().await.unwrap_or_else(|_| gone())
        })
    }

    pub fn ask_then(
        &self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static,
    ) {
        self.ask_or(request, cx, then, |_| {});
    }

    /// The same, and `otherwise` comes after the failure was told.
    pub fn ask_or(
        &self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static,
        otherwise: impl FnOnce(&mut Context<Self>) + 'static,
    ) {
        let reply = self.request(request, cx);
        cx.spawn(async move |store, cx| {
            let reply = reply.await;
            store.update(cx, |store, cx| match reply {
                Ok(reply) => then(store, reply, cx),
                Err(failure) => {
                    cx.emit(Trouble(failure));
                    otherwise(cx);
                }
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
        let projects = self.ui.sorted(&self.state.projects);
        let mut shelves: Vec<Shelf<'_>> = Vec::new();
        for place in &self.ui.order {
            match place {
                Place::Group(name) => {
                    let own = projects.iter().filter(|project| project.group.as_ref() == Some(name));
                    let (is_open, projects) = (self.is_group_open(name), own.copied().collect());
                    shelves.push(Shelf { name: Some(name), is_open, projects });
                }
                Place::Project(id) => {
                    // One that is in a group still, and has its next place already, is shown there.
                    let own = projects.iter().find(|project| project.id == *id && project.group.is_none());
                    let Some(own) = own.copied() else { continue };
                    match shelves.last_mut().filter(|shelf| shelf.name.is_none()) {
                        Some(shelf) => shelf.projects.push(own),
                        None => shelves.push(Shelf { name: None, is_open: true, projects: vec![own] }),
                    }
                }
            }
        }
        shelves
    }

    fn is_group_open(&self, name: &str) -> bool {
        !self.ui.collapsed_groups.contains(name)
    }

    /// From the top, also those without a project.
    pub fn groups(&self) -> Vec<&str> {
        self.ui.groups_in_order().collect()
    }

    /// Writes down how groups and projects stand now, so that one of them can be moved. A version before 0.1.1 reads only
    /// these lists.
    fn settle_order(&mut self) {
        let groups: Vec<_> = self.groups().into_iter().map(str::to_owned).collect();
        let order = self.shelves().into_iter().flat_map(|shelf| shelf.projects).map(|p| p.id.clone()).collect();
        (self.ui.groups, self.ui.project_order) = (groups, order);
    }

    pub fn add_group(&mut self, name: &str, cx: &mut Context<Self>) {
        self.settle_order();
        if !self.ui.groups.iter().any(|own| own == name) {
            self.ui.groups.push(name.to_owned());
        }
        self.ui.follow_projects(&self.state.projects, &self.state.projects);
        self.save(cx);
    }

    /// The daemon has given a group another name, or taken all projects out of it.
    pub fn group_renamed(&mut self, from: &str, to: Option<&str>, cx: &mut Context<Self>) {
        self.settle_order();
        let is_taken = to.is_some_and(|to| to != from && self.ui.groups.iter().any(|own| own == to));
        match to.filter(|_| !is_taken) {
            Some(to) => self.ui.rename_group(from, to),
            None => self.ui.groups.retain(|own| own != from),
        }
        self.ui.collapsed_groups.remove(from);
        // The next state of the daemon says the same. Until then the old name would come back.
        let before = self.state.projects.clone();
        for project in self.state.projects.iter_mut().filter(|project| project.group.as_deref() == Some(from)) {
            project.group = to.map(str::to_owned);
            // The daemon may have made one before, which is still on its way.
            if to.is_none() {
                self.ui.leaving.insert(project.id.clone());
            }
        }
        self.ui.follow_projects(&before, &self.state.projects);
        self.save(cx);
    }

    /// Gives a group the place of another one, or of a project that is in none.
    pub fn move_group(&mut self, name: &str, onto: &Place, cx: &mut Context<Self>) {
        put_at(&mut self.ui.order, &Place::Group(name.to_owned()), onto);
        self.settle_order();
        self.save(cx);
    }

    /// Puts a group below everything else.
    pub fn move_group_down(&mut self, name: &str, cx: &mut Context<Self>) {
        let last = self.ui.order.last().cloned();
        if let Some(last) = last {
            self.move_group(name, &last, cx);
        }
    }

    fn group_of(&self, id: &ProjectId) -> Option<Option<String>> {
        self.state.projects.iter().find(|project| project.id == *id).map(|project| project.group.clone())
    }

    /// Gives a project the place of another one, also in its group.
    pub fn move_project(&mut self, id: &ProjectId, onto: &ProjectId, cx: &mut Context<Self>) {
        let (Some(own), Some(group)) = (self.group_of(id), self.group_of(onto)) else { return };
        let place = Place::Project(onto.clone());
        if group.is_none() {
            if own.is_some() {
                return self.stand(id, Some(&place), cx);
            }
            put_at(&mut self.ui.order, &Place::Project(id.clone()), &place);
            self.settle_order();
            return self.save(cx);
        }
        self.settle_order();
        if own == group {
            put_at(&mut self.ui.project_order, id, onto);
        } else {
            self.ui.project_order.retain(|other| other != id);
            let at = self.ui.project_order.iter().position(|other| other == onto).unwrap_or(0);
            self.ui.project_order.insert(at, id.clone());
            self.ask(Request::GroupProject { project: id.clone(), group }, cx);
        }
        self.save(cx);
    }

    /// Puts a project above a group or a project of no group, or at the bottom. It is in no group then.
    pub fn stand(&mut self, id: &ProjectId, above: Option<&Place>, cx: &mut Context<Self>) {
        let Some(group) = self.group_of(id) else { return };
        if group.is_some() {
            self.ui.leave(id, above);
            self.take_out(id.clone(), cx);
        } else {
            self.ui.stand(id, above);
        }
        self.settle_order();
        self.save(cx);
    }

    /// Out of its group, where it has a place of its own already. It loses that when the daemon refuses.
    fn take_out(&self, id: ProjectId, cx: &mut Context<Self>) {
        let reply = self.request(Request::GroupProject { project: id.clone(), group: None }, cx);
        cx.spawn(async move |store, cx| {
            let Err(failure) = reply.await else { return };
            // The window is gone.
            let _ = store.update(cx, |store, cx| {
                cx.emit(Trouble(failure));
                store.ui.leaving.remove(&id);
                store.ui.follow_projects(&store.state.projects, &store.state.projects);
                store.save(cx);
            });
        })
        .detach();
    }

    /// Puts a project at the end of a group, or right below the one it is in.
    pub fn move_into(&mut self, id: &ProjectId, group: Option<&str>, cx: &mut Context<Self>) {
        self.put_last(id);
        self.ask(Request::GroupProject { project: id.clone(), group: group.map(str::to_owned) }, cx);
        self.save(cx);
    }

    fn put_last(&mut self, id: &ProjectId) {
        self.settle_order();
        self.ui.project_order.retain(|other| other != id);
        self.ui.project_order.push(id.clone());
    }

    /// The user has added a project, which may have been there before, and wants to see it.
    pub fn added(&mut self, project: &Project, group: Option<&str>, cx: &mut Context<Self>) {
        if let Some(group) = group {
            // A daemon before 0.1.1 has added it without looking at the group.
            if project.group.as_deref() != Some(group) {
                self.ask(Request::GroupProject { project: project.id.clone(), group: Some(group.to_owned()) }, cx);
            }
            self.put_last(&project.id);
        }
        if let Some(group) = group.or(project.group.as_deref()) {
            self.ui.collapsed_groups.remove(group);
        }
        // One that is gone has another id when it comes again. One that is still to be asked about may just have been added,
        // before the daemon has told about it here.
        let projects = &self.state.projects;
        let is_known = |id: &ProjectId| projects.iter().any(|project| project.id == *id);
        self.ui.tests_questions.retain(|id, question| *question == TestsQuestion::Open || is_known(id));
        self.ui.tests_questions.entry(project.id.clone()).or_insert(TestsQuestion::Open);
        self.save(cx);
    }

    /// What the user has called a terminal.
    pub fn given_name(&self, session: Option<&SessionId>) -> Option<String> {
        let session = self.state.sessions.iter().find(|known| Some(&known.id) == session)?;
        session.name.clone().filter(|name| !name.is_empty())
    }

    fn outside_paths(&self) -> Vec<PathBuf> {
        let mut paths = HashSet::new();
        for session in &self.state.sessions {
            if session.workspace.is_none() {
                paths.insert(session.cwd.clone());
                paths.insert(session.start_dir.clone());
            }
        }
        for agent in &self.state.agents {
            if agent.workspace.is_none() {
                paths.insert(agent.cwd.clone());
            }
        }
        paths.into_iter().collect()
    }

    fn remember_repo_roots(&mut self, cx: &mut Context<Self>) {
        let paths = self.outside_paths();
        let current: HashSet<_> = paths.iter().cloned().collect();
        self.repo_roots.retain(|path, _| current.contains(path));
        self.repo_pending.retain(|path| current.contains(path));
        let mut missing = Vec::new();
        for path in &paths {
            if let Some((None, at)) = self.repo_roots.get(path)
                && at.elapsed() >= ROOT_AGAIN
            {
                self.repo_roots.remove(path);
            }
            if !self.repo_roots.contains_key(path) && !self.repo_pending.contains(path) {
                self.repo_pending.insert(path.clone());
                missing.push(path.clone());
            }
        }
        if missing.is_empty() {
            return;
        }
        cx.spawn(async move |store, cx| {
            let done = cx.background_executor().spawn(async move {
                missing
                    .into_iter()
                    .map(|path| {
                        let root = path.ancestors().find(|folder| folder.join(".git").exists()).map(Path::to_path_buf);
                        (path, root)
                    })
                    .collect::<Vec<_>>()
            });
            let done = done.await;
            let _ = store.update(cx, |store, cx| {
                let current: HashSet<_> = store.outside_paths().into_iter().collect();
                for (path, root) in done {
                    store.repo_pending.remove(&path);
                    if current.contains(&path) {
                        store.repo_roots.insert(path, (root, Instant::now()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The summary the harness put in the terminal title of the agent, when it is about its work.
    fn summary_of(&self, agent: &Agent) -> Option<String> {
        if !agent.is_alive() || !agent.title_owner {
            return None;
        }
        let session = self.state.sessions.iter().find(|session| Some(&session.id) == agent.session.as_ref())?;
        if session.title_at < agent.began_at && !kw_core::agent::title_has_own_mark(agent.kind, &session.title) {
            return None;
        }
        let workspace = agent
            .workspace
            .as_ref()
            .or(session.workspace.as_ref())
            .and_then(|id| self.state.workspaces.iter().find(|workspace| workspace.id == *id));
        let mut folders = Vec::new();
        for path in [session.cwd.as_path(), session.start_dir.as_path(), agent.cwd.as_path()] {
            let limit = workspace
                .map(|workspace| workspace.path.as_path())
                .and_then(|root| top_folder(path, root))
                .or_else(|| self.repo_roots.get(path).and_then(|(root, _)| root.as_deref()));
            let mut current = Some(path);
            while let Some(folder) = current {
                if let Some(name) = folder.file_name().and_then(|name| name.to_str()) {
                    folders.push(name.to_owned());
                }
                if limit.is_none() || limit.is_some_and(|root| folder == root) {
                    break;
                }
                current = folder.parent();
                if let Some(root) = limit
                    && current.is_some_and(|folder| !folder.starts_with(root))
                {
                    break;
                }
            }
        }
        if let Some(workspace) = workspace {
            folders.push(workspace.name.clone());
            if let Some(project) = self.state.projects.iter().find(|project| project.id == workspace.project) {
                folders.push(project.name.clone());
            }
        }
        let names: Vec<&str> = folders.iter().map(String::as_str).collect();
        let summary = kw_core::agent::summary_with(agent.kind, &session.title, &names).or_else(|| {
            if agent.title_seen {
                let plain = kw_core::agent::plain_title(&session.title);
                (!plain.is_empty()).then_some(plain)
            } else {
                None
            }
        })?;
        let program = session.command.first().and_then(|program| program.rsplit('/').next());
        let is_place = names.iter().any(|name| kw_core::agent::folder_matches(&summary, name));
        let is_program = program.is_some_and(|program| program.eq_ignore_ascii_case(&summary));
        (!is_place && !is_program).then_some(summary)
    }

    /// What an agent is called: by the user, by the summary of its harness, by its task, or only by what it is.
    pub fn label(&self, agent: &Agent) -> String {
        let given = self.given_name(agent.session.as_ref());
        given
            .or_else(|| self.summary_of(agent))
            .or_else(|| agent.task.clone())
            .unwrap_or_else(|| agent.kind.label().to_owned())
    }

    /// The agent that names and shows a terminal tab: the one in front, otherwise the title owner, otherwise the newest.
    pub fn tab_agent(&self, session: &Session) -> Option<&Agent> {
        let living: Vec<_> = self
            .state
            .agents
            .iter()
            .filter(|agent| agent.session.as_ref() == Some(&session.id) && agent.is_alive())
            .collect();
        living
            .iter()
            .copied()
            .filter(|agent| agent.in_front)
            .max_by_key(|agent| (agent.title_owner, agent.started_at))
            .or_else(|| living.iter().copied().filter(|agent| agent.title_owner).max_by_key(|agent| agent.started_at))
            .or_else(|| living.into_iter().max_by_key(|agent| agent.started_at))
    }

    /// What a terminal tab is called: by the user, by the summary of its harness, by its task, or by its program or
    /// folder. An agent keeps its kind when it has neither a summary nor a task.
    pub fn tab_title(&self, session: &Session) -> String {
        if let Some(name) = session.name.as_deref().filter(|name| !name.is_empty()) {
            return name.to_owned();
        }
        let Some(agent) = self.tab_agent(session) else {
            let has_agent = self.state.agents.iter().any(|agent| agent.session.as_ref() == Some(&session.id));
            return if has_agent { crate::panes::title_without_marks(session) } else { crate::panes::title(session) };
        };
        self.summary_of(agent).or_else(|| agent.task.clone()).unwrap_or_else(|| agent.kind.label().to_owned())
    }

    /// Living agents of a workspace, oldest first.
    pub fn agents_in(&self, workspace: &WorkspaceId) -> impl Iterator<Item = &Agent> {
        self.state.agents.iter().filter(move |agent| agent.is_alive() && self.home_of(agent) == Some(workspace))
    }

    /// Living agents in terminals that belong to no workspace, oldest first.
    pub fn homeless(&self) -> impl Iterator<Item = &Agent> {
        let has_home = |agent: &Agent| self.state.workspaces.iter().any(|own| self.home_of(agent) == Some(&own.id));
        self.state.agents.iter().filter(move |agent| agent.is_alive() && !has_home(agent))
    }

    /// One that works in a folder of no project is where its terminal is.
    fn home_of<'a>(&'a self, agent: &'a Agent) -> Option<&'a WorkspaceId> {
        let own = || self.state.sessions.iter().find(|session| Some(&session.id) == agent.session.as_ref());
        agent.workspace.as_ref().or_else(|| own()?.workspace.as_ref())
    }

    /// The fullest when there are several, as from a daemon that still knows Cursor, which is Grok now.
    pub fn limits_of(&self, kind: AgentKind) -> Option<&Limits> {
        let own = self.state.limits.iter().filter(|limits| limits.kind == kind);
        own.max_by_key(|limits| limits.current(now()).iter().map(|window| window.used_percent).max())
    }

    /// The kinds of agents that work in the selected project. When none does, the one that has ended last there, and
    /// otherwise the one that starts in new worktrees.
    pub fn kinds_here(&self) -> Vec<AgentKind> {
        let project = self.selected().map(|workspace| &workspace.project);
        let own: Vec<_> = self.state.workspaces.iter().filter(|own| Some(&own.project) == project).collect();
        let is_here = |agent: &&Agent| own.iter().any(|own| Some(&own.id) == self.home_of(agent));
        let here: Vec<_> = self.state.agents.iter().filter(is_here).collect();
        let living: BTreeSet<_> = here.iter().filter(|agent| agent.is_alive()).map(|agent| agent.kind).collect();
        if !living.is_empty() {
            return living.into_iter().collect();
        }
        let last = here.iter().max_by_key(|agent| agent.ended_at).map(|agent| agent.kind);
        let usual = match self.settings.starts_with {
            Some(StartsWith::Agent(kind)) => Some(kind),
            _ => None,
        };
        last.or(usual).into_iter().collect()
    }

    /// Agents of our terminals that are like this, the one that has been so for longest first.
    pub fn agents_like(&self, is_like: impl Fn(&Agent) -> bool) -> Vec<&Agent> {
        let all = self.state.agents.iter().filter(|agent| agent.is_alive() && agent.session.is_some());
        let mut all: Vec<_> = all.filter(|agent| is_like(agent)).collect();
        all.sort_by_key(|agent| (agent.status.since, agent.started_at));
        all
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_lost_before_a_new_state_when_the_inbox_is_read_then_both_stay() {
        // Given
        let mut inbox = Inbox::default();

        // When
        absorb(&mut inbox, Update::Lost(Failure::new(FailureKind::Unavailable, "gone")));
        absorb(&mut inbox, Update::State(Box::default()));

        // Then
        assert!(inbox.lost.is_some() && inbox.state.is_some());
    }

    #[test]
    fn given_a_queued_state_when_lost_then_the_old_state_is_dropped() {
        // Given
        let mut inbox = Inbox::default();
        absorb(&mut inbox, Update::State(Box::default()));

        // When
        absorb(&mut inbox, Update::Lost(Failure::new(FailureKind::Unavailable, "gone")));

        // Then
        assert!(inbox.lost.is_some() && inbox.state.is_none());
    }
}
