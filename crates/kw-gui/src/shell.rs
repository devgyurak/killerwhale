//! The main window.

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::prelude::FluentBuilder;
use gpui::{
    Action, App, AppContext, Context, DragMoveEvent, Empty, Entity, FocusHandle, Focusable, Hsla, Image,
    InteractiveElement, IntoElement, KeyBinding, ParentElement, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, WindowControlArea, actions, div, px,
};
use kw_app::api::{NewAgent, NewSession, Reply, Request};
use kw_core::agent::{Agent, AgentKind};
use kw_core::awake::AwakeMode;
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, ArchiveId, SessionId, WorkspaceId};
use kw_core::layout::{Content, Edge, GroupId, Layout, Step};
use kw_core::project::Millis;
use kw_core::ui::Bounds as WindowPlace;

use crate::dialogs::Modal;
use crate::emulator::BACKGROUND;
use crate::faces::{Faces, owner_of, picture};
use crate::ghostty::Settings;
use crate::news::Told;
use crate::pane::{Link, PaneSignal, TerminalPane};
use crate::store::{Connection, Store, Trouble, state_of};
use crate::terminal;
use crate::theme::{self, Palette};

const SIDEBAR: u32 = 280;
const NARROWEST: u32 = 180;
const WIDEST: u32 = 560;
/// Terminals that stay ready while nobody sees them. The daemon has the content of all, so the others cost nothing here.
const MOST_HIDDEN: usize = 8;
/// Room for the buttons macOS draws into the title bar.
const BUTTONS: f32 = if cfg!(target_os = "macos") { 78.0 } else { 12.0 };
pub(crate) const BAR: f32 = 34.0;

actions!(
    killerwhale,
    [
        NewWorktree,
        RemoveWorktree,
        NewTerminal,
        StartAgent,
        CloseTab,
        SplitRight,
        SplitDown,
        NextPane,
        PreviousPane,
        NextTab,
        PreviousTab,
        Zoom,
        ToggleSidebar,
        OpenPalette,
        NextWaiting,
        GoBack,
        NextWorkspace,
        PreviousWorkspace,
        ShowAgents,
        AddProject,
        ShowArchives,
        NextDecision,
        NextChoice,
        PreviousChoice,
        Quit,
    ]
);

#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = killerwhale, no_json)]
pub struct SelectWorkspace(pub usize);

#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = killerwhale, no_json)]
pub struct SelectTab(pub usize);

const NUMBERS: [[&str; 3]; 9] = [
    ["cmd-1", "ctrl-1", "alt-1"],
    ["cmd-2", "ctrl-2", "alt-2"],
    ["cmd-3", "ctrl-3", "alt-3"],
    ["cmd-4", "ctrl-4", "alt-4"],
    ["cmd-5", "ctrl-5", "alt-5"],
    ["cmd-6", "ctrl-6", "alt-6"],
    ["cmd-7", "ctrl-7", "alt-7"],
    ["cmd-8", "ctrl-8", "alt-8"],
    ["cmd-9", "ctrl-9", "alt-9"],
];

/// The keys of Orca where it has some. On Linux, Ctrl with a letter belongs to the programs in the terminal.
pub fn bindings() -> Vec<KeyBinding> {
    fn bind(mac: &'static str, other: &'static str, action: impl Action) -> KeyBinding {
        KeyBinding::new(if cfg!(target_os = "macos") { mac } else { other }, action, None)
    }
    fn in_terminal(mac: &'static str, other: &'static str, action: impl Action) -> KeyBinding {
        KeyBinding::new(if cfg!(target_os = "macos") { mac } else { other }, action, Some(terminal::CONTEXT))
    }
    let mut all = vec![
        bind("cmd-n", "ctrl-shift-n", NewWorktree),
        bind("cmd-shift-backspace", "ctrl-shift-backspace", RemoveWorktree),
        bind("cmd-t", "ctrl-shift-t", NewTerminal),
        bind("cmd-alt-t", "ctrl-alt-t", StartAgent),
        bind("cmd-w", "ctrl-shift-w", CloseTab),
        bind("cmd-d", "ctrl-shift-d", SplitRight),
        bind("cmd-shift-d", "ctrl-alt-d", SplitDown),
        bind("cmd-]", "ctrl-shift-]", NextPane),
        bind("cmd-[", "ctrl-shift-[", PreviousPane),
        bind("ctrl-tab", "ctrl-tab", NextTab),
        bind("ctrl-shift-tab", "ctrl-shift-tab", PreviousTab),
        bind("cmd-shift-enter", "ctrl-shift-enter", Zoom),
        bind("cmd-b", "ctrl-shift-b", ToggleSidebar),
        bind("cmd-k", "ctrl-shift-k", OpenPalette),
        bind("cmd-j", "ctrl-shift-j", OpenPalette),
        bind("cmd-shift-u", "ctrl-shift-u", NextWaiting),
        bind("cmd-alt-u", "ctrl-alt-u", GoBack),
        bind("cmd-shift-down", "ctrl-shift-down", NextWorkspace),
        bind("cmd-shift-up", "ctrl-shift-up", PreviousWorkspace),
        bind("cmd-shift-a", "ctrl-alt-a", ShowAgents),
        bind("cmd-q", "ctrl-shift-q", Quit),
        KeyBinding::new("tab", NextChoice, Some("Dialog")),
        KeyBinding::new("shift-tab", PreviousChoice, Some("Dialog")),
        in_terminal("cmd-c", "ctrl-shift-c", terminal::Copy),
        in_terminal("cmd-v", "ctrl-shift-v", terminal::Paste),
        in_terminal("cmd-a", "ctrl-shift-a", terminal::SelectAll),
    ];
    for (nth, [cmd, ctrl, alt]) in NUMBERS.into_iter().enumerate() {
        all.push(bind(cmd, ctrl, SelectWorkspace(nth)));
        all.push(bind(ctrl, alt, SelectTab(nth)));
    }
    all
}

/// The border of the sidebar, while it is dragged.
struct SidebarEdge;

struct Pane {
    view: Entity<TerminalPane>,
    /// Which run of the terminal is shown.
    run: u64,
    /// Which connection to the daemon it was opened with.
    connection: u64,
    _signals: Subscription,
}

pub struct Shell {
    pub(crate) store: Entity<Store>,
    settings: Rc<Settings>,
    panes: HashMap<SessionId, Pane>,
    /// Shown last at the end.
    recent: VecDeque<SessionId>,
    pub(crate) modal: Option<Modal>,
    /// How many dialogs were opened, and when the last one was. Late answers belong to an earlier one.
    pub(crate) asked: u64,
    pub(crate) asked_at: Instant,
    /// Pictures of the owners of repositories. None while it is looked for, and when there is none.
    pub(crate) faces: HashMap<String, Option<Arc<Image>>>,
    pub(crate) trouble: Option<SharedString>,
    pub(crate) is_zoomed: bool,
    /// Where the tab that is being dragged would go.
    pub(crate) drop_at: Option<(GroupId, Option<Edge>)>,
    has_sidebar: bool,
    /// Where the user was before they went to an agent that waited.
    back: Option<SessionId>,
    connection: u64,
    was_live: bool,
    focus: FocusHandle,
    pub(crate) modal_focus: FocusHandle,
    /// The button that does something was chosen with the keyboard, in a dialog where Enter alone does nothing.
    pub(crate) is_chosen: bool,
    /// Terminals that were cut off and started again, with the run that was cut off and the connection it was tried with.
    /// A daemon that was ending has refused it, and the next one has not.
    brought_back: HashSet<(SessionId, Millis, u64)>,
    pub(crate) told: Told,
    /// Archive that is deleted by the next click.
    pub(crate) discarding: Option<ArchiveId>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Shell {
    pub fn new(store: Entity<Store>, settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        theme::apply(window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let subscriptions = vec![
            cx.observe_in(&store, window, |shell, _, window, cx| shell.follow(window, cx)),
            cx.subscribe(&store, |shell, _, trouble: &Trouble, cx| {
                shell.trouble = Some(trouble.0.message.clone().into());
                cx.notify();
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                theme::apply(window, cx);
                cx.notify();
            }),
            cx.observe_window_activation(window, |shell, window, cx| {
                if window.is_window_active() {
                    shell.take_back(|_, _| true, cx);
                }
                shell.notice(window, cx);
            }),
            // What had the keyboard is gone, for example with its tab. This is told in the middle of drawing, when nothing
            // can ask to be drawn again.
            cx.on_focus_lost(window, |_, window, cx| {
                cx.defer_in(window, |shell, window, cx| match shell.modal {
                    Some(_) => window.focus(&shell.modal_focus, cx),
                    None => shell.focus_tab(window, cx),
                });
            }),
            cx.observe_window_bounds(window, |shell, window, cx| shell.remember_place(window, cx)),
        ];
        Self {
            store,
            settings: Rc::new(settings),
            panes: HashMap::new(),
            recent: VecDeque::new(),
            modal: None,
            asked: 0,
            asked_at: Instant::now(),
            faces: HashMap::new(),
            trouble: None,
            is_zoomed: false,
            drop_at: None,
            has_sidebar: true,
            back: None,
            connection: 0,
            was_live: false,
            focus,
            modal_focus: cx.focus_handle(),
            is_chosen: false,
            brought_back: HashSet::new(),
            told: Told::default(),
            discarding: None,
            _subscriptions: subscriptions,
        }
    }

    /// The window fits a new state of the daemon.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_live = self.store.read(cx).connection == Connection::Live;
        if is_live && !self.was_live {
            self.connection += 1;
        }
        self.was_live = is_live;
        let store = self.store.read(cx);
        let runs: HashMap<_, _> = store.state.sessions.iter().map(|s| (s.id.clone(), s.started_at)).collect();
        if is_live {
            self.panes.retain(|id, _| runs.contains_key(id));
        }
        for (id, pane) in &mut self.panes {
            let run = runs.get(id).copied().unwrap_or(pane.run);
            let is_broken = matches!(pane.view.read(cx).link, Link::Broken(_));
            if is_live && (run != pane.run || (is_broken && pane.connection != self.connection)) {
                let is_new_run = run != pane.run;
                (pane.run, pane.connection) = (run, self.connection);
                pane.view.update(cx, |view, cx| view.open(is_new_run, cx));
            }
        }
        // Whoever has just seen the first tabs wants to type.
        if self.focus.is_focused(window) && self.modal.is_none() {
            self.focus_tab(window, cx);
        }
        self.bring_back(cx);
        self.look_for_faces(cx);
        self.notice_answered(cx);
        self.tell_news(window, cx);
        self.notice(window, cx);
        cx.notify();
    }

    /// Terminals that the end of the daemon has cut off go on as soon as somebody sees them, below their old output. All of
    /// them at once would start many agents that nobody needs now.
    fn bring_back(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if store.connection != Connection::Live {
            return;
        }
        let shown =
            store.layout().into_iter().flat_map(Layout::groups).filter_map(|group| match &group.visible()?.content {
                Content::Terminal(session) => Some(session),
                Content::Agents => None,
            });
        let known = |id: &SessionId| store.state.sessions.iter().find(|session| session.id == *id);
        let cut_off = shown.filter_map(known).filter(|session| store.can_go_on(session));
        let cut_off: Vec<_> =
            cut_off.map(|session| (session.id.clone(), session.started_at, self.connection)).collect();
        for run in cut_off {
            if self.brought_back.insert(run.clone()) {
                self.ask(Request::RestartSession { session: run.0, size: None }, cx);
            }
        }
    }

    /// Asks for the pictures of owners that are new here, one after the other.
    fn look_for_faces(&mut self, cx: &mut Context<Self>) {
        let Some(Faces(find)) = cx.try_global::<Faces>().cloned() else { return };
        let forges = self.store.read(cx).state.projects.iter().filter_map(|project| project.forge.as_ref());
        let mut owners: Vec<_> = forges.filter_map(owner_of).filter(|owner| !self.faces.contains_key(owner)).collect();
        owners.sort();
        owners.dedup();
        if owners.is_empty() {
            return;
        }
        self.faces.extend(owners.iter().map(|owner| (owner.clone(), None)));
        let (tell, found) = async_channel::unbounded();
        std::thread::spawn(move || {
            for owner in owners {
                let face = find(&owner).and_then(picture);
                // The window is gone.
                if tell.send_blocking((owner, face)).is_err() {
                    return;
                }
            }
        });
        cx.spawn(async move |shell, cx| {
            while let Ok((owner, face)) = found.recv().await {
                let kept = shell.update(cx, |shell, cx| {
                    shell.faces.insert(owner, face);
                    cx.notify();
                });
                if kept.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// What the terminal of a tab shows, for tests.
    pub fn link_of(&self, session: &SessionId, cx: &App) -> Option<Link> {
        self.panes.get(session).map(|pane| pane.view.read(cx).link.clone())
    }

    /// Finished work counts as seen when its terminal is in front of the user.
    fn notice(&self, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        let store = self.store.read(cx);
        let Some(Content::Terminal(shown)) = store.layout().and_then(|l| l.current()).map(|tab| &tab.content) else {
            return;
        };
        let seen = store.state.agents.iter().filter(|agent| agent.session.as_ref() == Some(shown)).cloned();
        for agent in seen.collect::<Vec<_>>() {
            self.see(&agent, cx);
        }
    }

    fn remember_place(&self, window: &Window, cx: &mut Context<Self>) {
        let bounds = window.bounds();
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "sizes of windows are small")]
        let place = WindowPlace {
            x: f32::from(bounds.origin.x) as i32,
            y: f32::from(bounds.origin.y) as i32,
            width: f32::from(bounds.size.width) as u32,
            height: f32::from(bounds.size.height) as u32,
        };
        self.store.update(cx, |store, cx| {
            if store.is_ready() && store.ui.bounds != Some(place) {
                store.ui.bounds = Some(place);
                store.save(cx);
            }
        });
    }

    /// The view of a terminal. Opens it when nobody has looked at it for a while.
    pub(crate) fn pane(
        &mut self,
        session: &SessionId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalPane> {
        self.recent.retain(|id| id != session);
        self.recent.push_back(session.clone());
        if let Some(pane) = self.panes.get(session) {
            return pane.view.clone();
        }
        let store = self.store.read(cx);
        let run = store.state.sessions.iter().find(|s| s.id == *session).map_or(0, |s| s.started_at);
        let (backend, settings) = (store.backend().clone(), self.settings.clone());
        let view = cx.new(|cx| TerminalPane::new(session.clone(), backend, settings, cx));
        let id = session.clone();
        let signals = cx.subscribe_in(&view, window, move |shell, _, signal, window, cx| match signal {
            PaneSignal::Ended { code, was_typed_into } => shell.ended(&id, *code, *was_typed_into, cx),
            PaneSignal::UnsafePaste(_) if shell.modal.is_some() => {}
            PaneSignal::UnsafePaste(text) => shell.ask_paste(id.clone(), text.clone(), window, cx),
        });
        let pane = Pane { view: view.clone(), run, connection: self.connection, _signals: signals };
        self.panes.insert(session.clone(), pane);
        view
    }

    /// Lets go of terminals nobody has looked at for long.
    fn forget_hidden(&mut self, shown: usize) {
        self.recent.retain(|id| self.panes.contains_key(id));
        while self.recent.len() > shown + MOST_HIDDEN {
            let Some(oldest) = self.recent.pop_front() else { return };
            self.panes.remove(&oldest);
        }
    }

    /// Behind all terminals.
    pub(crate) fn terminal_ground(&self) -> Hsla {
        terminal::hsla(self.settings.background.unwrap_or(BACKGROUND))
    }

    pub fn shown_panes(&self) -> usize {
        self.panes.len()
    }

    /// A shell the user has left needs no tab any more. What failed stays, with its last words, and so does a terminal
    /// that only a program has used, because somebody may still want to read it.
    fn ended(&mut self, session: &SessionId, code: Option<i32>, was_typed_into: bool, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let is_shell = store.state.sessions.iter().any(|s| s.id == *session && s.command.is_empty());
        if code == Some(0) && is_shell && was_typed_into {
            self.ask(Request::ForgetSession { session: session.clone() }, cx);
        }
        cx.notify();
    }

    pub(crate) fn ask(&self, request: Request, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.ask(request, cx));
    }

    pub(crate) fn terminal_shown(&self, cx: &App) -> Option<SessionId> {
        match &self.store.read(cx).layout()?.current()?.content {
            Content::Terminal(session) => Some(session.clone()),
            Content::Agents => None,
        }
    }

    /// Is a dialog open that waits for the user?
    pub fn is_asking(&self) -> bool {
        self.modal.as_ref().is_some_and(Modal::is_ready)
    }

    /// Shortcuts of the window do nothing while a dialog is open. What the user types belongs to it.
    fn unless_asked<A: 'static>(
        cx: &Context<Self>,
        does: impl Fn(&mut Self, &A, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |shell, action, window, cx| {
            if shell.modal.is_none() {
                does(shell, action, window, cx);
            }
        })
    }

    /// Gives the keyboard to the tab that is in front, unless a dialog has it.
    pub(crate) fn focus_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.is_some() {
            cx.notify();
            return;
        }
        let handle = match self.terminal_shown(cx) {
            Some(session) => self.pane(&session, window, cx).focus_handle(cx),
            None => self.focus.clone(),
        };
        window.focus(&handle, cx);
        self.notice(window, cx);
        cx.notify();
    }

    fn arrange(&mut self, change: impl FnOnce(&mut Layout), window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.change_layout(change, cx));
        self.focus_tab(window, cx);
    }

    fn open_tab(&mut self, content: Content, window: &mut Window, cx: &mut Context<Self>) {
        let open = |layout: &mut Layout| {
            layout.open(content);
        };
        self.arrange(open, window, cx);
    }

    /// Goes to the terminal of an agent.
    pub(crate) fn show_agent(&mut self, id: &AgentId, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let Some(agent) = store.state.agents.iter().find(|agent| agent.id == *id).cloned() else { return };
        self.see(&agent, cx);
        if let Some(session) = &agent.session {
            self.show_session(session, window, cx);
        }
    }

    pub(crate) fn show_session(&mut self, session: &SessionId, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let owner = store.state.sessions.iter().find(|s| s.id == *session).and_then(|s| s.workspace.clone());
        let Some(workspace) = owner else {
            self.trouble = Some("this terminal belongs to no workspace; add its folder as a project".into());
            cx.notify();
            return;
        };
        self.store.update(cx, |store, cx| store.select(&workspace, cx));
        self.open_tab(Content::Terminal(session.clone()), window, cx);
    }

    fn next_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.terminal_shown(cx);
        let store = self.store.read(cx);
        let Some(agent) = store.next_waiting(shown.as_ref()).map(|agent: &Agent| agent.id.clone()) else {
            // They come last, because one the user cannot answer yet would keep them from everything after it.
            self.next_decision(window, cx);
            return;
        };
        if self.back.is_none() {
            self.back = shown;
        }
        self.show_agent(&agent, window, cx);
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.back.take() {
            self.show_session(&session, window, cx);
        }
    }

    fn step_workspace(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let all = self.workspaces_in_order(cx);
        let at = all.iter().position(|id| store.ui.selected.as_ref() == Some(id));
        let next = match (at, step) {
            (Some(at), Step::Next) => at + 1,
            (Some(at), Step::Previous) => at + all.len() - 1,
            (None, _) => 0,
        };
        self.select_nth(next % all.len().max(1), window, cx);
    }

    /// As the sidebar shows them.
    fn workspaces_in_order(&self, cx: &App) -> Vec<WorkspaceId> {
        let store = self.store.read(cx);
        let shelves = store.shelves().into_iter().filter(|shelf| shelf.is_open).flat_map(|shelf| shelf.projects);
        let open = shelves.filter(|project| !store.ui.collapsed.contains(&project.id));
        let own = open.flat_map(|project| store.state.workspaces.iter().filter(|w| w.project == project.id));
        own.map(|workspace| workspace.id.clone()).collect()
    }

    fn select_nth(&mut self, nth: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.workspaces_in_order(cx).get(nth) {
            self.store.update(cx, |store, cx| store.select(id, cx));
            self.focus_tab(window, cx);
        }
    }

    pub(crate) fn add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options =
            PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Add project".into()) };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |shell, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            let _ = shell.update(cx, |shell, cx| {
                for path in paths {
                    // The daemon takes the repository the folder is in, and says so when there is none.
                    shell.ask(Request::AddProject { path, as_folder: false }, cx);
                }
            });
        })
        .detach();
    }

    /// Where something new in this window starts: beside what is shown.
    fn place(&self, cx: &App) -> Option<NewSession> {
        let workspace = self.store.read(cx).ui.selected.clone()?;
        Some(NewSession { dir: None, workspace: Some(workspace), command: Vec::new(), name: None, size: None })
    }

    pub(crate) fn new_terminal(&mut self, edge: Option<Edge>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = self.place(cx) else { return };
        self.open_new(Request::CreateSession(new), edge, window, cx);
    }

    pub(crate) fn start_agent(
        &mut self,
        kind: AgentKind,
        workspace: WorkspaceId,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new = NewAgent {
            kind,
            dir: None,
            workspace: Some(workspace),
            prompt,
            model: None,
            resume: None,
            name: None,
            size: None,
        };
        self.open_new(Request::StartAgent(new), None, window, cx);
    }

    fn open_new(&mut self, request: Request, edge: Option<Edge>, window: &mut Window, cx: &mut Context<Self>) {
        let (window, shell) = (window.window_handle(), cx.weak_entity());
        self.store.update(cx, |store, cx| {
            store.ask_then(request, cx, move |store, reply, cx| {
                let Reply::Session(session) = reply else { return };
                let (id, workspace) = (session.id.clone(), session.workspace.clone());
                // The state with the new terminal may arrive after this answer.
                if !store.state.sessions.iter().any(|s| s.id == id) {
                    store.state.sessions.push(session);
                }
                let Some(workspace) = workspace else { return };
                store.select(&workspace, cx);
                store.change_layout(
                    |layout| {
                        let content = Content::Terminal(id);
                        // It may have got a tab already, without being shown.
                        match edge {
                            Some(edge) => {
                                if let Some(tab) = layout.find(&content) {
                                    layout.close(tab);
                                }
                                layout.split(edge, content)
                            }
                            None => layout.open(content),
                        };
                    },
                    cx,
                );
                cx.defer(move |cx| {
                    let _ =
                        window.update(cx, |_, window, cx| shell.update(cx, |shell, cx| shell.focus_tab(window, cx)));
                });
            });
        });
    }

    fn title_bar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let place = store.selected().map(|workspace| {
            let project = store.state.projects.iter().find(|p| p.id == workspace.project).map(|p| p.name.clone());
            let branch = workspace.branch.clone().unwrap_or_default();
            (
                project.unwrap_or_default(),
                workspace.name.clone(),
                branch,
                workspace.path.as_path().display().to_string(),
            )
        });
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px(px(8.0))
                .py(px(3.0))
                .text_color(palette.dim)
                .hover(|style| style.text_color(palette.text).bg(palette.hover))
                .cursor_pointer()
                .child(label)
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.0))
            .h(px(BAR))
            .pl(px(BUTTONS))
            .pr(px(8.0))
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.line)
            .window_control_area(WindowControlArea::Drag)
            .when_some(place, |bar, (project, workspace, branch, path)| {
                bar.child(div().flex_none().text_color(palette.dim).child(project))
                    .child(div().flex_none().text_color(palette.faint).child("/"))
                    .child(div().flex_none().font_weight(gpui::FontWeight::SEMIBOLD).child(workspace.clone()))
                    .when(branch != workspace, |bar| bar.child(div().flex_none().text_color(palette.dim).child(branch)))
                    .child(div().min_w_0().truncate().text_size(px(11.0)).text_color(palette.faint).child(path))
            })
            .child(div().flex_1())
            .child(button("agents", "Agents").on_click(cx.listener(|shell, _, window, cx| {
                shell.open_tab(Content::Agents, window, cx);
            })))
            .child(button("start-agent", "+ Agent").on_click(cx.listener(|shell, _, window, cx| {
                shell.ask_agent(window, cx);
            })))
            .child(button("new-terminal", "+ Terminal").on_click(cx.listener(|shell, _, window, cx| {
                shell.new_terminal(None, window, cx);
            })))
    }

    fn status_bar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let count = |wanted: NodeState| store.state.agents.iter().filter(|agent| state_of(agent) == wanted).count();
        let counts = [
            (NodeState::NeedsYou, "waiting for you"),
            (NodeState::Failed, "failed"),
            (NodeState::Done, "done"),
            (NodeState::Working, "working"),
        ];
        let counts: Vec<_> = counts.into_iter().map(|(state, name)| (state, count(state), name)).collect();
        let questions = store.state.teams.decisions.len();
        let limits = self.limits(cx);
        let connection = match &store.connection {
            Connection::Live => None,
            Connection::Opening => Some("connecting\u{2026}".to_owned()),
            Connection::Lost(why) => Some(why.clone()),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(16.0))
            .h(px(24.0))
            .px(px(12.0))
            .bg(palette.panel)
            .border_t_1()
            .border_color(palette.line)
            .text_size(px(11.0))
            .text_color(palette.dim)
            // They may be cut off when the window is narrow, and what follows may not.
            .children((!limits.is_empty()).then(|| {
                div()
                    .flex()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(px(16.0))
                    .children(limits)
                    .child(div().flex_none().w(px(1.0)).h(px(12.0)).bg(palette.line))
            }))
            .children(connection.map(|text| div().text_color(palette.danger).child(text)))
            .children(counts.into_iter().filter(|(_, count, _)| *count > 0).map(|(state, count, name)| {
                div()
                    .id(name)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|shell, _, window, cx| shell.next_waiting(window, cx)))
                    .child(palette.mark(state))
                    .child(format!("{count} {name}"))
            }))
            .children((questions > 0).then(|| {
                let text = if questions == 1 { "1 question".to_owned() } else { format!("{questions} questions") };
                let item = div().id("questions").flex().flex_none().items_center().gap(px(6.0)).cursor_pointer();
                item.on_click(cx.listener(|shell, _, window, cx| shell.next_decision(window, cx)))
                    .child(palette.mark(NodeState::NeedsYou))
                    .child(text)
            }))
            .child(div().flex_1())
            .child(self.awake(cx))
    }

    /// Tells whether the computer may fall asleep. A click goes to the next choice.
    fn awake(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let awake = self.store.read(cx).state.awake;
        let (text, about, next) = match awake.mode {
            AwakeMode::Off => ("Sleep allowed", "The computer may fall asleep while agents work.", AwakeMode::Agents),
            AwakeMode::Agents => {
                ("Awake with agents", "The computer does not fall asleep while an agent works.", AwakeMode::Always)
            }
            AwakeMode::Always => {
                ("Always awake", "The computer does not fall asleep while killerwhale runs.", AwakeMode::Off)
            }
        };
        let lid = if cfg!(target_os = "macos") { " Closing the lid still lets it sleep." } else { "" };
        // The other mode holds nothing while no agent works.
        let is_refused = awake.mode == AwakeMode::Always && !awake.is_held;
        let refusal = if is_refused { " The system does not allow it at the moment." } else { "" };
        let about = format!("{about}{refusal}{lid} Click to change.");
        div()
            .id("awake")
            .flex_none()
            .cursor_pointer()
            .text_color(if awake.is_held { palette.text } else { palette.faint })
            .hover(|style| style.text_color(palette.text))
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(about.clone()).build(window, cx))
            .on_click(cx.listener(move |shell, _, _, cx| shell.ask(Request::StayAwake { mode: next }, cx)))
            .child(text)
    }

    /// Something above everything else that the user can act on.
    fn banner(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let is_lost = matches!(store.connection, Connection::Lost(_));
        let text = match (&store.connection, &self.trouble) {
            (Connection::Lost(why), _) => format!("Not connected: {why}").into(),
            (_, Some(trouble)) => trouble.clone(),
            _ => return None,
        };
        let action = div()
            .id("banner-action")
            .px(px(8.0))
            .border_1()
            .border_color(palette.line)
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover))
            .on_click(cx.listener(move |shell, _, _, cx| {
                if is_lost {
                    shell.store.read(cx).start_daemon();
                }
                shell.trouble = None;
                cx.notify();
            }))
            .child(if is_lost { "Start" } else { "Dismiss" });
        let banner = div().flex().flex_none().items_center().gap(px(10.0)).px(px(12.0)).py(px(6.0));
        let banner = banner.border_b_1().border_color(palette.line).bg(palette.panel);
        Some(banner.child(palette.mark(NodeState::Failed)).child(div().flex_1().min_w_0().child(text)).child(action))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let shown = self.store.read(cx).layout().map_or(0, |layout| layout.groups().len());
        let content = self.content(window, cx);
        self.forget_hidden(shown);
        let width = self.store.read(cx).ui.sidebar_width.unwrap_or(SIDEBAR).clamp(NARROWEST, WIDEST);
        #[expect(clippy::cast_precision_loss, reason = "at most a few hundred")]
        let width = px(width as f32);
        let sidebar = self.has_sidebar.then(|| {
            let edge = div()
                .id("sidebar-edge")
                .absolute()
                .top_0()
                .right(px(-3.0))
                .w(px(6.0))
                .h_full()
                .cursor_col_resize()
                .on_drag(SidebarEdge, |_, _, _, cx| cx.new(|_| Empty));
            let sidebar = div().relative().flex_none().w(width).h_full().bg(palette.panel);
            sidebar.border_r_1().border_color(palette.line).child(self.sidebar(cx)).child(edge)
        });
        div()
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(Self::unless_asked(cx, |shell, _: &NewWorktree, window, cx| {
                shell.new_worktree(None, window, cx)
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &RemoveWorktree, window, cx| {
                if let Some(id) = shell.store.read(cx).ui.selected.clone() {
                    shell.ask_removal(id, window, cx);
                }
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &NewTerminal, window, cx| {
                shell.new_terminal(None, window, cx)
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &StartAgent, window, cx| shell.ask_agent(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &CloseTab, window, cx| {
                let current = shell.store.read(cx).layout().and_then(|l| l.current()).map(|tab| tab.id);
                if let Some(tab) = current {
                    shell.close_tab(tab, window, cx);
                }
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &SplitRight, window, cx| {
                shell.new_terminal(Some(Edge::Right), window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &SplitDown, window, cx| {
                shell.new_terminal(Some(Edge::Down), window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &NextPane, window, cx| {
                shell.arrange(|layout| layout.step_group(Step::Next), window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &PreviousPane, window, cx| {
                shell.arrange(|layout| layout.step_group(Step::Previous), window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &NextTab, window, cx| {
                shell.arrange(|layout| layout.step_tab(Step::Next), window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &PreviousTab, window, cx| {
                shell.arrange(|layout| layout.step_tab(Step::Previous), window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, tab: &SelectTab, window, cx| {
                shell.arrange(|layout| layout.show_nth(tab.0), window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, nth: &SelectWorkspace, window, cx| {
                shell.select_nth(nth.0, window, cx)
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &NextWorkspace, window, cx| {
                shell.step_workspace(Step::Next, window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &PreviousWorkspace, window, cx| {
                shell.step_workspace(Step::Previous, window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &Zoom, _, cx| {
                shell.is_zoomed = !shell.is_zoomed;
                cx.notify();
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ToggleSidebar, _, cx| {
                shell.has_sidebar = !shell.has_sidebar;
                cx.notify();
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &OpenPalette, window, cx| shell.open_palette(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &NextWaiting, window, cx| shell.next_waiting(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &NextDecision, window, cx| shell.next_decision(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &GoBack, window, cx| shell.go_back(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowAgents, window, cx| {
                shell.open_tab(Content::Agents, window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &AddProject, window, cx| shell.add_project(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowArchives, window, cx| shell.show_archives(window, cx)))
            .on_drag_move(cx.listener(|shell, event: &DragMoveEvent<SidebarEdge>, _, cx| {
                let left = f32::from(event.event.position.x - event.bounds.origin.x).max(0.0);
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a place in the window")]
                let width = (left as u32).clamp(NARROWEST, WIDEST);
                shell.store.update(cx, |store, cx| {
                    store.ui.sidebar_width = Some(width);
                    store.save(cx);
                });
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.ground)
            .text_color(palette.text)
            .text_size(px(13.0))
            .font_family(theme::UI_FONT)
            .child(self.title_bar(cx))
            .children(self.banner(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .children(sidebar)
                    .child(div().flex_1().min_w_0().h_full().child(content)),
            )
            .child(self.status_bar(cx))
            .children(self.modal(cx))
    }
}
