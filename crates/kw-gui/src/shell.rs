//! The main window.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    Action, App, AppContext, Context, Div, DragMoveEvent, Empty, Entity, EntityId, FocusHandle, Focusable, Hsla, Image,
    InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Pixels, Render, ScrollHandle, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Subscription, Window, actions, div, px, relative,
};
use kw_app::api::{Failure, FailureKind, NewAgent, NewSession, Reply, Request};
use kw_core::absence::{Sign, Subject};
use kw_core::agent::Agent;
use kw_core::attendance::Entry;
use kw_core::awake::AwakeMode;
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, ArchiveId, ProjectId, SessionId, WorkspaceId};
use kw_core::languages::language_id;
use kw_core::layout::{Content, Edge, Group, GroupId, Layout, Step};
use kw_core::notes::{Note, describe};
use kw_core::project::{Millis, Project};
use kw_core::session::Session;
use kw_core::settings::FILE;
use kw_core::source_control::Scope;
use kw_core::ui::{Bounds as WindowPlace, EditStyle, ReviewStyle, Side, TerminalLook};
use kw_core::words::text;

use crate::changes::{ChangesPanel, ChangesSignal};
use crate::clash::Clash;
use crate::dialogs::{Briefing, Modal};
use crate::editor::{self, FileView};
use crate::explorer::Explorer;
use crate::faces::{Faces, owner_of, picture};
use crate::files::Files;
use crate::finder::{Finder, FinderSignal};
use crate::forms::Kept;
use crate::ghostty::{BACKGROUND, Places, Settings};
use crate::glance::{STANDINGS, decisions};
use crate::ground::Ground;
use crate::hooks::Reports;
use crate::languages::{Languages, Starter, touched};
use crate::link::off_thread;
use crate::merges::Merges;
use crate::motion;
use crate::notices::Permission;
use crate::open_files::{KnownNames, OpenFile};
use crate::outcomes::Outcomes;
use crate::overlay::{OpenChange, Overlay};
use crate::pane::{Link, PaneSignal, TerminalPane};
use crate::panes::HeldBorder;
use crate::review::{Review, ReviewSignal};
use crate::settings::Part;
use crate::sheet::Key;
use crate::shortcuts::Keys;
use crate::store::{Connection, HeldNotes, Store, Trouble, now, state_of};
use crate::terminal;
use crate::theme::{self, Palette, dp};
use crate::tour::{Spots, Stop};
use crate::trees::{Trees, TreesSignal};

const SIDEBAR: u32 = 280;
const NARROWEST: u32 = 180;
const WIDEST: u32 = 560;
const SIDE: u32 = 320;
/// The names and tools above the panel on the right need this much.
const NARROWEST_SIDE: u32 = 264;
/// Views of changes that stay ready. Each keeps the text of the files somebody has looked at.
const MOST_REVIEWS: usize = 3;
/// Terminals that stay ready while nobody sees them. The daemon has the content of all, so the others cost nothing here.
const MOST_HIDDEN: usize = 8;
/// Room for the buttons macOS draws into the title bar.
pub(crate) const BUTTONS: f32 = if cfg!(target_os = "macos") { 78.0 } else { 12.0 };
pub(crate) const BAR: f32 = 34.0;
/// The content is a sheet that lies a step higher than what is around it, with this much space at its sides.
pub(crate) const GAP: Pixels = px(6.0);

actions!(
    killerwhale,
    [
        NewWorktree,
        RemoveWorktree,
        RemoveProject,
        NewTerminal,
        StartAgent,
        CloseTab,
        ReopenTab,
        SplitRight,
        SplitDown,
        NextPane,
        PreviousPane,
        NextTab,
        PreviousTab,
        Zoom,
        ToggleSidebar,
        TogglePanel,
        LargerText,
        SmallerText,
        UsualText,
        OpenPalette,
        NextWaiting,
        GoBack,
        ShowNews,
        NextNews,
        NextWorkspace,
        PreviousWorkspace,
        ShowAgents,
        ShowMerges,
        ShowAllWorktrees,
        CheckWorktree,
        ShowTurns,
        ShowCosts,
        /// All usage limits, in a panel above the status bar.
        ShowLimits,
        HandOver,
        SetCheck,
        AddProject,
        ShowArchives,
        ChangeLook,
        SetUp,
        ShowAround,
        ShowPermissions,
        ShowHooks,
        ShowKeys,
        ShowSettings,
        CheckNewVersion,
        ShowBackups,
        OpenSettings,
        ToggleChanges,
        ReviewChanges,
        ReviewBranch,
        ReviewClasses,
        ShowFiles,
        SearchFiles,
        OpenFileByName,
        GoToSymbol,
        SaveAll,
        TogglePreviewFirst,
        ToggleWebPictures,
        ToggleSaveAlone,
        ToggleMenuBar,
        ToggleNewVersions,
        ToggleServers,
        ToggleComebacks,
        RestartServers,
        NextDecision,
        NextChoice,
        PreviousChoice,
        NextRow,
        /// To the right.
        NextValue,
        PreviousValue,
        PreviousRow,
        Quit,
    ]
);

#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = killerwhale, no_json)]
pub struct StartWithNotes(pub WorkspaceId);

#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = killerwhale, no_json)]
pub struct SelectWorkspace(pub usize);

#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = killerwhale, no_json)]
pub struct SelectTab(pub usize);

const MINUTE: Duration = Duration::from_secs(60);

/// What a terminal needs to be of use. The usual sidebar still fits beside it in the smallest window.
const LEAST_CONTENT: f32 = 354.0;

/// Of what lies over the content, so that its edge can be seen and moved also with large text.
const OVER: gpui::DefiniteLength = gpui::DefiniteLength::Fraction(0.95);
/// In a narrower window the numbers in the status bar stand without words.
const ROOM_FOR_WORDS: f32 = 480.0;
/// In a narrower window the usage limits in the status bar are only numbers.
const ROOM_FOR_LIMITS: f32 = 900.0;

/// Widths are kept as they are at the usual size of the text, and grow with it.
fn pixels(width: u32, cx: &App) -> Pixels {
    #[expect(clippy::cast_precision_loss, reason = "at most a few hundred")]
    let width = width.clamp(NARROWEST, WIDEST) as f32;
    theme::pixels(width, cx)
}

/// Settings that views had when they were last told.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Followed {
    wraps: bool,
    review: ReviewStyle,
    problems: Vec<String>,
    /// Why the settings are not backed up, when that does not pass by itself.
    backup: Option<String>,
}

/// Which panels have room beside the content. The others lie over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fits {
    sidebar: bool,
    side: bool,
}

impl Fits {
    /// The sidebar goes first: whoever has opened the other panel works with it now.
    fn new(window: Pixels, sidebar: Pixels, side: Option<Pixels>, least: Pixels) -> Self {
        let left = window - side.unwrap_or_default() - GAP;
        // The sheet has a margin at the left, too, when the sidebar is not there.
        Self { sidebar: left - sidebar >= least, side: left - GAP >= least }
    }
}

/// Lies around the sheet of the content and covers its corners. What is on it is cut off only in straight lines.
fn rounded_off(palette: Palette) -> Div {
    /// Enough to cover a corner, and less than there is around the sheet.
    const WIDTH: Pixels = px(5.0);
    let frame = div().absolute().top(-WIDTH).left(-WIDTH).right(-WIDTH).bottom(-WIDTH);
    frame.border(WIDTH).border_color(palette.sunken).rounded(theme::ROUND_LARGE + WIDTH)
}

/// Is the first one to get narrower when there is little room.
pub(crate) fn gives_way(part: Div) -> Div {
    part.min_w_0().flex_shrink(1000.0)
}

/// The border of the sidebar, while it is dragged.
struct SidebarEdge;

/// The border of the panel on the right, while it is dragged.
struct SideEdge;

pub(crate) struct OpenReview {
    pub(crate) workspace: WorkspaceId,
    scope: Scope,
    pub(crate) view: Entity<Review>,
    _signals: Subscription,
}

pub(crate) struct Pane {
    pub(crate) view: Entity<TerminalPane>,
    /// Which run of the terminal is shown.
    run: u64,
    /// Which connection to the daemon it was opened with.
    connection: u64,
    _signals: Subscription,
}

pub struct Shell {
    pub(crate) store: Entity<Store>,
    /// Of the terminals, with what the user has changed here.
    pub(crate) settings: Rc<Settings>,
    /// As their Ghostty has them, and where that keeps its files.
    pub(crate) ghostty: Settings,
    pub(crate) places: Rc<Places>,
    pub(crate) agents_ground: Ground,
    /// Between terminals.
    pub(crate) held_border: Option<HeldBorder>,
    /// What was changed when `settings` were made.
    pub(crate) look: TerminalLook,
    /// Whoever is new here has been asked their questions, or need not be.
    pub(crate) is_welcomed: bool,
    /// Had no project when they came, or has taken the last one away.
    pub(crate) is_new_here: bool,
    /// Parts of the window that somebody new is shown, as they are drawn, and those of the last frame.
    pub(crate) spots: Spots,
    pub(crate) stops: Vec<Stop>,
    /// Until when nobody may ask for the limits, and a timer is set for it.
    pub(crate) limits_held_until: Option<Millis>,
    /// The panel with all limits is open.
    pub(crate) shows_limits: bool,
    /// A project that was just added, and is opened when its folder is known here.
    pub(crate) awaited: Option<ProjectId>,
    /// Was added, to a group or none, and is not there in the list yet.
    added: Option<(ProjectId, Option<String>)>,
    pub(crate) projects_scroll: ScrollHandle,
    pub(crate) panes: HashMap<SessionId, Pane>,
    trees: Entity<Trees>,
    pub(crate) outcomes: Entity<Outcomes>,
    pub(crate) merges: Entity<Merges>,
    pub(crate) overlay: Entity<Overlay>,
    /// Shown instead of the order.
    pub(crate) clash: Option<Clash>,
    pub(crate) changes: Entity<ChangesPanel>,
    pub(crate) files: Entity<Files>,
    pub(crate) explorer: Entity<Explorer>,
    pub(crate) finder: Entity<Finder>,
    /// Looked at last at the end.
    pub(crate) files_open: Vec<OpenFile>,
    pub(crate) names: KnownNames,
    pub(crate) languages: Entity<Languages>,
    /// The view of a file that was in front last.
    pub(crate) consulted: Option<EntityId>,
    /// What was not committed at the last look, to find out which files somebody has changed.
    stamps: (Option<WorkspaceId>, HashMap<PathBuf, u64>),
    /// The file that the explorer was opened at.
    pub(crate) revealed: Option<(WorkspaceId, PathBuf)>,
    /// Looked at last at the end.
    pub(crate) reviews: Vec<OpenReview>,
    /// Shown last at the end.
    recent: VecDeque<SessionId>,
    /// Terminals that rang while they were behind others, until somebody looks.
    pub(crate) rang: HashSet<SessionId>,
    pub(crate) modal: Option<Modal>,
    pub(crate) kept: Kept,
    /// How many dialogs were opened, and when the last one was. Late answers belong to an earlier one.
    pub(crate) asked: u64,
    pub(crate) asked_at: Instant,
    pub(crate) reports: Reports,
    followed: Followed,
    /// To show notifications.
    pub(crate) permission: Permission,
    pub(crate) keys: Keys,
    /// Pictures of the owners of repositories. None while it is looked for, and when there is none.
    pub(crate) faces: HashMap<String, Option<Arc<Image>>>,
    pub(crate) trouble: Option<SharedString>,
    pub(crate) is_zoomed: bool,
    /// Where the tab that is being dragged would go.
    pub(crate) drop_at: Option<(GroupId, Option<Edge>)>,
    /// The user wants it.
    pub(crate) has_sidebar: bool,
    /// There is no room for it beside the content, and the user looks at it for a moment.
    pub(crate) is_sidebar_over: bool,
    /// Asks the system whether the user wants less motion. Nothing moves before somebody told how to ask.
    asks_motion: Option<fn() -> bool>,
    moves: bool,
    /// Draws the marks of working agents again and again.
    breathing: Option<gpui::Task<()>>,
    /// Where the user was before they went to an agent that waited.
    back: Option<SessionId>,
    /// In percent, as the window has it now.
    pub(crate) text_size: u16,
    connection: u64,
    was_live: bool,
    focus: FocusHandle,
    pub(crate) modal_focus: FocusHandle,
    pub(crate) modal_scroll: ScrollHandle,
    /// The button that does something was chosen with the keyboard, in a dialog where Enter alone does nothing.
    pub(crate) is_chosen: bool,
    /// Terminals that were cut off and started again, with the run that was cut off and the connection it was tried with.
    /// A daemon that was ending has refused it, and the next one has not.
    brought_back: HashSet<(SessionId, Millis, u64)>,
    /// Archive that is deleted by the next click.
    pub(crate) discarding: Option<ArchiveId>,
    /// Counts how far the user moved through the return, so that late answers for an older step are ignored.
    pub(crate) news_travel: u64,
    /// The entry that could not open on this walk's last attempt, so the next step leaves it behind.
    pub(crate) news_failed: Option<Entry>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Some desktops on Linux have no dialog to choose a folder.
pub(crate) fn no_dialog(error: &dyn std::fmt::Display) -> String {
    t!(
        "The system shows no dialog for folders ({error}). `kw project add <folder>` in a terminal adds one, too.",
        error = error
    )
}

/// Shows a terminal the daemon started even when the request failed afterwards. False when it belongs to no workspace.
fn reveal_session(store: &mut Store, session: Session, edge: Option<Edge>, cx: &mut Context<Store>) -> bool {
    let (id, workspace) = (session.id.clone(), session.workspace.clone());
    // The state with the new terminal may arrive after this answer.
    if !store.state.sessions.iter().any(|s| s.id == id) {
        store.state.sessions.push(session);
    }
    let Some(workspace) = workspace else { return false };
    store.select(&workspace, cx);
    store.change_layout(
        |layout| {
            let content = Content::Terminal(id.clone());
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
    true
}

impl Shell {
    pub fn new(
        store: Entity<Store>,
        settings: Settings,
        starter: Arc<dyn Starter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        theme::apply(window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let backend = store.read(cx).backend().clone();
        let trees = cx.new(|_| Trees::new(backend.clone()));
        let files = cx.new(|_| Files::new(backend));
        let explorer = cx.new(|cx| Explorer::new(store.clone(), files.clone(), trees.clone(), cx));
        let finder = cx.new(|cx| Finder::new(store.clone(), files.clone(), window, cx));
        let languages = cx.new(|_| Languages::new(starter));
        let shell = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            // A shell that is gone has nothing to lose.
            shell.update(cx, |shell, cx| shell.may_close(window, cx)).unwrap_or(true)
        });
        let outcomes = cx.new(|cx| Outcomes::new(store.clone(), cx));
        let merges = cx.new(|cx| Merges::new(store.clone(), cx));
        let overlay = cx.new(|cx| Overlay::new(store.clone(), cx));
        let changes = cx.new(|cx| ChangesPanel::new(store.clone(), trees.clone(), outcomes.clone(), window, cx));
        let subscriptions = vec![
            cx.observe(&trees, |shell, _, cx| shell.follow_tree(cx)),
            cx.subscribe(&trees, |shell, _, TreesSignal::Polled(workspace), cx| {
                shell.poll_pinned(workspace, cx);
            }),
            cx.subscribe_in(&changes, window, |shell, _, signal, window, cx| match signal {
                ChangesSignal::Review(file) => shell.review(Scope::Uncommitted, file.clone(), window, cx),
                ChangesSignal::Discard(workspace, files) => {
                    shell.ask_discard(workspace.clone(), files.clone(), window, cx);
                }
                ChangesSignal::Open(path) => shell.open_file(path.clone(), true, None, window, cx),
                ChangesSignal::ReviewBranch => shell.review_branch(window, cx),
                ChangesSignal::CreatePull(workspace) => shell.ask_pull(workspace.clone(), window, cx),
            }),
            cx.observe(&outcomes, |_, _, cx| cx.notify()),
            cx.observe(&merges, |_, _, cx| cx.notify()),
            cx.subscribe_in(&overlay, window, |shell, _, change, window, cx| shell.show_change(change, window, cx)),
            cx.subscribe_in(&explorer, window, |shell, _, signal, window, cx| shell.explored(signal, window, cx)),
            // Other folders may be open now.
            cx.observe(&explorer, |shell, _, cx| shell.watch_files(cx)),
            cx.subscribe_in(&finder, window, |shell, _, FinderSignal::Open { path, goal }, window, cx| {
                shell.open_file(path.clone(), false, Some(*goal), window, cx);
            }),
            cx.observe_in(&store, window, |shell, _, window, cx| {
                shell.check_held_border(cx);
                shell.follow_ends(cx);
                shell.follow(window, cx);
            }),
            cx.subscribe(&store, |shell, _, trouble: &Trouble, cx| {
                shell.trouble = Some(trouble.0.message.clone().into());
                cx.notify();
            }),
            cx.observe_window_appearance(window, |shell, window, cx| {
                theme::apply(window, cx);
                shell.read_ghostty(Palette::get(cx).is_dark, cx);
                cx.notify();
            }),
            cx.observe_window_activation(window, |shell, window, cx| {
                let is_active = window.is_window_active();
                // Another application may be told that the button is let go of.
                if !is_active {
                    shell.let_go_of_border(cx);
                }
                shell.store.update(cx, |store, cx| {
                    store.watch(is_active, cx);
                    store.note(if is_active { Sign::Front } else { Sign::Back }, now(), cx);
                });
                shell.trees.update(cx, |trees, cx| trees.set_active(is_active, cx));
                shell.outcomes.update(cx, |outcomes, cx| outcomes.set_active(is_active, cx));
                shell.files.update(cx, |files, cx| files.set_active(is_active, cx));
                shell.overlay.update(cx, |all, cx| all.set_active(is_active, cx));
                if is_active {
                    shell.ask_motion(cx);
                    shell.read_ghostty(Palette::get(cx).is_dark, cx);
                    shell.look_at_permissions_again(cx);
                    shell.look_at_notices(window, cx);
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
            // The application can go on without a window.
            cx.on_release(|shell, cx| {
                shell.keep_held_border(cx);
                shell.store.update(cx, |store, cx| {
                    store.cancel_all_start_deliveries();
                    store.watch(false, cx);
                    store.note(Sign::Closed, now(), cx);
                });
            }),
            Self::listen_to_keys(window, cx),
            cx.on_app_quit(|shell, cx| {
                shell.keep_held_border(cx);
                shell.keep_review_drafts(cx);
                for open in &shell.files_open {
                    open.view.update(cx, FileView::keep_draft);
                }
                shell.store.update(cx, |store, cx| {
                    store.cancel_all_start_deliveries();
                    store.note(Sign::Closed, now(), cx);
                    store.save_now();
                });
                std::future::ready(())
            }),
        ];
        let is_active = window.is_window_active();
        store.update(cx, |store, cx| {
            store.watch(is_active, cx);
            store.note(if is_active { Sign::Front } else { Sign::Back }, now(), cx);
        });
        cx.defer_in(window, Self::look_at_notices);
        // Times go on while nothing else changes.
        cx.spawn(async move |shell, cx| {
            loop {
                cx.background_executor().timer(MINUTE).await;
                if shell.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            store,
            settings: Rc::new(settings.clone()),
            ghostty: settings,
            places: Rc::default(),
            agents_ground: Ground::default(),
            held_border: None,
            look: TerminalLook::default(),
            is_welcomed: false,
            is_new_here: false,
            spots: Spots::default(),
            stops: Vec::new(),
            limits_held_until: None,
            shows_limits: false,
            awaited: None,
            added: None,
            projects_scroll: ScrollHandle::new(),
            panes: HashMap::new(),
            trees,
            outcomes,
            merges,
            overlay,
            clash: None,
            changes,
            files,
            explorer,
            finder,
            files_open: Vec::new(),
            names: None,
            languages,
            consulted: None,
            stamps: (None, HashMap::new()),
            revealed: None,
            reviews: Vec::new(),
            // Whatever the last window has set counts for all, so a new one sets its own in any case.
            text_size: 0,
            recent: VecDeque::new(),
            rang: HashSet::new(),
            modal: None,
            kept: Kept::default(),
            asked: 0,
            asked_at: Instant::now(),
            reports: Reports::default(),
            followed: Followed::default(),
            permission: Permission::default(),
            keys: Keys::default(),
            faces: HashMap::new(),
            trouble: None,
            is_zoomed: false,
            drop_at: None,
            has_sidebar: true,
            is_sidebar_over: false,
            asks_motion: None,
            moves: false,
            breathing: None,
            back: None,
            connection: 0,
            was_live: false,
            focus,
            modal_focus: cx.focus_handle(),
            modal_scroll: ScrollHandle::new(),
            is_chosen: false,
            brought_back: HashSet::new(),
            discarding: None,
            news_travel: 0,
            news_failed: None,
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
        if let Some(until) = self.store.read(cx).state.limits_held_until {
            self.hold_limits(until, cx);
        }
        let store = self.store.read(cx);
        let runs: HashMap<_, _> = store.state.sessions.iter().map(|s| (s.id.clone(), s.started_at)).collect();
        if is_live {
            self.panes.retain(|id, _| runs.contains_key(id));
            self.rang.retain(|id| runs.contains_key(id));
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
        let groups = self.store.read(cx).layout().into_iter().flat_map(Layout::groups);
        let shown: Vec<_> = groups.filter_map(|group| Some(&group.visible()?.content)).collect();
        let (shows_merges, shows_all) = (shown.contains(&&Content::Merges), shown.contains(&&Content::Overlay));
        self.merges.update(cx, |merges, cx| merges.show(shows_merges, cx));
        self.overlay.update(cx, |all, cx| all.show(shows_all, cx));
        self.mark_review_views(cx);
        // A view without a tab is not kept in memory.
        let layouts = &self.store.read(cx).ui.layouts;
        let has_tab = |open: &OpenReview| {
            let tabs = layouts.get(&open.workspace).into_iter().flat_map(Layout::tabs);
            tabs.into_iter().any(|tab| matches!(&tab.content, Content::Review(scope) if *scope == open.scope))
        };
        self.reviews.retain(|open| has_tab(open) || open.view.read(cx).has_held_draft(cx));
        self.forget_files(cx);
        self.reveal_shown(cx);
        if self.store.read(cx).is_ready() {
            let asks = self.store.read(cx).settings.edit.asks_servers;
            if self.languages.read(cx).is_on() != asks {
                self.languages.update(cx, |languages, cx| languages.set_on(asks, cx));
                self.consulted = None;
            }
            self.consult_shown(cx);
            let workspaces = &self.store.read(cx).state.workspaces;
            let known: HashSet<_> = workspaces.iter().map(|workspace| workspace.id.clone()).collect();
            self.files.update(cx, |files, _| files.keep(|workspace| known.contains(workspace)));
        }
        if self.store.read(cx).settings.terminal != self.look {
            self.wear(cx);
        }
        self.follow_text_size(window, cx);
        self.follow_settings(window, cx);
        self.enter_awaited(window, cx);
        self.reveal_added(cx);
        self.welcome_new_user(window, cx);
        self.look_before_telling(window, cx);
        self.show_around_new_user(window, cx);
        // Whoever has just seen the first tabs wants to type.
        if self.focus.is_focused(window) && self.modal.is_none() {
            self.focus_tab(window, cx);
        }
        self.bring_back(cx);
        self.look_for_faces(cx);
        self.notice_answered(cx);
        self.notice(window, cx);
        cx.notify();
    }

    fn change_edit(&self, change: impl FnOnce(&mut EditStyle), cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.change_settings(|settings| change(&mut settings.edit), cx));
    }

    fn wear_style(&self, style: ReviewStyle, cx: &mut Context<Self>) {
        for open in &self.reviews {
            open.view.update(cx, |view, cx| view.style(|own| *own = style, cx));
        }
        self.overlay.update(cx, |all, cx| all.sync_shows_classes(style.shows_classes, cx));
        self.follow_clash_style(style, cx);
    }

    /// A view of changes has its new style already. When that was refused, it would be written with the next change.
    /// Whether it shows lines or classes stays, because a click on a line of a file must lead there all the same.
    pub(crate) fn keep_style(&self, cx: &mut Context<Self>) {
        if self.may_set(cx) {
            return;
        }
        let saved = self.store.read(cx).settings.review;
        for open in &self.reviews {
            let keep = |own: &mut ReviewStyle| *own = ReviewStyle { shows_classes: own.shows_classes, ..saved };
            open.view.update(cx, |view, cx| view.style(keep, cx));
        }
        self.follow_clash_style(saved, cx);
    }

    /// Somebody may have changed them in the file, too.
    fn follow_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_keys(cx);
        let store = self.store.read(cx);
        let settings = &store.settings;
        let now = Followed {
            wraps: settings.edit.wraps,
            review: settings.review,
            problems: store.state.settings.problems.iter().chain(&self.keys.problems).cloned().collect(),
            backup: store.state.backup.trouble.clone().filter(|_| store.state.backup.needs_user),
        };
        if now == self.followed {
            return;
        }
        let before = std::mem::replace(&mut self.followed, now.clone());
        if before.wraps != now.wraps {
            for open in &self.files_open {
                open.view.update(cx, |view, cx| view.set_wraps(now.wraps, window, cx));
            }
        }
        if before.review != now.review {
            self.wear_style(now.review, cx);
        }
        if before.problems != now.problems
            && let Some(first) = now.problems.first()
        {
            self.trouble = Some(format!("{FILE}: {first}").into());
        }
        if before.backup != now.backup
            && let Some(why) = now.backup
        {
            self.trouble = Some(t!("The settings are not backed up any more: {why}", why = why).into());
        }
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
                Content::Agents | Content::Merges | Content::Overlay | Content::Review(_) | Content::File(_) => None,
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

    pub(crate) fn all_panes(&self) -> Vec<Entity<TerminalPane>> {
        self.panes.values().map(|pane| pane.view.clone()).collect()
    }

    /// What the terminal of a tab shows, for tests.
    pub fn link_of(&self, session: &SessionId, cx: &App) -> Option<Link> {
        self.panes.get(session).map(|pane| pane.view.read(cx).link.clone())
    }

    /// Has the tab of this terminal a bell? For tests.
    pub fn has_rung(&self, session: &SessionId) -> bool {
        self.rang.contains(session)
    }

    /// Finished work counts as seen when its terminal is in front of the user.
    pub(crate) fn notice(&self, window: &Window, cx: &mut Context<Self>) {
        // One that is in front of a locked screen, or of nobody, has shown it to nobody.
        if !window.is_window_active() || !self.store.read(cx).attendance.is_there(now()) {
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
        self.rang.remove(session);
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
            PaneSignal::Open(target) => shell.open_target(&id, target, window, cx),
            PaneSignal::Rang => shell.ring(&id, cx),
            PaneSignal::UnsafePaste(_) if shell.modal.is_some() => {}
            PaneSignal::UnsafePaste(text) => shell.ask_paste(id.clone(), text.clone(), window, cx),
        });
        let pane = Pane { view: view.clone(), run, connection: self.connection, _signals: signals };
        self.panes.insert(session.clone(), pane);
        view
    }

    fn ring(&mut self, session: &SessionId, cx: &mut Context<Self>) {
        let content = Content::Terminal(session.clone());
        let layout = self.store.read(cx).layout();
        let mut shown = layout.into_iter().flat_map(Layout::groups).filter_map(Group::visible);
        if !shown.any(|tab| tab.content == content) && self.rang.insert(session.clone()) {
            cx.notify();
        }
    }

    /// The view of some changes of the selected workspace.
    pub(crate) fn review_of(&mut self, scope: &Scope, cx: &mut Context<Self>) -> Option<Entity<Review>> {
        let workspace = self.store.read(cx).selected()?.id.clone();
        let is_it = |open: &OpenReview| open.workspace == workspace && open.scope == *scope;
        if let Some(at) = self.reviews.iter().position(is_it) {
            let open = self.reviews.remove(at);
            let view = open.view.clone();
            self.reviews.push(open);
            return Some(view);
        }
        let (store, style) = (self.store.clone(), self.store.read(cx).settings.review);
        let font = terminal::font(&self.settings, cx);
        let view = cx.new(|cx| Review::new(workspace.clone(), scope.clone(), store, style, font, cx));
        let signals = cx.subscribe(&view, |shell, _, signal, cx| {
            if let ReviewSignal::Styled(style) = signal {
                shell.store.update(cx, |store, cx| store.change_settings(|settings| settings.review = *style, cx));
                shell.keep_style(cx);
                // The title bar says what is in front.
                cx.notify();
            }
        });
        self.reviews.push(OpenReview { workspace, scope: scope.clone(), view: view.clone(), _signals: signals });
        if self.reviews.len() > MOST_REVIEWS
            && let Some(at) = self.reviews.iter().position(|open| !open.view.read(cx).has_held_draft(cx))
        {
            self.reviews.remove(at);
        }
        self.follow_tree(cx);
        Some(view)
    }

    /// Has git told what changed in the selected workspace?
    pub fn knows_changes(&self, cx: &App) -> bool {
        let selected = self.store.read(cx).selected();
        selected.and_then(|workspace| self.trees.read(cx).of(&workspace.id)).is_some_and(|known| known.tree.is_some())
    }

    /// Is it known what came of the selected workspace, also on GitHub?
    pub fn knows_outcome(&self, cx: &App) -> bool {
        let outcomes = self.outcomes.read(cx);
        let selected = self.store.read(cx).selected();
        selected.is_some_and(|it| outcomes.digest(&it.id).is_some() && outcomes.pull(&it.id).is_some())
    }

    fn mark_review_views(&mut self, cx: &mut Context<Self>) {
        let (selected, project, shown) = {
            let store = self.store.read(cx);
            let selected = store.selected().map(|workspace| workspace.id.clone());
            let project = store.selected().map(|workspace| workspace.project.clone());
            let shown: Vec<_> = store
                .layout()
                .into_iter()
                .flat_map(Layout::groups)
                .filter_map(|group| Some(group.visible()?.content.clone()))
                .collect();
            (selected, project, shown)
        };
        for open in &self.reviews {
            let in_view = selected.as_ref() == Some(&open.workspace)
                && shown.iter().any(|content| matches!(content, Content::Review(scope) if *scope == open.scope));
            open.view.update(cx, |view, cx| view.set_in_view(in_view, cx));
        }
        let merges = shown.iter().any(|content| matches!(content, Content::Merges));
        let clash_sides: Vec<_> = self
            .clash
            .iter()
            .flat_map(|clash| {
                let in_view = merges && project.as_ref() == Some(&clash.project);
                clash.sides().map(move |(workspace, review)| (workspace.clone(), review.clone(), in_view))
            })
            .collect();
        for (workspace, review, in_view) in clash_sides {
            let was = review.read(cx).is_in_view();
            review.update(cx, |view, cx| view.set_in_view(in_view, cx));
            if in_view && !was {
                let (tree, error) = self
                    .trees
                    .read(cx)
                    .of(&workspace)
                    .map_or((None, None), |known| (known.tree.clone(), known.error.clone()));
                if let Some(tree) = tree {
                    review.update(cx, |view, cx| view.follow(&tree, cx));
                }
                if let Some(why) = error {
                    review.update(cx, |view, cx| view.follow_failed(why, cx));
                }
            }
        }
    }

    fn poll_pinned(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        for open in &self.reviews {
            if open.workspace == *workspace {
                open.view.update(cx, |view, cx| view.poll_pinned(cx));
            }
        }
        if let Some(clash) = &self.clash {
            for (side, review) in clash.sides() {
                if side == workspace {
                    review.update(cx, |view, cx| view.poll_pinned(cx));
                }
            }
        }
    }

    /// Hands the newest state of the working tree to the views of its changes.
    pub(crate) fn follow_tree(&mut self, cx: &mut Context<Self>) {
        self.tell_changes(cx);
        self.mark_review_views(cx);
        for open in &self.reviews {
            let (tree, error) = self
                .trees
                .read(cx)
                .of(&open.workspace)
                .map_or((None, None), |known| (known.tree.clone(), known.error.clone()));
            if let Some(tree) = tree {
                open.view.update(cx, |view, cx| view.follow(&tree, cx));
            }
            if let Some(why) = error {
                open.view.update(cx, |view, cx| view.follow_failed(why, cx));
            }
        }
        let sides: Vec<_> = self
            .clash
            .iter()
            .flat_map(|clash| clash.sides().map(|(workspace, review)| (workspace.clone(), review.clone())))
            .collect();
        for (workspace, review) in sides {
            if !review.read(cx).is_in_view() {
                continue;
            }
            let (tree, error) = self
                .trees
                .read(cx)
                .of(&workspace)
                .map_or((None, None), |known| (known.tree.clone(), known.error.clone()));
            if let Some(tree) = tree {
                review.update(cx, |view, cx| view.follow(&tree, cx));
            }
            if let Some(why) = error {
                review.update(cx, |view, cx| view.follow_failed(why, cx));
            }
        }
    }

    /// Language servers hear which files agents and others have written.
    fn tell_changes(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected() else { return };
        let (id, root) = (Some(workspace.id.clone()), workspace.path.clone());
        let tree = self.trees.read(cx).of(&workspace.id).and_then(|known| known.tree.clone());
        let Some(tree) = tree else { return };
        let stamps = tree.files.iter().map(|file| (file.path.clone(), file.stamp)).collect();
        let (known, old) = std::mem::replace(&mut self.stamps, (id, stamps));
        // Nothing is known about the time before the first look.
        if known == self.stamps.0 {
            let touched = touched(&old, &self.stamps.1);
            self.languages.update(cx, |languages, _| languages.changed_on_disk(root.as_path(), &touched));
        }
    }

    /// Saves the notes of the open conflict comparison, marking held ones unverified.
    pub(crate) fn keep_clash_drafts(&mut self, cx: &mut Context<Self>) {
        if let Some(clash) = &self.clash {
            for review in clash.reviews() {
                review.update(cx, |review, cx| review.keep_draft(cx));
            }
        }
    }

    /// Saves the open notes of one review tab before its tab goes away.
    pub(crate) fn keep_scope_drafts(&mut self, scope: &Scope, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected().map(|workspace| workspace.id.clone()) else { return };
        for open in &self.reviews {
            if open.workspace == workspace && open.scope == *scope {
                open.view.update(cx, |review, cx| review.keep_draft(cx));
            }
        }
    }

    /// Shows changes, beginning with a file.
    pub(crate) fn review(&mut self, scope: Scope, file: Option<Key>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_tab(Content::Review(scope.clone()), window, cx);
        if let (Some(view), Some(file)) = (self.review_of(&scope, cx), file) {
            view.update(cx, |view, cx| {
                view.show_lines(cx);
                view.show(file, cx);
            });
        }
    }

    /// What another worktree did to a file, in the review of that worktree, where notes go to its agent.
    fn show_change(&mut self, change: &OpenChange, window: &mut Window, cx: &mut Context<Self>) {
        let OpenChange { workspace, base, path, line, is_gone } = change;
        self.store.update(cx, |store, cx| store.select(workspace, cx));
        let scope = Scope::Since(Some(base.clone()));
        self.review(scope.clone(), None, window, cx);
        if let Some(view) = self.review_of(&scope, cx) {
            view.update(cx, |view, cx| view.go_to(path.clone(), *line, *is_gone, cx));
        }
    }

    pub(crate) fn review_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.review(Scope::Since(None), None, window, cx);
    }

    /// The changes as a diagram of classes.
    pub(crate) fn review_classes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.review(Scope::Uncommitted, None, window, cx);
        if let Some(view) = self.review_of(&Scope::Uncommitted, cx) {
            view.update(cx, |view, cx| view.show_classes_command(cx));
        }
    }

    /// git is asked only while somebody sees what it says.
    pub(crate) fn watch_tree(&self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        // Language servers hear from us what others write.
        let asks_servers = store.settings.edit.asks_servers;
        let is_wanted = |content: &Content| match content {
            Content::Review(scope) => matches!(scope, Scope::Uncommitted | Scope::Since(_)),
            Content::File(file) => asks_servers && language_id(&file.0).is_some(),
            _ => false,
        };
        let is_shown = store.layout().is_some_and(|layout| {
            let shown = layout.groups().into_iter().filter_map(|group| group.visible());
            shown.into_iter().any(|tab| is_wanted(&tab.content))
        });
        // The names of files have the colors of their changes.
        let needs_marks = matches!(store.ui.side, Some(Side::Changes | Side::Files));
        let is_seen = store.connection == Connection::Live && (needs_marks || is_shown);
        let mut watched: Vec<_> =
            store.selected().filter(|_| is_seen).map(|workspace| workspace.id.clone()).into_iter().collect();
        let merges = store.connection == Connection::Live
            && store.layout().is_some_and(|layout| {
                layout
                    .groups()
                    .into_iter()
                    .filter_map(|group| group.visible())
                    .any(|tab| matches!(tab.content, Content::Merges))
            });
        if merges && let Some(clash) = &self.clash {
            let selected = store.selected().map(|workspace| &workspace.project);
            let known: HashSet<&WorkspaceId> = store.state.workspaces.iter().map(|workspace| &workspace.id).collect();
            if selected == Some(&clash.project) {
                for (workspace, _) in clash.sides() {
                    if known.contains(workspace) && !watched.contains(workspace) {
                        watched.push(workspace.clone());
                    }
                }
            }
        }
        self.trees.update(cx, |trees, cx| trees.watch(watched, cx));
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
            Content::Agents | Content::Merges | Content::Overlay | Content::Review(_) | Content::File(_) => None,
        }
    }

    pub fn review_shown(&mut self, cx: &mut Context<Self>) -> Option<Entity<Review>> {
        let content = self.store.read(cx).layout()?.current()?.content.clone();
        if let Content::Review(scope) = content { self.review_of(&scope, cx) } else { None }
    }

    /// The review of one side of the conflict comparison, for tests.
    pub fn clash_review(&self, workspace: &WorkspaceId) -> Option<Entity<Review>> {
        self.clash.as_ref()?.sides().find(|(id, _)| *id == workspace).map(|(_, review)| review.clone())
    }

    /// Are changes in front, and as a class diagram? The settings do not tell: a refused change of them stays in the view.
    pub fn shows_classes(&self, cx: &App) -> bool {
        let store = self.store.read(cx);
        let front = store.layout().and_then(Layout::current).map(|tab| &tab.content);
        if matches!(front, Some(Content::Merges))
            && let Some(clash) = self.clash.as_ref().filter(|clash| {
                store.selected().map(|workspace| workspace.project.clone()) == Some(clash.project.clone())
            })
            && let Some(side) = clash.reviews().next()
        {
            return side.read(cx).shows_classes();
        }
        let (Some(Content::Review(scope)), Some(workspace)) = (front, store.selected()) else { return false };
        let is_it = |open: &&OpenReview| open.workspace == workspace.id && open.scope == *scope;
        let open = self.reviews.iter().find(is_it);
        // One that is not made yet begins with the settings.
        open.map_or(store.settings.review.shows_classes, |open| open.view.read(cx).shows_classes())
    }

    /// Switches the class diagram of a conflict comparison locally, away from the saved preference.
    fn toggle_clash_classes(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let selected = store.selected().map(|workspace| workspace.project.clone());
        if !matches!(store.layout().and_then(Layout::current).map(|tab| &tab.content), Some(Content::Merges))
            || self.clash.as_ref().is_none_or(|clash| Some(&clash.project) != selected.as_ref())
        {
            return;
        }
        let Some(shows) =
            self.clash.as_ref().and_then(|clash| clash.reviews().next()).map(|review| !review.read(cx).shows_classes())
        else {
            return;
        };
        if let Some(clash) = self.clash.as_ref() {
            for review in clash.reviews() {
                review.update(cx, |review, cx| review.choose_classes(shows, cx));
            }
        }
        cx.notify();
    }

    pub fn overlay(&self) -> &Entity<Overlay> {
        &self.overlay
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
            None => match self.review_shown(cx) {
                Some(view) => view.focus_handle(cx),
                None => match self.file_shown(window, cx) {
                    Some(view) => view.focus_handle(cx),
                    None => {
                        let store = self.store.read(cx);
                        let merges = matches!(
                            store.layout().and_then(Layout::current).map(|tab| &tab.content),
                            Some(Content::Merges)
                        );
                        let project = store.selected().map(|workspace| workspace.project.clone());
                        let clash = merges
                            .then(|| self.clash.as_ref().filter(|clash| Some(&clash.project) == project.as_ref()))
                            .flatten()
                            .and_then(|clash| clash.reviews().next())
                            .map(|view| view.focus_handle(cx));
                        clash.unwrap_or_else(|| self.focus.clone())
                    }
                },
            },
        };
        // Without the keyboard it could not be closed with Escape.
        self.shows_limits = false;
        window.focus(&handle, cx);
        self.notice(window, cx);
        cx.notify();
    }

    fn arrange(&mut self, change: impl FnOnce(&mut Layout), window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.change_layout(change, cx));
        self.focus_tab(window, cx);
    }

    pub(crate) fn open_tab(&mut self, content: Content, window: &mut Window, cx: &mut Context<Self>) {
        let open = |layout: &mut Layout| {
            layout.open(content);
        };
        self.arrange(open, window, cx);
    }

    /// Goes to the terminal of an agent.
    pub(crate) fn show_agent(&mut self, id: &AgentId, window: &mut Window, cx: &mut Context<Self>) {
        self.news_failed = None;
        let store = self.store.read(cx);
        let Some(agent) = store.state.agents.iter().find(|agent| agent.id == *id).cloned() else { return };
        self.see(&agent, cx);
        if let Some(session) = &agent.session {
            self.show_session(session, window, cx);
        }
        // Its terminal can be in another worktree than the one it works in.
        self.store.update(cx, |store, cx| store.look_at_news(&Subject::Agent(id.clone()), cx));
    }

    pub(crate) fn show_session(&mut self, session: &SessionId, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let owner = store.state.sessions.iter().find(|s| s.id == *session).and_then(|s| s.workspace.clone());
        let Some(workspace) = owner else {
            self.trouble = Some(t!("this terminal belongs to no workspace; add its folder as a project").into());
            cx.notify();
            return;
        };
        self.store.update(cx, |store, cx| store.select(&workspace, cx));
        self.is_sidebar_over = false;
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

    /// Goes from one of them to the next, whatever it is that they have in common.
    fn next_like(&mut self, is_like: fn(&Agent) -> bool, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.terminal_shown(cx);
        let all = self.store.read(cx).agents_like(is_like);
        let at = all.iter().position(|agent| agent.session == shown).map_or(0, |at| at + 1);
        let Some(next) = all.get(at).or(all.first()).map(|agent| agent.id.clone()) else { return };
        if self.back.is_none() {
            self.back = shown;
        }
        self.show_agent(&next, window, cx);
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
        let own = open.flat_map(|project| store.workspaces_of(&project.id));
        own.map(|workspace| workspace.id.clone()).collect()
    }

    fn select_nth(&mut self, nth: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.workspaces_in_order(cx).get(nth) {
            self.store.update(cx, |store, cx| store.select(id, cx));
            self.focus_tab(window, cx);
        }
    }

    /// Asks for folders, which go into a group when there is one.
    pub(crate) fn add_project(&mut self, group: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some(t!("Add project").into()),
        };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |shell, cx| {
            let Ok(chosen) = chosen.await else { return };
            // The window is gone.
            let _ = shell.update(cx, |shell, cx| match chosen {
                Ok(paths) => shell.add_folders(paths.unwrap_or_default(), group, cx),
                Err(error) => {
                    shell.trouble = Some(no_dialog(&error).into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Adds folders one after the other, so that they stand as they came. One that fails does not keep back the others.
    pub fn add_folders(&mut self, paths: Vec<PathBuf>, group: Option<String>, cx: &mut Context<Self>) {
        let are_many = paths.len() > 1;
        cx.spawn(async move |shell, cx| {
            let mut failed = Vec::new();
            for path in paths {
                let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
                let own = path.clone();
                if cx.background_spawn(async move { own.is_file() }).await {
                    failed.push(t!("{name} is not a folder", name = name));
                    continue;
                }
                // The daemon takes the repository the folder is in, and says so when there is none.
                let request = Request::AddProject { path, as_folder: false, group: group.clone() };
                // The window is gone.
                let Ok(reply) = shell.update(cx, |shell, cx| shell.store.read(cx).request(request, cx)) else { return };
                let reply = reply.await;
                let done = shell.update(cx, |shell, cx| match reply {
                    Ok(Reply::Project(project)) => {
                        shell.store.update(cx, |store, cx| store.added(&project, group.as_deref(), cx));
                        shell.added = Some((project.id, group.clone()));
                        shell.reveal_added(cx);
                    }
                    Ok(_) => {}
                    Err(failure) if are_many => failed.push(format!("{name}: {}", failure.message)),
                    Err(failure) => failed.push(failure.message),
                });
                if done.is_err() {
                    return;
                }
            }
            if !failed.is_empty() {
                // The window is gone.
                let _ = shell.update(cx, |shell, cx| {
                    shell.trouble = Some(failed.join("\n").into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Scrolls to a project that was just added, as soon as it is in the list.
    fn reveal_added(&mut self, cx: &mut Context<Self>) {
        let Some((added, group)) = &self.added else { return };
        // A daemon before 0.1.1 puts it there only afterwards.
        let is_group = |project: &Project| group.is_none() || project.group == *group;
        let projects = &self.store.read(cx).state.projects;
        if !projects.iter().any(|project| project.id == *added && is_group(project)) {
            return;
        }
        if let Some(row) = self.row_of(added, cx) {
            self.projects_scroll.scroll_to_item(row);
            self.added = None;
            cx.notify();
        }
    }

    /// Where something new in this window starts: beside what is shown.
    fn place(&self, cx: &App) -> Option<NewSession> {
        let workspace = self.store.read(cx).ui.selected.clone()?;
        Some(NewSession { dir: None, workspace: Some(workspace), command: Vec::new(), name: None, size: None })
    }

    pub(crate) fn new_terminal(&mut self, edge: Option<Edge>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = self.place(cx) else { return };
        self.open_new(Request::CreateSession(new), edge, None, None, window, cx);
    }

    fn new_agent(briefing: &Briefing, notes: &[Note]) -> Request {
        let said = (!notes.is_empty()).then(|| describe(notes));
        let own = Some(briefing.prompt.clone()).filter(|text| !text.is_empty());
        let prompt = Some(own.into_iter().chain(said).collect::<Vec<_>>().join("\n\n")).filter(|all| !all.is_empty());
        let new = NewAgent {
            kind: briefing.kind,
            dir: None,
            workspace: Some(briefing.workspace.clone()),
            prompt,
            model: None,
            resume: None,
            name: None,
            size: None,
        };
        if notes.is_empty() { Request::StartAgent(new) } else { Request::StartAgentForNotes(new) }
    }

    pub(crate) fn start_agent(&mut self, briefing: Briefing, window: &mut Window, cx: &mut Context<Self>) {
        let held = self.store.update(cx, |store, cx| {
            let held = store.reserve_notes(&briefing.workspace, &briefing.notes);
            cx.notify();
            held
        });
        let notes: Vec<Note> = held.notes().cloned().collect();
        let request = Self::new_agent(&briefing, &notes);
        let held = (!held.is_empty()).then_some(held);
        match (request, held) {
            (Request::StartAgentForNotes(new), Some(held)) => {
                let text = new.prompt.clone().unwrap_or_default();
                self.start_notes_flow(new, text, Some(briefing), held, window, cx);
            }
            (request, held) => self.open_new(request, None, Some(briefing), held, window, cx),
        }
    }

    /// Starts an agent for notes, shows its terminal at once, and delivers the notes to that terminal.
    fn start_notes_flow(
        &mut self,
        new: NewAgent,
        text: String,
        briefing: Option<Briefing>,
        held: HeldNotes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (window, shell) = (window.window_handle(), cx.weak_entity());
        let unsent = briefing;
        let owner = shell.clone();
        let kind = new.kind;
        self.store.update(cx, |store, cx| {
            let saved = store.saved_ack(cx);
            let taken_back = store.starts_taken_back();
            let done_held = held.clone();
            let fail_held = held.clone();
            let typed = unsent.as_ref().filter(|briefing| !briefing.prompt.is_empty());
            let kept_prompt =
                typed.map(|briefing| (briefing.kind, briefing.workspace.clone(), briefing.prompt.clone()));
            let otherwise = move |cx: &mut Context<Store>| {
                let Some(unsent) = unsent else { return };
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        owner.update(cx, |shell, cx| shell.offer_again(unsent, window, cx))
                    });
                });
            };
            cx.spawn(async move |store, cx| {
                let mut again = Some(otherwise);
                // The window may close while the daemon has not answered. Then nobody waits for that agent any more.
                let is_wanted = |store: &mut Store, cx: &mut Context<Store>| {
                    let is_wanted = store.starts_taken_back() == taken_back;
                    if !is_wanted {
                        store.finish_notes(&fail_held, false, cx);
                    }
                    is_wanted
                };
                let reply = match saved.await {
                    Ok(()) => {
                        let asked = store.update(cx, |store, cx| {
                            is_wanted(store, cx).then(|| store.request(Request::StartAgentForNotes(new), cx))
                        });
                        let Ok(Some(task)) = asked else { return };
                        task.await
                    }
                    Err(failure) => Err(failure),
                };
                if !matches!(store.update(cx, is_wanted), Ok(true)) {
                    return;
                }
                let first = match reply {
                    Ok(Reply::Session(session)) => session,
                    Ok(_) => {
                        let _ = store.update(cx, |store, cx| {
                            store.finish_notes(&fail_held, false, cx);
                            cx.emit(Trouble(Failure::new(
                                FailureKind::Invalid,
                                t!("the daemon gave another answer").to_owned(),
                            )));
                            if let Some(again) = again.take() {
                                again(cx);
                            }
                        });
                        return;
                    }
                    Err(failure) => {
                        let _ = store.update(cx, |store, cx| {
                            store.finish_notes(&fail_held, false, cx);
                            cx.emit(Trouble(failure));
                            if let Some(again) = again.take() {
                                again(cx);
                            }
                        });
                        return;
                    }
                };
                let session_id = first.id.clone();
                let focus = shell.clone();
                let _ = store.update(cx, |store, cx| {
                    store.track_start_delivery(session_id.clone(), held);
                    let shown = reveal_session(store, first, None, cx);
                    if shown {
                        cx.defer(move |cx| {
                            let _ = window
                                .update(cx, |_, window, cx| focus.update(cx, |shell, cx| shell.focus_tab(window, cx)));
                        });
                    }
                });
                let deliver = store.update(cx, |store, cx| {
                    store.request(Request::DeliverStartNotes { session: session_id.clone(), kind, text }, cx)
                });
                let Ok(deliver) = deliver else { return };
                match deliver.await {
                    Ok(_) => {
                        let _ = store.update(cx, |store, cx| {
                            store.finish_notes(&done_held, true, cx);
                            store.untrack_start_delivery(&session_id);
                        });
                    }
                    Err(failure) => {
                        let cancelled = failure.cancelled;
                        let terminal_ended = failure.terminal_ended;
                        let _ = store.update(cx, |store, cx| {
                            store.finish_notes(&fail_held, false, cx);
                            store.untrack_start_delivery(&session_id);
                            if cancelled {
                                if let Some((kind, workspace, prompt)) = kept_prompt {
                                    let _ = window.update(cx, |_, _, cx| {
                                        let _ = shell.update(cx, |shell, _| {
                                            shell.kept.prompts.insert(workspace, (Some(kind), prompt));
                                        });
                                    });
                                }
                                return;
                            }
                            if terminal_ended {
                                store.change_layout(
                                    |layout| {
                                        if let Some(tab) = layout.find(&Content::Terminal(session_id.clone())) {
                                            layout.close(tab);
                                        }
                                    },
                                    cx,
                                );
                                store.state.sessions.retain(|session| session.id != session_id);
                            }
                            cx.emit(Trouble(failure));
                            if terminal_ended {
                                if let Some(again) = again.take() {
                                    again(cx);
                                }
                            } else if let Some((kind, workspace, prompt)) = kept_prompt {
                                let _ = window.update(cx, |_, _, cx| {
                                    let _ = shell.update(cx, |shell, _| {
                                        shell.kept.prompts.insert(workspace, (Some(kind), prompt));
                                    });
                                });
                            }
                        });
                    }
                }
            })
            .detach();
        });
    }

    /// The user has gone on to something else, and stays there.
    pub(crate) fn start_quietly(&mut self, briefing: Briefing, cx: &mut Context<Self>) {
        let (request, shell) = (Self::new_agent(&briefing, &[]), cx.weak_entity());
        self.store.update(cx, |store, cx| {
            store.ask_or(
                request,
                cx,
                |_, _, _| {},
                move |cx| {
                    cx.defer(move |cx| {
                        // Nothing is left to keep the text for when the window is gone.
                        let _ = shell.update(cx, |shell, _| {
                            let Briefing { kind, workspace, prompt, .. } = briefing;
                            shell.kept.prompts.insert(workspace, (Some(kind), prompt));
                        });
                    });
                },
            );
        });
    }

    /// The notes of `briefing` are forgotten once somebody has them. When nobody starts, its text comes back.
    pub(crate) fn open_new(
        &mut self,
        request: Request,
        edge: Option<Edge>,
        briefing: Option<Briefing>,
        held: Option<HeldNotes>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (window, shell) = (window.window_handle(), cx.weak_entity());
        let unsent = briefing.filter(|briefing| !briefing.prompt.is_empty());
        let owner = shell.clone();
        self.store.update(cx, |store, cx| {
            let has_held = held.is_some();
            let saved = has_held.then(|| store.saved_ack(cx));
            let done_held = held.clone();
            let fail_held = held;
            let (error_window, error_shell) = (window, shell.clone());
            let kept_prompt =
                unsent.as_ref().map(|briefing| (briefing.kind, briefing.workspace.clone(), briefing.prompt.clone()));
            let then = move |store: &mut Store, reply, cx: &mut Context<Store>| {
                let Reply::Session(session) = reply else {
                    if let Some(held) = &done_held {
                        store.finish_notes(held, false, cx);
                    }
                    return;
                };
                let shown = reveal_session(store, session, edge, cx);
                if let Some(held) = &done_held {
                    store.finish_notes(held, true, cx);
                }
                if shown {
                    cx.defer(move |cx| {
                        let _ = window
                            .update(cx, |_, window, cx| shell.update(cx, |shell, cx| shell.focus_tab(window, cx)));
                    });
                }
            };
            let otherwise = move |cx: &mut Context<Store>| {
                let Some(unsent) = unsent else { return };
                cx.defer(move |cx| {
                    // Nothing is left to keep the text for when the window is gone.
                    let _ = window.update(cx, |_, window, cx| {
                        owner.update(cx, |shell, cx| shell.offer_again(unsent, window, cx))
                    });
                });
            };
            if let Some(saved) = saved {
                cx.spawn(async move |store, cx| {
                    let reply = match saved.await {
                        Ok(()) => {
                            let Ok(task) = store.update(cx, |store, cx| store.request(request, cx)) else { return };
                            task.await
                        }
                        Err(failure) => Err(failure),
                    };
                    let _ = store.update(cx, |store, cx| match reply {
                        Ok(reply) => then(store, reply, cx),
                        Err(mut failure) => {
                            if let Some(held) = &fail_held {
                                store.finish_notes(held, false, cx);
                            }
                            let started = failure.session.take();
                            cx.emit(Trouble(failure));
                            if let Some(session) = started {
                                let shown = reveal_session(store, *session, edge, cx);
                                if let Some((kind, workspace, prompt)) = kept_prompt {
                                    let _ = error_window.update(cx, |_, _, cx| {
                                        let _ = error_shell.update(cx, |shell, _| {
                                            shell.kept.prompts.insert(workspace, (Some(kind), prompt));
                                        });
                                    });
                                }
                                if shown {
                                    let focus_shell = error_shell.clone();
                                    cx.defer(move |cx| {
                                        let _ = error_window.update(cx, |_, window, cx| {
                                            focus_shell.update(cx, |shell, cx| shell.focus_tab(window, cx))
                                        });
                                    });
                                }
                            } else {
                                otherwise(cx);
                            }
                        }
                    });
                })
                .detach();
            } else {
                store.ask_or(request, cx, then, otherwise);
            }
        });
    }

    /// Whatever the panel shows, the key of what it shows hides it.
    fn toggle_panel(&mut self, side: Side, cx: &mut Context<Self>) {
        if self.store.read(cx).ui.side == Some(side) {
            self.store.update(cx, |store, cx| {
                store.ui.hide_side();
                store.save(cx);
            });
        } else {
            self.show_side(side, cx);
        }
    }

    /// Hides the panel on the right, or shows what it had last.
    pub(crate) fn flip_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Nobody would see what changes.
        if self.store.read(cx).selected().is_none() {
            return;
        }
        self.store.update(cx, |store, cx| {
            store.ui.flip_side();
            store.save(cx);
        });
        self.reveal_shown(cx);
        // The keyboard may have been in what is hidden now.
        if self.store.read(cx).ui.side.is_none() {
            self.focus_tab(window, cx);
        }
    }

    /// Names of the panels, and what the one that is shown can do.
    fn side_bar(&self, side: Side, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let tab = |own: Side, id: &'static str, label: &'static str| {
            let is_shown = own == side;
            let tab =
                div().id(id).h(dp(30.0)).flex_none().flex().items_center().cursor_pointer().text_color(palette.dim);
            let tab = tab.when(is_shown, |tab| tab.text_color(palette.text).font_weight(gpui::FontWeight::SEMIBOLD));
            tab.hover(|style| style.text_color(palette.text))
                .on_click(cx.listener(move |shell, _, _, cx| shell.show_side(own, cx)))
                .child(label)
        };
        let tools = match side {
            Side::Files => Explorer::tools(&self.explorer, cx).into_any_element(),
            Side::Search => Empty.into_any_element(),
            Side::Changes => ChangesPanel::tools(&self.changes, cx).into_any_element(),
        };
        // With wide letters or long names the tools get a line of their own: neither is anywhere else.
        let names = div().flex().flex_wrap().flex_grow(1.0).max_w_full().gap_x(dp(14.0));
        let names = names
            .child(tab(Side::Files, "side-files", t!("Files")))
            .child(tab(Side::Search, "side-search", t!("Search")))
            .child(tab(Side::Changes, "side-changes", t!("Changes")));
        let bar = div().flex().flex_none().flex_wrap().justify_end().items_center().gap_x(dp(8.0));
        let bar = bar.min_h(dp(30.0)).pl(dp(12.0)).pr(dp(8.0));
        bar.text_size(theme::BODY).child(names).child(div().flex_none().child(tools))
    }

    pub(crate) fn sidebar_width(&self, cx: &App) -> Pixels {
        pixels(self.store.read(cx).ui.sidebar_width.unwrap_or(SIDEBAR), cx)
    }

    /// The panel on the right that is shown, and how wide it is.
    fn side(&self, cx: &App) -> Option<(Side, Pixels)> {
        let store = self.store.read(cx);
        let side = store.ui.side.filter(|_| store.selected().is_some())?;
        Some((side, pixels(store.ui.side_width.unwrap_or(SIDE).max(NARROWEST_SIDE), cx)))
    }

    fn fits(&self, window: &Window, cx: &App) -> Fits {
        let sidebar = if self.has_sidebar { self.sidebar_width(cx) } else { px(0.0) };
        let least = theme::pixels(LEAST_CONTENT, cx);
        Fits::new(window.viewport_size().width, sidebar, self.side(cx).map(|(_, width)| width), least)
    }

    /// Is the sidebar on the screen now?
    pub(crate) fn sidebar_shown(&self, window: &Window, cx: &App) -> bool {
        if self.fits(window, cx).sidebar { self.has_sidebar } else { self.is_sidebar_over }
    }

    /// In a narrow window it lies over the content until the user goes somewhere.
    pub(crate) fn toggle_sidebar(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.has_sidebar && !self.fits(window, cx).sidebar {
            self.is_sidebar_over = !self.is_sidebar_over;
        } else {
            self.has_sidebar = !self.has_sidebar;
        }
        cx.notify();
    }

    fn side_panel(&self, fits: bool, cx: &Context<Self>) -> Option<Div> {
        let palette = Palette::get(cx);
        let (side, width) = self.side(cx)?;
        let edge = div().id("side-edge").absolute().top_0().left(dp(-3.0)).w(dp(6.0)).h_full().cursor_col_resize();
        // A scrollbar of the content may be below it.
        let edge = edge.occlude().on_drag(SideEdge, |_, _, _, cx| cx.new(|_| Empty));
        let content = match side {
            Side::Files => self.explorer.clone().into_any_element(),
            Side::Search => self.finder.clone().into_any_element(),
            Side::Changes => self.changes.clone().into_any_element(),
        };
        let panel = div().flex_none().w(width).h_full().flex().flex_col().bg(palette.panel).border_l_1().occlude();
        let panel = if fits { panel.relative() } else { panel.absolute().right_0().top_0().max_w(OVER).shadow_lg() };
        let panel = panel.border_color(palette.line).child(self.side_bar(side, cx));
        Some(panel.child(div().flex_1().min_h_0().child(content)).child(edge))
    }

    /// Does the user allow motion? It is the same answer for everything in the window.
    pub(crate) fn moves(&self) -> bool {
        self.moves
    }

    /// From now on working agents breathe, unless the user wants less motion.
    pub fn follow_motion(&mut self, is_unwanted: fn() -> bool, cx: &Context<Self>) {
        self.asks_motion = Some(is_unwanted);
        self.ask_motion(cx);
    }

    /// The setting may have been changed while another window was in front.
    fn ask_motion(&self, cx: &Context<Self>) {
        let Some(is_unwanted) = self.asks_motion else { return };
        let answer = off_thread(is_unwanted);
        cx.spawn(async move |shell, cx| {
            let Ok(is_unwanted) = answer.recv().await else { return };
            let moves = !is_unwanted;
            // Fails when the window is closed.
            let _ = shell.update(cx, |shell, cx| {
                shell.moves = moves;
                cx.notify();
            });
        })
        .detach();
    }

    /// Does anything breathe now? Nobody sees it in a window that is not in front.
    fn is_breathing(&self, window: &Window, cx: &App) -> bool {
        let is_working = |agent: &Agent| state_of(agent) == NodeState::Working;
        self.moves && window.is_window_active() && self.store.read(cx).state.agents.iter().any(is_working)
    }

    /// Is the window drawn anew again and again?
    pub fn is_moving(&self) -> bool {
        self.breathing.is_some()
    }

    fn breathe(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.breathing.is_some() || !self.is_breathing(window, cx) {
            return;
        }
        self.breathing = Some(cx.spawn_in(window, async move |shell, cx| {
            for steps in (0..u32::MAX).cycle() {
                cx.background_executor().timer(motion::STEP).await;
                let goes_on = shell.update_in(cx, |shell, window, cx| {
                    let goes_on = shell.is_breathing(window, cx);
                    let breath = if goes_on { motion::breath(steps) } else { 1.0 };
                    let palette = Palette { breath, ..Palette::get(cx) };
                    cx.set_global(palette);
                    cx.notify();
                    goes_on
                });
                // The window is closed, or everything is at rest.
                if !matches!(goes_on, Ok(true)) {
                    break;
                }
            }
            // Fails when the window is closed.
            let _ = shell.update(cx, |shell, _| shell.breathing = None);
        }));
    }

    fn status_bar(&self, width: Pixels, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let kinds = STANDINGS.iter().map(|standing| (standing, store.agents_like(standing.is_like).len()));
        let kinds: Vec<_> = kinds.filter(|(_, count)| *count > 0).collect();
        let questions = store.state.teams.decisions.len();
        let has_words = width >= theme::pixels(ROOM_FOR_WORDS, cx);
        let usage = self.usage(width >= theme::pixels(ROOM_FOR_LIMITS, cx), cx);
        let connection = match &store.connection {
            Connection::Live => None,
            Connection::Opening => Some(t!("connecting\u{2026}").to_owned()),
            Connection::Lost(why) => Some(why.clone()),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(dp(16.0))
            .h(dp(24.0))
            .px(dp(12.0))
            .text_size(theme::SMALL)
            .text_color(palette.dim)
            .children(connection.map(|text| div().flex_none().text_color(palette.danger).child(text)))
            .children(kinds.into_iter().map(|(standing, count)| {
                let (about, state) = (text(standing.about), standing.state);
                div()
                    .id(standing.about)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(dp(6.0))
                    .cursor_pointer()
                    .hover(|style| style.text_color(palette.text))
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(about).build(window, cx))
                    .on_click(cx.listener(move |shell, _, window, cx| shell.next_like(standing.is_like, window, cx)))
                    .child(palette.mark(state))
                    .child(match (has_words, count) {
                        (false, count) => count.to_string(),
                        (true, count) => (standing.counted)(count),
                    })
            }))
            .children((questions > 0).then(|| {
                let text = decisions(questions);
                let item = div().id("questions").flex().flex_none().items_center().gap(dp(6.0)).cursor_pointer();
                item.on_click(cx.listener(|shell, _, window, cx| shell.next_decision(window, cx)))
                    .child(palette.mark(NodeState::NeedsYou))
                    .child(text)
            }))
            .children(self.new_version(cx))
            .child(div().flex_1())
            .child(
                div()
                    .relative()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(dp(16.0))
                    .child(self.spots.mark(Stop::Status))
                    .child(usage)
                    .child(self.awake(cx)),
            )
    }

    /// Tells whether the computer may fall asleep. A click goes to the next choice.
    fn awake(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let awake = self.store.read(cx).state.awake;
        let (text, about, next) = match awake.mode {
            AwakeMode::Off => {
                (t!("Sleep allowed"), t!("The computer may fall asleep while agents work."), AwakeMode::Agents)
            }
            AwakeMode::Agents => (
                t!("Awake with agents"),
                t!("The computer does not fall asleep while an agent works."),
                AwakeMode::Always,
            ),
            AwakeMode::Always => {
                (t!("Always awake"), t!("The computer does not fall asleep while killerwhale runs."), AwakeMode::Off)
            }
        };
        let lid = if cfg!(target_os = "macos") { t!("Closing the lid still lets it sleep.") } else { "" };
        // The other mode holds nothing while no agent works.
        let is_refused = awake.mode == AwakeMode::Always && !awake.is_held;
        let refusal = if is_refused { t!("The system does not allow it at the moment.") } else { "" };
        let about = [about, refusal, lid, t!("Click to change.")];
        let about = about.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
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
    fn banner(&self, cx: &Context<Self>) -> Option<Div> {
        let store = self.store.read(cx);
        let (text, action) = match (&store.connection, &self.trouble) {
            (Connection::Lost(why), _) => {
                let start = Self::answer("banner-action", t!("Start"), cx, |shell, _, cx| {
                    shell.store.read(cx).start_daemon();
                    shell.trouble = None;
                });
                (t!("Not connected: {why}", why = why).into(), start)
            }
            (_, Some(trouble)) => {
                (trouble.clone(), Self::answer("banner-action", t!("Dismiss"), cx, |shell, _, _| shell.trouble = None))
            }
            _ => {
                let question = self.daemon_question(cx).or_else(|| self.comeback_question(cx));
                let question = question.or_else(|| self.hooks_question(cx)).or_else(|| self.tests_question(cx));
                return question.or_else(|| self.silence(cx));
            }
        };
        Some(Self::strip(NodeState::Failed, text, cx).child(action))
    }

    pub(crate) fn strip(state: NodeState, text: SharedString, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let banner = div().flex().flex_none().items_center().gap(dp(10.0)).px(dp(12.0)).py(dp(6.0));
        let banner = banner.mx(GAP).mb(GAP).rounded(theme::ROUND).bg(palette.panel);
        banner.child(palette.mark(state)).child(div().flex_1().min_w_0().child(text))
    }

    pub(crate) fn answer(
        id: &'static str,
        text: &'static str,
        cx: &Context<Self>,
        act: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let palette = Palette::get(cx);
        div()
            .id(id)
            .flex_none()
            .px(dp(8.0))
            .border_1()
            .border_color(palette.line)
            .rounded(theme::ROUND)
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover))
            .on_click(cx.listener(move |shell, _, window, cx| {
                act(shell, window, cx);
                cx.notify();
            }))
            .child(text)
    }

    /// Asked once, when a limit has stopped an agent for the first time. It would use up the plan of somebody who may have
    /// forgotten the agent by then.
    fn comeback_question(&self, cx: &Context<Self>) -> Option<Div> {
        let state = &self.store.read(cx).state;
        let first = state.unasked_comebacks.first()?;
        let agent = state.agents.iter().find(|agent| agent.id == first.agent)?;
        let when = match first.at.saturating_sub(crate::store::now()) {
            0 => t!("It is over now").to_owned(),
            _ => t!("It ends in {left}", left = crate::sidebar::left(first.at, crate::store::now())),
        };
        let text = t!(
            "A usage limit has stopped {agent}. {when}. Should agents go on by themselves after a limit? That uses your plan.",
            agent = agent.kind.label(),
            when = when
        );
        let choose = |is_on: bool| {
            move |shell: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                shell.ask(Request::TurnComebacks { is_on }, cx);
            }
        };
        let strip = Self::strip(NodeState::NeedsYou, text.into(), cx);
        let no = Self::answer("comebacks-off", t!("Never by themselves"), cx, choose(false));
        Some(strip.child(no).child(Self::answer("comebacks-on", t!("Go on by themselves"), cx, choose(true))))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        self.stops = self.spots.take();
        self.watch_tree(cx);
        self.watch_files(cx);
        self.breathe(window, cx);
        let shown = self.store.read(cx).layout().map_or(0, |layout| layout.groups().len());
        let content = self.content(window, cx);
        self.forget_hidden(shown);
        let (width, fits) = (self.sidebar_width(cx), self.fits(window, cx));
        if fits.sidebar {
            self.is_sidebar_over = false;
        }
        let shows_sidebar = self.sidebar_shown(window, cx);
        let sidebar = shows_sidebar.then(|| {
            let edge = div()
                .id("sidebar-edge")
                .absolute()
                .top_0()
                .right(dp(-3.0))
                .w(dp(6.0))
                .h_full()
                .cursor_col_resize()
                .on_drag(SidebarEdge, |_, _, _, cx| cx.new(|_| Empty));
            // The same ground as the panel on the right, or it looks as if it were behind a veil.
            let sidebar = div().flex_none().w(width).h_full().bg(palette.panel).rounded_r(theme::ROUND_LARGE);
            let sidebar = if fits.sidebar {
                sidebar.relative()
            } else {
                sidebar.absolute().left_0().top_0().max_w(OVER).shadow_lg()
            };
            sidebar.occlude().child(self.sidebar(cx)).child(self.spots.mark(Stop::Projects)).child(edge)
        });
        let (beside, over) = if fits.sidebar { (sidebar, None) } else { (None, sidebar) };
        let has_beside = beside.is_some();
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
            .on_action(Self::unless_asked(cx, |shell, _: &RemoveProject, window, cx| {
                if let Some(id) = shell.store.read(cx).selected().map(|workspace| workspace.project.clone()) {
                    shell.ask_forget(id, window, cx);
                }
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &NewTerminal, window, cx| {
                shell.new_terminal(None, window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &StartAgent, window, cx| {
                shell.ask_agent(Vec::new(), window, cx)
            }))
            .on_action(Self::unless_asked(cx, |shell, action: &StartWithNotes, window, cx| {
                let workspace = action.0.clone();
                let notes = shell.store.read(cx).unsent_note_ids(&workspace);
                shell.ask_agent_in(workspace, notes, window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &CloseTab, window, cx| {
                let current = shell.store.read(cx).layout().and_then(|l| l.current()).map(|tab| tab.id);
                if let Some(tab) = current {
                    shell.close_tab(tab, window, cx);
                }
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ReopenTab, window, cx| shell.reopen_tab(window, cx)))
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
                // One part alone has no borders.
                shell.let_go_of_border(cx);
                shell.is_zoomed = !shell.is_zoomed;
                cx.notify();
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ToggleSidebar, window, cx| shell.toggle_sidebar(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &TogglePanel, window, cx| shell.flip_panel(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &OpenPalette, window, cx| shell.open_palette(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &NextWaiting, window, cx| shell.next_waiting(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &NextDecision, window, cx| shell.next_decision(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &GoBack, window, cx| shell.go_back(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowNews, window, cx| shell.show_news(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &NextNews, window, cx| shell.next_news(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &CheckWorktree, window, cx| shell.check_selected(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &HandOver, window, cx| shell.ask_handover(None, window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowCosts, window, cx| shell.show_costs(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowLimits, _, cx| {
                shell.shows_limits = !shell.shows_limits;
                cx.notify();
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowTurns, window, cx| shell.show_turns(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &SetCheck, window, cx| shell.set_check(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowMerges, window, cx| {
                shell.open_tab(Content::Merges, window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowAllWorktrees, window, cx| {
                shell.open_tab(Content::Overlay, window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowAgents, window, cx| {
                shell.open_tab(Content::Agents, window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ToggleChanges, _, cx| shell.toggle_panel(Side::Changes, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowFiles, window, cx| {
                shell.toggle_side(Side::Files, window, cx)
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &SearchFiles, window, cx| {
                shell.toggle_side(Side::Search, window, cx)
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &OpenFileByName, window, cx| shell.ask_file(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &GoToSymbol, window, cx| shell.ask_outline(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &editor::Save, window, cx| {
                shell.save_files(false, window, cx)
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &SaveAll, window, cx| shell.save_files(true, window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &editor::ToggleFileWrap, _, cx| {
                shell.change_edit(|edit| edit.wraps = !edit.wraps, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ToggleWebPictures, _, cx| {
                shell.change_edit(|edit| edit.web_pictures = !edit.web_pictures, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &TogglePreviewFirst, _, cx| {
                shell.change_edit(|edit| edit.previews = !edit.previews, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ToggleSaveAlone, _, cx| {
                shell.change_edit(|edit| edit.saves_alone = !edit.saves_alone, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ToggleMenuBar, _, cx| {
                let change = |settings: &mut kw_core::settings::Settings| {
                    settings.window.menu_bar = !settings.window.menu_bar;
                };
                shell.store.update(cx, |store, cx| store.change_settings(change, cx));
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ToggleNewVersions, _, cx| {
                let change = |settings: &mut kw_core::settings::Settings| {
                    settings.window.new_versions = !settings.window.new_versions;
                };
                shell.store.update(cx, |store, cx| store.change_settings(change, cx));
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ToggleComebacks, _, cx| {
                let is_on = !shell.store.read(cx).state.has_comebacks;
                shell.ask(Request::TurnComebacks { is_on }, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ToggleServers, _, cx| {
                shell.change_edit(|edit| edit.asks_servers = !edit.asks_servers, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &RestartServers, _, cx| {
                shell.languages.update(cx, Languages::restart);
                shell.consulted = None;
                shell.consult_shown(cx);
            }))
            .on_action(cx.listener(|shell, _: &Quit, window, cx| shell.leave(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ReviewChanges, window, cx| {
                shell.review(Scope::Uncommitted, None, window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ReviewClasses, window, cx| shell.review_classes(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ReviewBranch, window, cx| {
                shell.review_branch(window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &crate::review::ToggleClasses, _, cx| {
                if matches!(
                    shell.store.read(cx).layout().and_then(Layout::current).map(|tab| &tab.content),
                    Some(Content::Merges)
                ) {
                    shell.toggle_clash_classes(cx);
                } else if let Some(view) = shell.review_shown(cx) {
                    let shows = !view.read(cx).shows_classes();
                    view.update(cx, |view, cx| view.choose_classes(shows, cx));
                }
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &AddProject, window, cx| shell.add_project(None, window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowArchives, window, cx| shell.show_archives(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ChangeLook, window, cx| shell.ask_look(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &SetUp, window, cx| shell.show_welcome(0, window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowAround, window, cx| shell.show_around(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &terminal::Larger, _, cx| shell.enlarge(1, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &terminal::Smaller, _, cx| shell.enlarge(-1, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &terminal::UsualSize, _, cx| {
                shell.change_look(|look| look.larger = 0, cx);
            }))
            .on_action(cx.listener(|shell, _: &LargerText, _, cx| {
                shell.resize_text(|chosen| Some(chosen.next_text_size(true)), cx);
            }))
            .on_action(cx.listener(|shell, _: &SmallerText, _, cx| {
                shell.resize_text(|chosen| Some(chosen.next_text_size(false)), cx);
            }))
            .on_action(cx.listener(|shell, _: &UsualText, _, cx| shell.resize_text(|_| None, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowHooks, window, cx| shell.show_hooks(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowKeys, window, cx| {
                shell.show_settings(Some(Part::Shortcuts), window, cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowSettings, window, cx| {
                shell.show_settings(None, window, cx)
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &CheckNewVersion, window, cx| {
                shell.show_settings(Some(Part::Network), window, cx);
                shell.choose_check_version(cx);
                shell.check_versions_now(cx);
            }))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowBackups, window, cx| shell.show_backups(window, cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &OpenSettings, _, cx| shell.open_settings(cx)))
            .on_action(Self::unless_asked(cx, |shell, _: &ShowPermissions, window, cx| {
                shell.show_permissions(window, cx)
            }))
            .on_drag_move(cx.listener(|shell, event: &DragMoveEvent<SidebarEdge>, _, cx| {
                let left = f32::from(event.event.position.x - event.bounds.origin.x).max(0.0) / theme::scale(cx);
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a place in the window")]
                let width = (left as u32).clamp(NARROWEST, WIDEST);
                shell.store.update(cx, |store, cx| {
                    store.ui.sidebar_width = Some(width);
                    store.save(cx);
                });
            }))
            .on_drag_move(cx.listener(|shell, event: &DragMoveEvent<SideEdge>, _, cx| {
                let right = f32::from(event.bounds.right() - GAP - event.event.position.x).max(0.0) / theme::scale(cx);
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a place in the window")]
                let width = (right as u32).clamp(NARROWEST_SIDE, WIDEST);
                shell.store.update(cx, |store, cx| {
                    store.ui.side_width = Some(width);
                    store.save(cx);
                });
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.sunken)
            .text_color(palette.text)
            .text_size(theme::BODY)
            .font_family(theme::UI_FONT)
            .map(theme::tabular)
            .child(self.title_bar(window, cx))
            .child(Self::listen_to_input(cx))
            .children(self.banner(cx))
            .children(self.news_line(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .children(beside)
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .relative()
                            .when(!has_beside, |sheet| sheet.ml(GAP))
                            .mr(GAP)
                            .bg(palette.ground)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .relative()
                                    .child(content)
                                    .children(self.news_card(cx))
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .right_0()
                                            .w(dp(320.0))
                                            .max_w(relative(0.9))
                                            .h(dp(140.0))
                                            .child(self.spots.mark(Stop::Away)),
                                    ),
                            )
                            .children(self.side_panel(fits.side, cx))
                            .child(rounded_off(palette)),
                    )
                    .children(over),
            )
            .child(self.status_bar(window.viewport_size().width, cx))
            .children(self.modal(window, cx))
            .children(self.tour(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::smallest_window(640.0, 280.0, None, (true, true))]
    #[case::sidebar_a_little_wider(640.0, 281.0, None, (false, true))]
    #[case::both(960.0, 280.0, Some(320.0), (true, true))]
    #[case::one_of_them(959.0, 280.0, Some(320.0), (false, true))]
    #[case::margins_at_both_sides(686.0, 0.0, Some(320.0), (true, true))]
    #[case::none(685.0, 280.0, Some(320.0), (false, false))]
    fn given_width_of_the_window_when_placing_panels_then_a_terminal_keeps_enough_room(
        #[case] window: f32,
        #[case] sidebar: f32,
        #[case] side: Option<f32>,
        #[case] expected: (bool, bool),
    ) {
        // Given
        let side = side.map(px);

        // When
        let fits = Fits::new(px(window), px(sidebar), side, px(LEAST_CONTENT));

        // Then
        assert_eq!((fits.sidebar, fits.side), expected);
    }
}
