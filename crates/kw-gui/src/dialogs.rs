//! Questions in front of the window: new worktrees, their removal, starting agents, and the palette.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, ScrollHandle, ScrollStrategy, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Subscription, UniformListScrollHandle, Window, div, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::kbd::Kbd;
use kw_app::api::{Failure, FailureKind, FileAnswer, FileAsk, Reply, Request};
use kw_core::agent::{Agent, AgentKind};
use kw_core::files::Names;
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, ArchiveId, ProjectId, SessionId, WorkspaceId};
use kw_core::layout::TabId;
use kw_core::outline::{Identity, Kind, Outline};
use kw_core::project::{Millis, Workspace, group_name};
use kw_core::removal::{Blocker, Known, RemovalFacts, RemovalMode};
use kw_core::source_control::Discard;
use kw_core::ui::{StartsWith, TerminalLook};

use crate::absence::NewsList;
use crate::assets::{icon, icon_of};
use crate::backups::BackupsForm;
use crate::changes::describe_discard;
use crate::checks::CheckForm;
use crate::commands::{COMMANDS, Command, Switches};
use crate::costs::Costs;
use crate::editor::{Goal, OutlineStatus, title};
use crate::file_icons::file_icon;
use crate::forms::{NewTree, OnEnter, PullForm, Text};
use crate::handover::HandoverForm;
use crate::link::{Backend, off_thread};
use crate::look::LookForm;
use crate::open_files::Away;
use crate::palette::search;
use crate::permissions::Allowed;
use crate::questions::Question;
use crate::settings::{self, SettingsForm};
use crate::shell::{NextChoice, NextRow, NextValue, PreviousChoice, PreviousRow, PreviousValue, Shell};
use crate::store::{NoteId, state_of};
use crate::theme::{self, Palette, doing, dp};
use crate::tour::Stop;
use crate::turns::TurnsForm;
use crate::versions::Ends;
use crate::welcome::Welcome;
use crate::words::Hinted;

const MOST_FOUND: usize = 12;
/// Height of a line of the palette.
const ENTRY: f32 = 30.0;
/// Room above most dialogs.
const ABOVE: f32 = 96.0;
/// A list in a dialog, and all that a dialog has around it. Below the least of a list the whole dialog scrolls.
const LIST: (f32, f32) = (420.0, 200.0);
const LEAST_LIST: f32 = 120.0;
/// So long it takes to see that a dialog has appeared.
pub(crate) const NOTICED: Duration = Duration::from_millis(500);

/// A line of text, and what happens when something is typed into it.
pub(crate) struct Field {
    pub(crate) input: Entity<InputState>,
    _events: Subscription,
}

impl Field {
    pub(crate) fn new(input: Entity<InputState>, events: Subscription) -> Self {
        Self { input, _events: events }
    }
}

pub(crate) enum Modal {
    Worktree(Box<NewTree>),
    Pull(Box<PullForm>),
    Check(Box<CheckForm>),
    Turns(Box<TurnsForm>),
    Handover(Box<HandoverForm>),
    Settings(Box<SettingsForm>),
    Backups(Box<BackupsForm>),
    Removal {
        workspace: WorkspaceId,
        /// Where it was when the plans were made. The daemon refuses when it is somewhere else by then.
        path: PathBuf,
        /// None while the daemon looks.
        plans: Option<Box<Plans>>,
        mode: RemovalMode,
        confirmed: Vec<Blocker>,
        is_busy: bool,
        error: Option<String>,
    },
    /// What the user calls something.
    Name {
        what: Naming,
        field: Field,
        is_busy: bool,
        error: Option<String>,
    },
    Agent {
        /// Where it starts, whatever happens to the selection meanwhile.
        workspace: WorkspaceId,
        kinds: Vec<AgentKind>,
        chosen: usize,
        prompt: Text,
        /// What it is told as well.
        notes: Vec<NoteId>,
        /// The task as we have written it, for an agent that puts two sides together.
        offered: Option<String>,
    },
    Palette {
        query: Field,
        entries: Vec<Entry>,
        found: Vec<usize>,
        at: usize,
        scroll: ScrollHandle,
    },
    Archives,
    News(NewsList),
    Costs(Box<Costs>),
    /// How terminals look, and how they did before.
    Look {
        form: LookForm,
        before: TerminalLook,
    },
    /// What somebody new is asked.
    Welcome(Box<Welcome>),
    /// Points at a part of the window, and says what it does.
    Tour(Stop),
    Computer(Allowed),
    /// Whether agents report through their settings.
    Hooks {
        /// None until the user has gone to one.
        chosen: Option<usize>,
    },
    Decision(Question),
    /// Takes a project out of the list.
    Forget(ProjectId),
    /// Ends a terminal in which something may run.
    Stop(SessionId),
    Paste {
        session: SessionId,
        text: String,
    },
    /// Closes a file with text that is not saved.
    Unsaved {
        workspace: WorkspaceId,
        tab: TabId,
        path: PathBuf,
        is_busy: bool,
        error: Option<String>,
    },
    /// Deletes for good what could not be put in the trash.
    Delete {
        workspace: WorkspaceId,
        path: PathBuf,
        why: String,
    },
    /// Closes the window although nobody can keep what is not saved.
    Leave,
    /// An old daemon ends, and one of this version starts.
    Renew {
        /// What the user has read. None when nobody could tell.
        seen: Option<Ends>,
        is_busy: bool,
        error: Option<String>,
    },
    /// Opens a file by a part of its name.
    Files {
        query: Field,
        /// None until the daemon has listed them.
        names: Option<Arc<Names>>,
        found: Vec<PathBuf>,
        goal: Option<Goal>,
        at: usize,
        error: Option<String>,
    },
    /// Throws changes away.
    Discard(WorkspaceId, Vec<Discard>),
    /// The declarations of the file in front, to go to one by its name.
    Outline(Box<OutlineDialog>),
}

pub(crate) struct OutlineDialog {
    query: Field,
    workspace: WorkspaceId,
    path: PathBuf,
    outline: Option<Arc<Outline>>,
    snapshot_generation: u64,
    snapshot_version: u64,
    status: OutlineStatus,
    found: Vec<usize>,
    at: Option<usize>,
    /// The declaration last chosen, kept even while a temporary timeout has no outline to resolve it in.
    choice: Option<Identity>,
    /// The chosen declaration was distinguishable in the outline it was chosen from.
    choice_unique: bool,
    /// A chosen declaration was lost, so a later refresh waits for a new choice instead of choosing the first row.
    lost_choice: bool,
    scroll: UniformListScrollHandle,
    _watch: Subscription,
}

impl OutlineDialog {
    fn choose_row(&mut self, at: Option<usize>) {
        let choice = at
            .zip(self.outline.as_deref())
            .and_then(|(at, outline)| self.found.get(at).and_then(|&index| outline.identity(index)));
        self.at = at;
        self.choice_unique = choice_is_unique(self.outline.as_deref(), choice.as_ref());
        self.choice = choice;
        self.lost_choice = false;
    }
}

/// What an agent that is to start will be told.
#[derive(Clone, Debug)]
pub(crate) struct Briefing {
    pub(crate) kind: AgentKind,
    /// Where it starts, whatever happens to the selection meanwhile.
    pub(crate) workspace: WorkspaceId,
    pub(crate) prompt: String,
    pub(crate) notes: Vec<NoteId>,
}

impl Modal {
    pub(crate) fn look_form(&self) -> Option<&LookForm> {
        match self {
            Self::Look { form, .. } => Some(form),
            Self::Settings(form) => Some(&form.look),
            Self::Welcome(open) => Some(open.look()),
            _ => None,
        }
    }

    pub(crate) fn look_form_mut(&mut self) -> Option<&mut LookForm> {
        match self {
            Self::Look { form, .. } => Some(form),
            Self::Settings(form) => Some(&mut form.look),
            Self::Welcome(open) => Some(open.look_mut()),
            _ => None,
        }
    }

    /// These can appear while the user is typing, or right before the Enter they meant for the terminal. So Enter does
    /// nothing until they have chosen it.
    fn needs_choice(&self) -> bool {
        matches!(
            self,
            Self::Forget(_)
                | Self::Stop(_)
                | Self::Paste { .. }
                | Self::Discard(..)
                | Self::Delete { .. }
                | Self::Leave
                | Self::Renew { .. }
        )
    }

    /// Has it everything it shows?
    pub(crate) fn is_ready(&self) -> bool {
        match self {
            Self::Removal { plans, is_busy, .. } => plans.is_some() && !is_busy,
            Self::Worktree(open) => open.is_ready(),
            Self::Pull(open) => !open.is_busy,
            Self::Check(open) => !open.is_busy,
            Self::Turns(open) => open.is_ready(),
            Self::Handover(open) => open.is_ready(),
            Self::Backups(open) => open.is_ready(),
            Self::Name { is_busy, .. } => !is_busy,
            Self::Agent { kinds, .. } => !kinds.is_empty(),
            Self::Decision(open) => open.is_ready(),
            Self::Files { names, .. } => names.is_some(),
            Self::Unsaved { is_busy, .. } | Self::Renew { is_busy, .. } => !is_busy,
            Self::Welcome(open) => open.is_ready(),
            Self::Computer(open) => open.is_ready(),
            Self::Hooks { .. } | Self::Settings(_) | Self::Palette { .. } | Self::Archives => true,
            Self::Costs(_) | Self::Look { .. } | Self::Tour(_) | Self::News(_) => true,
            Self::Forget(_) | Self::Stop(_) | Self::Paste { .. } => true,
            Self::Discard(..) | Self::Delete { .. } | Self::Leave => true,
            Self::Outline(_) => true,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Naming {
    Terminal(SessionId),
    /// The group a project is in.
    Group(ProjectId),
    /// A group that is made now, and what comes into it.
    NewGroup(Option<ProjectId>),
    RenamedGroup(String),
}

/// What a removal would lose, for both ways to do it.
pub(crate) struct Plans {
    facts: RemovalFacts,
    archive: Vec<Blocker>,
    delete: Vec<Blocker>,
}

pub(crate) struct Entry {
    text: SharedString,
    detail: SharedString,
    /// What else it is found with: the English name of a command.
    also: &'static str,
    /// Of an agent.
    state: Option<(NodeState, AgentKind)>,
    keys: Option<Kbd>,
    does: Does,
}

impl Entry {
    fn section(&self) -> &'static str {
        match self.does {
            Does::Agent(_) => t!("Agents"),
            Does::Workspace(_) => t!("Worktrees"),
            Does::Command(_) => t!("Commands"),
        }
    }
}

#[derive(Clone)]
enum Does {
    Workspace(WorkspaceId),
    Agent(AgentId),
    Command(&'static Command),
}

/// The text for a number, or the one for when nobody knows it.
fn count(known: Known<u32>, text: impl FnOnce(u32) -> String, unknown: &'static str) -> String {
    match known {
        Known::Yes(count) => text(count),
        Known::Unknown => unknown.to_owned(),
    }
}

/// What would be lost, or why it cannot be removed, in the words of the user.
pub fn describe(blocker: Blocker, facts: &RemovalFacts) -> String {
    match blocker {
        Blocker::MainWorktree => t!("This is the main folder of the repository.").into(),
        Blocker::FolderProject => t!("This is a plain folder and not a worktree.").into(),
        Blocker::Locked => t!("Git has locked this worktree.").into(),
        Blocker::ContainsOtherWorktree => t!("Another worktree is inside this folder.").into(),
        Blocker::OutsidePrograms => count(
            facts.outside_programs,
            |count| {
                tn!(
                    count,
                    "Other applications have {count} program running in it. End them first.",
                    "Other applications have {count} programs running in it. End them first."
                )
            },
            t!("Other applications have an unknown number of programs running in it. End them first."),
        ),
        Blocker::Unverified => t!("Something could not be checked, so nobody can say what would be lost.").into(),
        Blocker::LiveSessions => count(
            facts.live_sessions,
            |count| tn!(count, "End {count} running terminal", "End {count} running terminals"),
            t!("End an unknown number of running terminals"),
        ),
        Blocker::Uncommitted => count(
            facts.uncommitted,
            |count| tn!(count, "Lose {count} uncommitted change", "Lose {count} uncommitted changes"),
            t!("Lose an unknown number of uncommitted changes"),
        ),
        Blocker::OrphanCommits => count(
            facts.orphan_commits,
            |count| {
                tn!(
                    count,
                    "Move {count} commit without a branch to a new one",
                    "Move {count} commits without a branch to a new one"
                )
            },
            t!("Move an unknown number of commits without a branch to a new one"),
        ),
        Blocker::OperationInProgress => t!("Lose the merge or rebase that is under way").into(),
        Blocker::Submodules => t!("Lose the repositories of its submodules").into(),
        Blocker::HiddenChanges => t!("Lose changes that git status does not show").into(),
        Blocker::IgnoredFiles => count(
            facts.ignored_files,
            |count| tn!(count, "Lose {count} ignored file or folder", "Lose {count} ignored files and folders"),
            t!("Lose an unknown number of ignored files and folders"),
        ),
        Blocker::UnsavedFiles => t!("Lose unsaved text or collected notes").into(),
        Blocker::MissingFolder => {
            t!("Forget a folder that is not there. If it comes back, staged changes are lost").into()
        }
    }
}

/// The first line of the palette is what the user most likely looks for: who waits for them, the longest first.
fn urgency(agent: &Agent) -> (u8, Millis) {
    let rank = match state_of(agent) {
        NodeState::NeedsYou => 0,
        NodeState::Failed | NodeState::Done => 1,
        NodeState::Working | NodeState::Background => 2,
        _ => 3,
    };
    (rank, agent.status.since)
}

fn outline_remark(
    status: OutlineStatus,
    outline: Option<&Outline>,
    found_empty: bool,
    has_query: bool,
) -> Option<&'static str> {
    match status {
        OutlineStatus::Unsupported => Some(t!("This language has no outline.")),
        OutlineStatus::Pending if outline.is_none_or(|outline| outline.symbols.is_empty()) => {
            Some(t!("Looking for declarations\u{2026}"))
        }
        OutlineStatus::Timeout => Some(t!("The outline took too long to read, so it is not shown.")),
        OutlineStatus::Unavailable => Some(t!("The outline of this file cannot be read.")),
        _ => match outline {
            Some(outline) if outline.symbols.is_empty() => Some(t!("No declarations in this file")),
            Some(_) if found_empty && has_query => Some(t!("No matching declarations")),
            Some(_) if found_empty => Some(t!("No declarations in this file")),
            _ => None,
        },
    }
}

fn choice_is_unique(outline: Option<&Outline>, choice: Option<&Identity>) -> bool {
    choice.is_some_and(|identity| outline.is_some_and(|outline| outline.find_after_change(identity).is_some()))
}

fn outline_choice(
    outline: &Outline,
    found: &[usize],
    previous: Option<&Identity>,
    had_choices: bool,
) -> (Option<usize>, Option<Identity>) {
    if let Some(identity) = previous {
        let Some(index) = outline.find_after_change(identity) else {
            return (None, None);
        };
        let Some(at) = found.iter().position(|&at| at == index) else {
            return (None, None);
        };
        return (Some(at), outline.identity(index));
    }
    if !had_choices && let Some(&index) = found.first() {
        return (Some(0), outline.identity(index));
    }
    (None, None)
}

fn kind_mark(kind: Kind) -> &'static str {
    match kind {
        Kind::Function => "fn",
        Kind::Method => "m",
        Kind::Class => "C",
        Kind::Interface => "I",
        Kind::Enum => "E",
        Kind::Struct => "S",
        Kind::Type => "T",
        Kind::Module => "M",
        Kind::Property => "p",
        Kind::Constant => "c",
        Kind::Variable => "v",
    }
}

/// What fits, best first. Without letters everything is there as it stands. A `>` in front leaves only commands.
fn matching(query: &str, entries: &[Entry]) -> Vec<usize> {
    let only_commands = query.trim_start().strip_prefix('>');
    let texts: Vec<_> = entries.iter().map(|entry| format!("{} {} {}", entry.text, entry.detail, entry.also)).collect();
    let mut found = search(only_commands.unwrap_or(query), texts.iter().map(String::as_str));
    found.retain(|at| only_commands.is_none() || matches!(entries[*at].does, Does::Command(_)));
    found
}

impl Shell {
    pub(crate) fn field(
        &self,
        hint: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        changed: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Field {
        let input = cx.new(|cx| InputState::new(window, cx).hinted(hint, window, cx));
        let events = cx.subscribe_in(&input, window, move |shell, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => shell.accept(window, cx),
            InputEvent::Change => changed(shell, window, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        Field { input, _events: events }
    }

    pub(crate) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.news_travel = self.news_travel.wrapping_add(1);
        self.modal = None;
        self.focus_tab(window, cx);
        // Whoever is new here and had a dialog open when their first terminal came would else see it while they type.
        cx.defer_in(window, Self::show_around_new_user);
    }

    /// A question without a text field has the keyboard itself.
    pub(crate) fn ask_plain(&mut self, modal: Modal, window: &mut Window, cx: &mut Context<Self>) -> u64 {
        let asked = self.show(modal, window, cx);
        window.focus(&self.modal_focus, cx);
        asked
    }

    /// Opens a dialog. Its number tells it from those before and after it.
    pub(crate) fn show(&mut self, modal: Modal, _: &Window, cx: &mut Context<Self>) -> u64 {
        self.news_travel = self.news_travel.wrapping_add(1);
        self.modal = Some(modal);
        // It would lie over the dialog.
        self.shows_limits = false;
        self.is_chosen = false;
        self.modal_scroll = ScrollHandle::new();
        self.asked += 1;
        self.asked_at = cx.background_executor().now();
        cx.notify();
        self.asked
    }

    pub(crate) fn is_open(&self, asked: u64) -> bool {
        self.modal.is_some() && self.asked == asked
    }

    /// Asks for the name of a terminal, or of the group of a project.
    pub(crate) fn ask_name(&mut self, what: Naming, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let (old, hint) = match &what {
            Naming::Terminal(session) => (store.given_name(Some(session)), later!("What it works on")),
            Naming::Group(id) => (
                store.state.projects.iter().find(|p| p.id == *id).and_then(|p| p.group.clone()),
                later!("Work, private, \u{2026}"),
            ),
            Naming::NewGroup(_) => (None, later!("Work, private, \u{2026}")),
            Naming::RenamedGroup(name) => (Some(name.clone()), later!("Work, private, \u{2026}")),
        };
        let field = self.field(hint, window, cx, |_, _, cx| cx.notify());
        if let Some(old) = old {
            field.input.update(cx, |input, cx| input.set_value(old, window, cx));
        }
        let input = field.input.clone();
        self.show(Modal::Name { what, field, is_busy: false, error: None }, window, cx);
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.set_selected_range(0..input.value().len(), cx);
        });
    }

    pub(crate) fn ask_forget(&mut self, project: ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_plain(Modal::Forget(project), window, cx);
    }

    pub(crate) fn ask_stop(&mut self, session: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_plain(Modal::Stop(session), window, cx);
    }

    pub(crate) fn ask_paste(&mut self, session: SessionId, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_plain(Modal::Paste { session, text }, window, cx);
    }

    pub(crate) fn ask_discard(
        &mut self,
        workspace: WorkspaceId,
        files: Vec<Discard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_plain(Modal::Discard(workspace, files), window, cx);
    }

    pub(crate) fn show_archives(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_plain(Modal::Archives, window, cx);
    }

    pub(crate) fn ask_agent(&mut self, notes: Vec<NoteId>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected().map(|w| w.id.clone()) else { return };
        self.ask_agent_in(workspace, notes, window, cx);
    }

    /// Starts an agent for a workspace that may not be the selected one.
    pub(crate) fn ask_agent_in(
        &mut self,
        workspace: WorkspaceId,
        notes: Vec<NoteId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kept = self.kept.prompts.remove(&workspace);
        self.brief(workspace, kept, notes, window, cx);
    }

    /// An agent has not started. What it was to do can be sent again, now or with the next one there.
    pub(crate) fn offer_again(&mut self, unsent: Briefing, window: &mut Window, cx: &mut Context<Self>) {
        let Briefing { kind, workspace, prompt, notes } = unsent;
        if self.modal.is_some() {
            self.kept.prompts.insert(workspace, (Some(kind), prompt));
            return;
        }
        self.brief(workspace, Some((Some(kind), prompt)), notes, window, cx);
    }

    pub(crate) fn brief(
        &mut self,
        workspace: WorkspaceId,
        before: Option<(Option<AgentKind>, String)>,
        notes: Vec<NoteId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = self.text(later!("What should it do? (optional)"), (3, 12), OnEnter::Accept, window, cx);
        let (before, text) = before.unwrap_or_default();
        prompt.input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        let own = prompt.input.entity_id();
        self.show(
            Modal::Agent { workspace: workspace.clone(), kinds: Vec::new(), chosen: 0, prompt, notes, offered: None },
            window,
            cx,
        );
        self.store.update(cx, |store, cx| store.ask(Request::FindAgents, cx));
        self.look_at_hooks(window, cx);
        let backend = self.store.read(cx).backend().clone();
        let scoped = backend.clone();
        let asked = workspace.clone();
        let installed = off_thread(move || scoped.request(Request::InstalledAgentsIn { workspace: asked }));
        cx.spawn(async move |shell, cx| {
            let found = match installed.recv().await {
                Ok(Ok(Reply::Installed(found))) => found,
                _ => {
                    let old = off_thread(move || backend.request(Request::InstalledAgents));
                    let Ok(Ok(Reply::Installed(found))) = old.recv().await else { return };
                    found
                }
            };
            let _ = shell.update(cx, |shell, cx| {
                let usual = before.map(StartsWith::Agent).or(shell.store.read(cx).settings.starts_with);
                // It can be another dialog by now, also about another worktree, where other programs are found.
                if let Some(Modal::Agent { prompt, kinds, chosen, .. }) = &mut shell.modal
                    && prompt.input.entity_id() == own
                {
                    // Whoever was quicker with the arrows has nothing to choose from yet.
                    *chosen = found.iter().position(|kind| usual == Some(StartsWith::Agent(*kind))).unwrap_or(0);
                    *kinds = found;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn ask_removal(&mut self, workspace: WorkspaceId, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = self.unsaved(&workspace, Path::new(""), cx).len();
        if unsaved > 0 {
            let known = self.store.read(cx).state.workspaces.iter().find(|known| known.id == workspace);
            let name = known.map(|known| known.name.clone()).unwrap_or_default();
            let first = tn!(
                unsaved,
                "Save or close {count} unsaved file in {name} first",
                "Save or close {count} unsaved files in {name} first",
                name = name
            );
            self.trouble = Some(first.into());
            return cx.notify();
        }
        self.keep_review_drafts_of(|own| *own == workspace, cx);
        let mode = RemovalMode::Archive;
        let modal = Modal::Removal {
            workspace: workspace.clone(),
            path: PathBuf::new(),
            plans: None,
            mode,
            confirmed: Vec::new(),
            is_busy: false,
            error: None,
        };
        self.ask_plain(modal, window, cx);
        self.plan(cx);
    }

    /// Asks what a removal would lose.
    fn plan(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Removal { workspace, .. }) = &self.modal else { return };
        let (id, asked) = (workspace.clone(), self.asked);
        let store = self.store.read(cx);
        let backend = store.backend().clone();
        let known = store.state.workspaces.iter().find(|known| known.id == id);
        if let (Some(known), Some(Modal::Removal { path, .. })) = (known, &mut self.modal) {
            *path = known.path.as_path().to_path_buf();
        }
        let saved = self.store.update(cx, |store, cx| store.saved_ack(cx));
        let plans = move || {
            let plan = |mode| match backend.request(Request::PlanRemoval { workspace: id.clone(), mode })? {
                Reply::Plan { facts, blockers } => Ok((facts, blockers)),
                _ => Err(Failure::new(FailureKind::Unavailable, t!("unexpected answer"))),
            };
            let (facts, archive) = plan(RemovalMode::Archive)?;
            let (_, delete) = plan(RemovalMode::Delete)?;
            Ok::<_, Failure>(Plans { facts: *facts, archive, delete })
        };
        cx.spawn(async move |shell, cx| {
            // The daemon tells what would be lost by what it has been given.
            let found = match saved.await {
                Ok(()) => off_thread(plans).recv().await,
                Err(failure) => Ok(Err(failure)),
            };
            let Ok(found) = found else { return };
            let _ = shell.update(cx, |shell, cx| {
                let is_open = shell.is_open(asked);
                let Some(Modal::Removal { plans, error, .. }) = shell.modal.as_mut().filter(|_| is_open) else {
                    return;
                };
                match found {
                    Ok(found) => *plans = Some(Box::new(found)),
                    Err(failure) => *error = Some(failure.message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let place = |workspace: &Workspace| {
            let project = store.state.projects.iter().find(|p| p.id == workspace.project);
            format!("{} / {}", project.map(|p| p.name.as_str()).unwrap_or_default(), workspace.name)
        };
        let mut agents: Vec<_> =
            store.state.agents.iter().filter(|agent| agent.is_alive() && agent.session.is_some()).collect();
        agents.sort_by_key(|agent| urgency(agent));
        let agents = agents.into_iter().map(|agent| {
            let own = store.state.workspaces.iter().find(|w| Some(&w.id) == agent.workspace.as_ref());
            let own = own.map_or_else(|| t!("No project").to_owned(), place);
            let text = store.label(agent);
            Entry {
                text: text.into(),
                detail: format!("{own} \u{b7} {}", doing(agent)).into(),
                also: "",
                state: Some((state_of(agent), agent.kind)),
                keys: None,
                does: Does::Agent(agent.id.clone()),
            }
        });
        let projects = store.shelves().into_iter().flat_map(|shelf| shelf.projects);
        let workspaces = projects.flat_map(|project| store.workspaces_of(&project.id)).map(|workspace| Entry {
            text: place(workspace).into(),
            detail: workspace.branch.clone().filter(|branch| *branch != workspace.name).unwrap_or_default().into(),
            also: "",
            state: None,
            keys: None,
            does: Does::Workspace(workspace.id.clone()),
        });
        let commands = COMMANDS.iter().filter(|command| command.is_here()).map(|command| Entry {
            text: command.shown().into(),
            also: if command.shown() == command.name { "" } else { command.name },
            detail: command
                .is_on
                .map_or("", |is_on| if is_on(&Switches::of(store)) { t!("on") } else { t!("off") })
                .into(),
            state: None,
            keys: Kbd::binding_for_action(command.action().as_ref(), None, window),
            does: Does::Command(command),
        });
        let entries: Vec<_> = agents.chain(workspaces).chain(commands).collect();
        let hint = later!("Go to an agent or a worktree, or run a command. Only commands: >");
        let query = self.field(hint, window, cx, |shell, _, cx| {
            if let Some(Modal::Palette { query, entries, found, at, scroll }) = &mut shell.modal {
                *found = matching(&query.input.read(cx).value(), entries);
                *at = 0;
                scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        query.input.update(cx, |input, cx| input.focus(window, cx));
        let found = (0..entries.len()).collect();
        self.show(Modal::Palette { query, entries, found, at: 0, scroll: ScrollHandle::new() }, window, cx);
    }

    /// Lists all files, to open one by a part of its name.
    pub(crate) fn ask_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected().map(|workspace| workspace.id.clone()) else { return };
        let query = self.field(later!("Name of a file, also with a line: main.rs:12"), window, cx, |shell, _, cx| {
            shell.find_files(cx);
        });
        query.input.update(cx, |input, cx| input.focus(window, cx));
        // The names from last time do until the new ones are there.
        let names = self.names.as_ref().filter(|(of, _)| *of == workspace).map(|(_, names)| names.clone());
        self.show(Modal::Files { query, names, found: Vec::new(), goal: None, at: 0, error: None }, window, cx);
        self.find_files(cx);
        let (backend, id) = (self.store.read(cx).backend().clone(), workspace.clone());
        let listed = off_thread(move || {
            // Sorting many names takes a moment, too.
            match backend.request(Request::Files { workspace: id, ask: FileAsk::Names })? {
                Reply::Files(FileAnswer::Names { names, .. }) => {
                    Ok(Arc::new(Names::new(names.into_iter().map(|name| name.0).collect())))
                }
                _ => Err(Failure::new(FailureKind::Unavailable, t!("unexpected answer"))),
            }
        });
        cx.spawn(async move |shell, cx| {
            let Ok(listed) = listed.recv().await else { return };
            let _ = shell.update(cx, |shell, cx| {
                if let Ok(new) = &listed {
                    shell.names = Some((workspace.clone(), new.clone()));
                }
                if shell.store.read(cx).ui.selected.as_ref() != Some(&workspace) {
                    return;
                }
                if let Some(Modal::Files { names, error, .. }) = &mut shell.modal {
                    match listed {
                        Ok(new) => *names = Some(new),
                        Err(failure) => *error = Some(failure.message),
                    }
                    shell.find_files(cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn find_files(&mut self, cx: &mut Context<Self>) {
        let recent = self.recent_files(cx);
        let Some(Modal::Files { query, names: Some(names), found, goal, at, .. }) = &mut self.modal else { return };
        (*found, *goal) = Self::find_names(names, &query.input.read(cx).value(), &recent);
        *at = 0;
        cx.notify();
    }

    /// Lists the declarations of the file in front, to go to one by name.
    pub(crate) fn ask_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.file_shown(window, cx) else { return };
        let (workspace, path, status, snapshot) = {
            let view = view.read(cx);
            (view.workspace.clone(), view.path.clone(), view.outline_status(), view.outline_snapshot())
        };
        let query = self.field(later!("Name of a declaration"), window, cx, |shell, _, cx| {
            shell.find_outline(cx);
        });
        query.input.update(cx, |input, cx| input.focus(window, cx));
        let (snapshot_generation, snapshot_version, outline) = match snapshot {
            Some((generation, version, outline)) => (generation, version, Some(outline)),
            None => (0, 0, None),
        };
        let found = outline.as_ref().map(|outline| outline.search("")).unwrap_or_default();
        let at = (!found.is_empty()).then_some(0);
        let watch = cx.observe(&view, |shell, view, cx| {
            let (path, workspace, status, snapshot) = {
                let view = view.read(cx);
                (view.path.clone(), view.workspace.clone(), view.outline_status(), view.outline_snapshot())
            };
            let Some(Modal::Outline(dialog)) = &mut shell.modal else { return };
            if dialog.workspace != workspace {
                return;
            }
            let mut changed = dialog.status != status;
            if dialog.path != path {
                dialog.path = path;
                changed = true;
            }
            let previous = dialog.choice.clone();
            let had_choices = !dialog.found.is_empty();
            let previous_was_unique = previous.is_none() || dialog.choice_unique;
            dialog.status = status;
            if matches!(status, OutlineStatus::Timeout | OutlineStatus::Unavailable | OutlineStatus::Unsupported)
                && dialog.outline.is_some()
            {
                dialog.outline = None;
                dialog.found.clear();
                dialog.at = None;
                dialog.snapshot_generation = 0;
                dialog.snapshot_version = 0;
                if status == OutlineStatus::Unsupported {
                    dialog.choice = None;
                    dialog.choice_unique = false;
                    dialog.lost_choice = true;
                }
                changed = true;
            }
            if let Some((generation, version, outline)) = snapshot
                && (dialog.outline.is_none()
                    || dialog.snapshot_generation != generation
                    || dialog.snapshot_version != version)
            {
                dialog.snapshot_generation = generation;
                dialog.snapshot_version = version;
                dialog.outline = Some(outline);
                let query = dialog.query.input.read(cx).value();
                dialog.found = dialog.outline.as_ref().map(|outline| outline.search(&query)).unwrap_or_default();
                let (at, choice) = if dialog.lost_choice || !previous_was_unique {
                    (None, None)
                } else {
                    dialog
                        .outline
                        .as_deref()
                        .map(|outline| outline_choice(outline, &dialog.found, previous.as_ref(), had_choices))
                        .unwrap_or((None, None))
                };
                if previous.is_some() && choice.is_none() {
                    dialog.lost_choice = true;
                }
                dialog.at = at;
                dialog.choice_unique = choice_is_unique(dialog.outline.as_deref(), choice.as_ref());
                dialog.choice = choice;
                dialog.scroll.scroll_to_item(dialog.at.unwrap_or(0), ScrollStrategy::Top);
                changed = true;
            }
            if changed {
                cx.notify();
            }
        });
        let mut dialog = OutlineDialog {
            query,
            workspace,
            path,
            outline,
            snapshot_generation,
            snapshot_version,
            status,
            found,
            at,
            choice: None,
            choice_unique: false,
            lost_choice: false,
            scroll: UniformListScrollHandle::new(),
            _watch: watch,
        };
        dialog.choose_row(at);
        self.show(Modal::Outline(Box::new(dialog)), window, cx);
        cx.notify();
    }

    fn find_outline(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Outline(dialog)) = &mut self.modal else { return };
        let query = dialog.query.input.read(cx).value();
        dialog.found = dialog.outline.as_ref().map(|outline| outline.search(&query)).unwrap_or_default();
        let at = (!dialog.found.is_empty()).then_some(0);
        dialog.choose_row(at);
        dialog.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn outline_list(&self, dialog: &OutlineDialog, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let field = div().px(dp(6.0)).py(dp(4.0)).border_b_1().border_color(palette.line);
        let field = field.child(Input::new(&dialog.query.input).appearance(false).bordered(false));
        let has_query = !dialog.query.input.read(cx).value().trim().is_empty();
        let remark = outline_remark(dialog.status, dialog.outline.as_deref(), dialog.found.is_empty(), has_query);
        let remark = remark.map(|text| div().p(dp(14.0)).text_color(palette.dim).child(text));
        let omitted = dialog.outline.as_ref().filter(|outline| outline.omitted > 0).map(|outline| {
            let count = outline.omitted;
            let row = div().px(dp(14.0)).py(dp(6.0)).text_size(theme::SMALL).text_color(palette.dim);
            row.child(tn!(count, "{count} more declaration is not shown", "{count} more declarations are not shown"))
        });
        let workspace = dialog.workspace.clone();
        let path = dialog.path.clone();
        let from = (dialog.snapshot_generation, dialog.snapshot_version);
        let list = dialog.outline.clone().filter(|_| !dialog.found.is_empty()).map(|outline| {
            let shell = cx.entity();
            let found: Arc<[usize]> = dialog.found.clone().into();
            let chosen = dialog.at;
            let count = found.len().min(14);
            let (workspace, path) = (workspace.clone(), path.clone());
            let list = uniform_list("outline", found.len(), move |range, _, cx| {
                shell.update(cx, |shell, cx| {
                    range
                        .map(|at| {
                            shell.outline_row(&outline, &found, at, chosen, has_query, &workspace, &path, from, cx)
                        })
                        .collect::<Vec<_>>()
                })
            });
            list.track_scroll(&dialog.scroll).h(dp(ENTRY * count as f32))
        });
        div()
            .min_h_0()
            .flex()
            .flex_col()
            .child(field)
            .children(list)
            .children(remark)
            .children(omitted)
            .into_any_element()
    }

    #[expect(clippy::too_many_arguments, reason = "one rendered row carries the dialog and its declaration")]
    fn outline_row(
        &self,
        outline: &Outline,
        found: &[usize],
        at: usize,
        chosen: Option<usize>,
        has_query: bool,
        workspace: &WorkspaceId,
        file: &Path,
        from: (u64, u64),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let Some(&index) = found.get(at) else { return div().into_any_element() };
        let Some(symbol) = outline.symbols.get(index) else { return div().into_any_element() };
        let Some(identity) = outline.identity(index) else { return div().into_any_element() };
        let source_unique = outline.find_after_change(&identity).is_some();
        let (workspace, file) = (workspace.clone(), file.to_path_buf());
        let depth = u16::try_from(symbol.depth.min(10)).unwrap_or(10);
        let indent = f32::from(depth) * 12.0;
        let path = outline
            .ancestors(index)
            .into_iter()
            .filter_map(|at| outline.symbols.get(at))
            .map(|symbol| symbol.name.as_str())
            .collect::<Vec<_>>()
            .join(" \u{203a} ");
        let row = div()
            .id(("outline-row", at))
            .flex()
            .items_center()
            .gap(dp(6.0))
            .h(dp(ENTRY))
            .w_full()
            .pl(dp(14.0 + indent))
            .pr(dp(14.0))
            .rounded(theme::ROUND)
            .cursor_pointer()
            .when(chosen == Some(at), |row| row.bg(palette.selected))
            .hover(|row| row.bg(palette.hover))
            .child(
                div()
                    .w(dp(16.0))
                    .flex_none()
                    .text_size(theme::SMALL)
                    .text_color(palette.faint)
                    .child(kind_mark(symbol.kind)),
            )
            .child(div().flex_1().min_w_0().truncate().child(symbol.name.clone()))
            .child(
                div()
                    .min_w_0()
                    .max_w(dp(if has_query { 200.0 } else { 150.0 }))
                    .truncate()
                    .text_size(theme::SMALL)
                    .text_color(palette.faint)
                    .child(if has_query { path } else { String::new() }),
            )
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.accept_outline(
                    workspace.clone(),
                    file.clone(),
                    identity.clone(),
                    from,
                    source_unique,
                    window,
                    cx,
                );
            }));
        row.into_any_element()
    }

    #[expect(clippy::too_many_arguments, reason = "the chosen row carries its file, identity, source, and uniqueness")]
    fn accept_outline(
        &mut self,
        workspace: WorkspaceId,
        path: PathBuf,
        identity: Identity,
        from: (u64, u64),
        source_unique: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.modal = None;
        let Some(view) = self.view_ready(&workspace, &path, cx).cloned() else {
            self.focus_tab(window, cx);
            return;
        };
        view.update(cx, |view, cx| {
            view.go_to_outline_identity_from(identity, Some(from), source_unique, window, cx);
        });
        cx.notify();
    }

    /// Enter, or the button that does it.
    pub(crate) fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An agent may have begun there since the dialog was opened, which says so by now.
        if let Some(Modal::Agent { workspace, offered: Some(_), .. }) = &self.modal
            && self.hindrance(workspace, cx).is_some()
        {
            return;
        }
        match &mut self.modal {
            Some(Modal::Worktree(_)) => self.accept_worktree(window, cx),
            Some(Modal::Pull(_)) => self.accept_pull(window, cx),
            Some(Modal::Check(_)) => self.accept_check(window, cx),
            Some(Modal::Turns(_)) => self.accept_turn(window, cx),
            Some(Modal::News(_)) => self.accept_news(window, cx),
            Some(Modal::Handover(_)) => self.accept_handover(window, cx),
            Some(Modal::Removal { workspace, path, plans, mode, confirmed, is_busy, error }) => {
                let Some(plans) = plans else { return };
                let blockers = if *mode == RemovalMode::Archive { &plans.archive } else { &plans.delete };
                if *is_busy || blockers.iter().any(|blocker| !confirmed.contains(blocker)) {
                    return;
                }
                (*is_busy, *error) = (true, None);
                let (workspace, path) = (workspace.clone(), path.clone());
                self.languages.update(cx, |languages, _| languages.leave(&path));
                let request = Request::RemoveWorktree { workspace, path, mode: *mode, confirmed: confirmed.clone() };
                self.run_modal(request, window, cx, |shell, reply, _, _, _| {
                    if let Reply::Removed { leftover: Some(place), .. } = reply {
                        let place = place.display();
                        shell.trouble =
                            Some(t!("removed, but some files could not be deleted: {place}", place = place).into());
                    }
                });
            }
            Some(Modal::Name { what, field, is_busy, error }) => {
                // Without a name it is called what it was called before.
                let name = Some(field.input.read(cx).value().trim().to_owned()).filter(|name| !name.is_empty());
                let group = name.as_deref().and_then(group_name);
                let needs_name = matches!(what, Naming::NewGroup(_) | Naming::RenamedGroup(_));
                if needs_name && group.is_none() || std::mem::replace(is_busy, true) {
                    return;
                }
                *error = None;
                match what.clone() {
                    Naming::Terminal(session) => {
                        self.run_modal(Request::RenameSession { session, name }, window, cx, |_, _, _, _, _| {});
                    }
                    Naming::Group(project) => {
                        self.run_modal(Request::GroupProject { project, group }, window, cx, |_, _, _, _, _| {});
                    }
                    Naming::NewGroup(project) => {
                        let Some(group) = group else { return };
                        self.store.update(cx, |store, cx| store.add_group(&group, cx));
                        match project {
                            Some(project) => {
                                let request = Request::GroupProject { project, group: Some(group) };
                                self.run_modal(request, window, cx, |_, _, _, _, _| {});
                            }
                            None => self.dismiss(window, cx),
                        }
                    }
                    Naming::RenamedGroup(from) => {
                        let Some(to) = group else { return };
                        let request = Request::RenameGroup { from: from.clone(), to: Some(to.clone()) };
                        self.run_modal(request, window, cx, move |shell, _, _, _, cx| {
                            shell.store.update(cx, |store, cx| store.group_renamed(&from, Some(&to), cx));
                        });
                    }
                }
            }
            Some(Modal::Agent { workspace, kinds, chosen, prompt, notes, .. }) => {
                let Some(kind) = kinds.get(*chosen).copied() else { return };
                let text = prompt.input.read(cx).value().trim().to_owned();
                let briefing = Briefing { kind, workspace: workspace.clone(), prompt: text, notes: notes.clone() };
                self.modal = None;
                self.start_agent(briefing, window, cx);
            }
            Some(Modal::Palette { entries, found, at, .. }) => {
                let Some(does) = found.get(*at).and_then(|at| entries.get(*at)).map(|entry| entry.does.clone()) else {
                    return;
                };
                self.modal = None;
                self.focus_tab(window, cx);
                match does {
                    Does::Workspace(id) => {
                        self.store.update(cx, |store, cx| store.select(&id, cx));
                        self.focus_tab(window, cx);
                    }
                    Does::Agent(id) => self.show_agent(&id, window, cx),
                    Does::Command(command) => window.dispatch_action(command.action(), cx),
                }
                // Behind the command, which would do nothing below the tour.
                cx.defer_in(window, Self::show_around_new_user);
            }
            Some(Modal::Forget(project)) => {
                let project = project.clone();
                self.dismiss(window, cx);
                let all = self.store.read(cx).state.workspaces.iter().filter(|workspace| workspace.project == project);
                let own: Vec<_> = all.map(|workspace| workspace.id.clone()).collect();
                self.keep_review_drafts_of(|workspace| own.contains(workspace), cx);
                // The daemon refuses when text would be lost that nobody has saved, and says so. It hears of that first.
                let saved = self.store.update(cx, |store, cx| store.saved_ack(cx));
                cx.spawn(async move |shell, cx| {
                    let saved = saved.await;
                    let _ = shell.update(cx, |shell, cx| match saved {
                        Ok(()) => shell.ask(Request::ForgetProject { project, confirmed: Vec::new() }, cx),
                        Err(failure) => {
                            shell.trouble = Some(failure.message.into());
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Some(Modal::Stop(session)) => {
                let session = session.clone();
                self.dismiss(window, cx);
                self.end_session(&session, Request::CloseSession { session: session.clone(), force: true }, cx);
            }
            Some(Modal::Paste { session, text }) => {
                let (session, text) = (session.clone(), text.clone());
                self.dismiss(window, cx);
                if let Some(view) = self.pane(&session, window, cx).read(cx).view().cloned() {
                    view.update(cx, |view, cx| view.paste(&text, true, cx));
                }
            }
            Some(Modal::Discard(workspace, files)) => {
                let (workspace, files) = (workspace.clone(), files.clone());
                self.dismiss(window, cx);
                self.changes.update(cx, |panel, cx| panel.discard(&workspace, files, cx));
            }
            Some(Modal::Unsaved { .. }) => self.finish_closing(true, window, cx),
            Some(Modal::Delete { workspace, path, .. }) => {
                let (workspace, path) = (workspace.clone(), path.clone());
                self.dismiss(window, cx);
                self.take_away(workspace, path, Away::Forever, window, cx);
            }
            Some(Modal::Leave) => cx.quit(),
            Some(Modal::Renew { .. }) => self.renew_daemon(window, cx),
            Some(Modal::Files { found, goal, at, .. }) => {
                let Some(path) = found.get(*at).cloned() else { return };
                let goal = *goal;
                self.modal = None;
                self.open_file(path, true, goal, window, cx);
            }
            Some(Modal::Outline(dialog)) => {
                let Some(outline) = dialog.outline.clone() else {
                    if dialog.status == OutlineStatus::Timeout {
                        self.dismiss(window, cx);
                    }
                    return;
                };
                let Some(at) = dialog.at else { return };
                let Some(&index) = dialog.found.get(at) else { return };
                let Some(identity) = outline.identity(index) else { return };
                let (workspace, path) = (dialog.workspace.clone(), dialog.path.clone());
                let from = (dialog.snapshot_generation, dialog.snapshot_version);
                let source_unique = outline.find_after_change(&identity).is_some();
                self.accept_outline(workspace, path, identity, from, source_unique, window, cx);
            }
            Some(Modal::Decision(_)) => self.accept_decision(window, cx),
            Some(Modal::Look { .. }) => self.dismiss(window, cx),
            Some(Modal::Welcome(_)) => self.accept_welcome(window, cx),
            Some(Modal::Tour(_)) => self.step_tour(1, window, cx),
            Some(Modal::Computer(_)) => self.accept_permissions(window, cx),
            Some(Modal::Hooks { .. }) => self.accept_hooks(window, cx),
            Some(Modal::Settings(_)) => self.accept_setting(window, cx),
            Some(Modal::Backups(_)) => self.accept_backups(window, cx),
            Some(Modal::Archives | Modal::Costs(_)) | None => {}
        }
    }

    /// Escape, or a click beside the dialog.
    pub(crate) fn turn_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.modal {
            Some(Modal::Welcome(_)) => self.leave_welcome(cx),
            _ if self.is_in_setting(window, cx) => self.back_to_search(window, cx),
            _ => {
                if self.leave_shelf(window, cx) {
                    return;
                }
                self.keep_text(cx);
                self.dismiss(window, cx);
            }
        }
    }

    /// Runs a request of the dialog that is open, and closes it when that is done. When it fails, the dialog stays and says
    /// why. The user may have closed it meanwhile, or opened another one, which must not hear of it. `then` is told.
    pub(crate) fn run_modal(
        &mut self,
        request: Request,
        window: &Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Reply, bool, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.run_modal_with(move |backend| backend.request(request), window, cx, then);
    }

    /// The same with something that takes several requests.
    pub(crate) fn run_modal_with(
        &mut self,
        work: impl FnOnce(&dyn Backend) -> Result<Reply, Failure> + Send + 'static,
        window: &Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Reply, bool, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let backend = self.store.read(cx).backend().clone();
        let asked = self.asked;
        let reply = off_thread(move || work(backend.as_ref()));
        cx.spawn_in(window, async move |shell, cx| {
            let Ok(reply) = reply.recv().await else { return };
            let _ = shell.update_in(cx, |shell, window, cx| match reply {
                Ok(reply) => {
                    shell.kept.settle(asked, false);
                    let is_open = shell.is_open(asked);
                    if is_open {
                        shell.dismiss(window, cx);
                    }
                    then(shell, reply, is_open, window, cx);
                    cx.notify();
                }
                Err(failure) => {
                    shell.kept.settle(asked, true);
                    let is_open = shell.is_open(asked);
                    let again = match shell.modal.as_mut().filter(|_| is_open) {
                        Some(Modal::Name { is_busy, error, .. }) => {
                            (*is_busy, *error) = (false, Some(failure.message));
                            false
                        }
                        Some(Modal::Renew { is_busy, error, .. }) => {
                            (*is_busy, *error) = (false, Some(failure.message));
                            false
                        }
                        Some(Modal::Worktree(open)) => {
                            (open.is_busy, open.error) = (false, Some(failure.message));
                            false
                        }
                        Some(Modal::Pull(open)) => {
                            (open.is_busy, open.error) = (false, Some(failure.message));
                            false
                        }
                        Some(Modal::Handover(open)) => {
                            open.fail(failure);
                            false
                        }
                        Some(Modal::Turns(open)) => {
                            open.fail(failure);
                            false
                        }
                        Some(Modal::Check(open)) => {
                            (open.is_busy, open.error) = (false, Some(failure.message));
                            false
                        }
                        Some(Modal::Removal { is_busy, error, confirmed, .. }) => {
                            (*is_busy, *error) = (false, Some(failure.message));
                            // What was agreed to may not be what there is now.
                            confirmed.clear();
                            true
                        }
                        Some(Modal::Decision(open)) => {
                            (open.is_busy, open.error) = (false, Some(failure.message));
                            false
                        }
                        _ => {
                            shell.trouble = Some(failure.message.into());
                            false
                        }
                    };
                    if again {
                        shell.plan(cx);
                    }
                    // Nobody looked while it was busy.
                    shell.follow_ends(cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn modal_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let step: isize = match key {
            "escape" => {
                self.turn_away(window, cx);
                cx.stop_propagation();
                return;
            }
            "enter" if self.modal_focus.is_focused(window) || self.is_choosing_who(window) => {
                if self.is_chosen || !self.modal.as_ref().is_some_and(Modal::needs_choice) {
                    self.accept(window, cx);
                }
                return;
            }
            "down" => 1,
            "up" => -1,
            "left" | "right" if self.modal_focus.is_focused(window) => {
                if self.step_value(if key == "left" { -1 } else { 1 }, window, cx) {
                    cx.stop_propagation();
                }
                return;
            }
            _ => return,
        };
        if self.step_with_arrow(step, window, cx) {
            cx.stop_propagation();
        }
    }

    /// Returns whether the arrow was for the dialog.
    fn step_with_arrow(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Programs in terminals use the arrows all the time, so they may be meant for one.
        self.modal.as_ref().is_some_and(Modal::needs_choice)
            || self.step_in_form(step, window, cx)
            || self.step_on(step, window, cx)
    }

    /// The same while a text has the keyboard, which gets the arrows it needs itself.
    fn step_row(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.needs_arrows(cx) || !self.step_with_arrow(step, window, cx) {
            cx.propagate();
        }
    }

    /// The arrows to the sides belong to a text, unless they change what is chosen below it.
    fn step_side(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.step_value(step, window, cx) {
            cx.propagate();
        }
    }

    /// Tab goes to the next choice, and in dialogs without one to the next field. A text of several lines would take it.
    fn step_with_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        // It has fields as well, so the choice is left to the arrows.
        let has_fields = match &self.modal {
            Some(Modal::Handover(_)) => true,
            Some(Modal::Backups(open)) => open.has_fields(),
            _ => false,
        };
        if !has_fields && self.step_on(step, window, cx) {
            return;
        }
        if step < 0 { window.focus_prev(cx) } else { window.focus_next(cx) }
    }

    fn step_on(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Enter would still be for the field, and not for the setting that is chosen then.
        if self.is_in_setting(window, cx) {
            self.back_to_search(window, cx);
        }
        self.step_choice(step, cx)
    }

    /// Returns whether there is something to choose.
    fn step_choice(&mut self, step: isize, cx: &mut Context<Self>) -> bool {
        if self.modal.as_ref().is_some_and(Modal::needs_choice) {
            // Whoever completes a command in a shell presses Tab, too, and has not seen the dialog yet.
            if cx.background_executor().now().saturating_duration_since(self.asked_at) >= NOTICED {
                self.is_chosen = !self.is_chosen;
                cx.notify();
            }
            return true;
        }
        if let Some(Modal::Decision(open)) = &mut self.modal {
            open.step(step);
            cx.notify();
            return true;
        }
        if let Some(Modal::Handover(open)) = &mut self.modal {
            open.step(step);
            cx.notify();
            return true;
        }
        if let Some(Modal::Turns(open)) = &self.modal {
            if let Some(number) = open.beside(step) {
                self.choose_turn(number, cx);
            }
            return true;
        }
        if matches!(self.modal, Some(Modal::Settings(_))) {
            self.step_settings(step, cx);
            return true;
        }
        if matches!(self.modal, Some(Modal::Backups(_))) {
            self.step_backups(step, cx);
            return true;
        }
        if matches!(self.modal, Some(Modal::News(_))) {
            self.step_news(step, cx);
            return true;
        }
        if let Some(Modal::Outline(dialog)) = &mut self.modal {
            let count = dialog.found.len();
            if count > 0 {
                let next = match dialog.at {
                    Some(at) => {
                        at.saturating_add_signed(if step < 0 { step.saturating_add_unsigned(count) } else { step })
                            % count
                    }
                    None if step < 0 => count - 1,
                    None => 0,
                };
                dialog.choose_row(Some(next));
                dialog.scroll.scroll_to_item(next, ScrollStrategy::Center);
            }
            cx.notify();
            return true;
        }
        let hooks = self.count_hooks();
        let (at, count) = match &mut self.modal {
            Some(Modal::Hooks { chosen }) => {
                // The first step goes to one of the ends.
                let ends = if step < 0 { 0 } else { hooks.saturating_sub(1) };
                (chosen.get_or_insert(ends), hooks)
            }
            Some(Modal::Palette { at, found, .. }) => (at, found.len()),
            Some(Modal::Files { at, found, .. }) => (at, found.len()),
            Some(Modal::Agent { chosen, kinds, .. }) => (chosen, kinds.len()),
            _ => return false,
        };
        if count > 0 {
            *at = at.saturating_add_signed(if step < 0 { step.saturating_add_unsigned(count) } else { step }) % count;
        }
        if let Some(Modal::Palette { at, scroll, .. }) = &self.modal {
            scroll.scroll_to_item(*at);
        }
        cx.notify();
        true
    }

    pub(crate) fn button(
        &self,
        id: &'static str,
        label: &'static str,
        is_main: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let palette = Palette::get(cx);
        let button =
            div().id(id).flex_none().px(dp(12.0)).py(dp(5.0)).border_1().rounded(theme::ROUND).cursor_pointer();
        if is_main {
            button.bg(palette.text).border_color(palette.text).text_color(palette.ground).child(label)
        } else {
            let button = button.border_color(palette.line).text_color(palette.text);
            button.hover(|style| style.bg(palette.hover)).child(label)
        }
    }

    pub(crate) fn modal(&self, window: &Window, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = Palette::get(cx);
        let modal = self.modal.as_ref()?;
        let left = window.viewport_size().height - theme::pixels(ABOVE + LIST.1, cx);
        let high = left.max(theme::pixels(LEAST_LIST, cx)).min(theme::pixels(LIST.0, cx));
        let content = match modal {
            Modal::Worktree(open) => self.worktree_question(open, cx),
            Modal::Pull(open) => self.pull_question(open, cx),
            Modal::Check(open) => self.check_question(open, cx),
            Modal::Turns(open) => self.turns_question(open, cx),
            Modal::Handover(open) => self.handover_question(open, cx),
            Modal::Removal { workspace, path, plans, mode, confirmed, is_busy, error } => {
                let place = (workspace, path.as_path());
                self.removal_question(place, plans.as_deref(), *mode, confirmed, *is_busy, error.as_deref(), cx)
            }
            Modal::Name { what, field, is_busy, error } => {
                self.name_question(what, field, *is_busy, error.as_deref(), cx)
            }
            Modal::Agent { workspace, kinds, chosen, prompt, notes, offered } => {
                let hindrance = offered.as_ref().and_then(|_| self.hindrance(workspace, cx));
                self.agent_question(workspace, (kinds, *chosen), prompt, notes.len(), hindrance, cx)
            }
            Modal::Palette { query, entries, found, at, scroll } => {
                self.palette_list(query, entries, found, *at, scroll, cx)
            }
            Modal::Archives => self.archives_list(cx),
            Modal::News(list) => self.news_sheet(list, high, cx),
            Modal::Costs(open) => self.costs_sheet(open, cx),
            Modal::Look { form, before } => self.look_question(form, before, cx),
            Modal::Welcome(open) => self.welcome_sheet(open, cx),
            // It stands beside what it is about, and not in a sheet.
            Modal::Tour(_) => return None,
            Modal::Computer(open) => self.permissions_sheet(open, cx),
            Modal::Hooks { chosen } => self.hooks_sheet(*chosen, high, cx),
            Modal::Settings(form) => self.settings_sheet(form, (high, theme::pixels(LEAST_LIST, cx)), window, cx),
            Modal::Backups(form) => self.backups_sheet(form, cx),
            Modal::Files { query, names, found, at, error, .. } => {
                self.names_list(query, names.is_some(), found, *at, error.as_deref(), cx)
            }
            Modal::Outline(dialog) => self.outline_list(dialog, cx),
            Modal::Unsaved { path, is_busy, error, .. } => self.unsaved_question(path, *is_busy, error.as_deref(), cx),
            Modal::Delete { path, why, .. } => {
                let text = t!(
                    "Couldn't move \"{title}\" to the Trash ({why}). Delete it permanently? This cannot be undone.",
                    title = title(path),
                    why = why
                );
                self.question(t!("Delete"), text, t!("Delete"), cx)
            }
            Modal::Renew { is_busy, error, .. } => self.renew_sheet(*is_busy, error.as_deref(), cx),
            Modal::Leave => {
                let text = t!(
                    "The daemon keeps unsaved text, commit messages, and remarks while the window is closed, but it has not taken the latest ones. They would be lost."
                );
                self.question(t!("Close anyway?"), text.to_owned(), t!("Close and lose it"), cx)
            }
            Modal::Decision(open) => self.decision_question(open, cx),
            Modal::Forget(project) => {
                let known = self.store.read(cx).state.projects.iter().find(|known| known.id == *project);
                let name = known.map(|known| known.name.as_str()).unwrap_or_default();
                let text = t!(
                    "Only the entry here goes away. Its files, worktrees, and branches stay as they are, and its terminals go on. You can add it again."
                );
                self.question(t!("Remove {name} from the list?", name = name), text.to_owned(), t!("Remove"), cx)
            }
            Modal::Stop(session) => {
                let agent = self
                    .store
                    .read(cx)
                    .state
                    .agents
                    .iter()
                    .find(|agent| agent.is_alive() && agent.session.as_ref() == Some(session));
                let text = match agent {
                    Some(agent) => t!("{agent} runs in this terminal and ends with it.", agent = agent.kind.label()),
                    None => t!("Whatever runs in this terminal ends with it.").to_owned(),
                };
                self.question(t!("Close this terminal?"), text, t!("End it"), cx)
            }
            Modal::Discard(_, files) => {
                let (title, text) = describe_discard(files);
                self.question(title, text, t!("Discard"), cx)
            }
            Modal::Paste { text, .. } => {
                let lines = text.lines().count();
                let text = t!("It has {lines} lines and could run commands as soon as it is pasted.", lines = lines);
                self.question(t!("Paste this text?"), text, t!("Paste"), cx)
            }
        };
        let is_welcome = matches!(modal, Modal::Welcome(_));
        // Whoever changes the look wants to see the terminals meanwhile.
        let is_look = matches!(modal, Modal::Look { .. });
        let is_list = matches!(modal, Modal::Palette { .. } | Modal::Files { .. } | Modal::Outline(_));
        let above = theme::pixels(if is_welcome { 64.0 } else { ABOVE }, cx);
        let sheet = div()
            .id("modal")
            .occlude()
            .track_focus(&self.modal_focus)
            .key_context("Dialog")
            .on_key_down(cx.listener(Self::modal_key))
            .on_action(cx.listener(|shell, _: &NextChoice, window, cx| shell.step_with_tab(1, window, cx)))
            .on_action(cx.listener(|shell, _: &PreviousChoice, window, cx| shell.step_with_tab(-1, window, cx)))
            .on_action(cx.listener(|shell, _: &NextRow, window, cx| shell.step_row(1, window, cx)))
            .on_action(cx.listener(|shell, _: &PreviousRow, window, cx| shell.step_row(-1, window, cx)))
            .on_action(cx.listener(|shell, _: &NextValue, window, cx| shell.step_side(1, window, cx)))
            .on_action(cx.listener(|shell, _: &PreviousValue, window, cx| shell.step_side(-1, window, cx)))
            .w(dp(match modal {
                Modal::Welcome(_) => 700.0,
                Modal::Settings(_) => settings::WIDE,
                Modal::Backups(_) => 600.0,
                _ => 520.0,
            }))
            .max_w(window.viewport_size().width - theme::pixels(24.0, cx))
            .max_h(window.viewport_size().height - above - theme::pixels(24.0, cx))
            .flex()
            .flex_col()
            .bg(palette.panel)
            .border_1()
            .rounded(theme::ROUND_LARGE)
            .overflow_hidden()
            .border_color(palette.line)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .map(|sheet| {
                // A list goes to the edges, and scrolls below its field by itself.
                if is_list {
                    return sheet.child(content);
                }
                let content = div().p(dp(if is_welcome { 28.0 } else { 18.0 })).child(content);
                sheet.child(
                    div()
                        .id("modal-content")
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.modal_scroll)
                        .child(content),
                )
            });
        Some(
            div()
                .id("modal-ground")
                .occlude()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .map(|ground| if is_look { ground.justify_end().pr(dp(24.0)) } else { ground.justify_center() })
                .items_start()
                .pt(above)
                .when(!is_look, |ground| ground.bg(gpui::black().opacity(if palette.is_dark { 0.45 } else { 0.2 })))
                .on_mouse_down(MouseButton::Left, cx.listener(|shell, _, window, cx| shell.turn_away(window, cx)))
                .child(sheet),
        )
    }

    pub(crate) fn sheet(title: impl Into<SharedString>) -> Div {
        let title: SharedString = title.into();
        div()
            .flex()
            .flex_col()
            .gap(dp(12.0))
            .child(div().text_size(theme::TITLE).font_weight(gpui::FontWeight::SEMIBOLD).child(title))
    }

    pub(crate) fn buttons(&self, main: &'static str, is_ready: bool, cx: &Context<Self>) -> Div {
        let cancel = self.button("cancel", t!("Cancel"), false, cx);
        let accept = self.button("accept", main, true, cx).when(!is_ready, |button| button.opacity(0.4));
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(dp(8.0))
            .pt(dp(6.0))
            .child(cancel.on_click(cx.listener(|shell, _, window, cx| shell.turn_away(window, cx))))
            .child(accept.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))))
    }

    fn question(
        &self,
        title: impl Into<SharedString>,
        text: String,
        accept: &'static str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let text = div().text_color(palette.dim).child(text);
        let hint = div().flex_1().min_w_0().text_size(theme::SMALL).text_color(palette.faint);
        let hint = hint.child(t!("Tab, then Enter"));
        let cancel = self.button("cancel", t!("Cancel"), false, cx);
        let accept = self.button("accept", accept, self.is_chosen, cx);
        let buttons = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(dp(8.0))
            .pt(dp(6.0))
            .child(hint)
            .child(cancel.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))))
            .child(accept.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))));
        Self::sheet(title).child(text).child(buttons).into_any_element()
    }

    pub(crate) fn labelled(&self, label: &'static str, field: &Field, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let input = div().border_1().rounded(theme::ROUND).border_color(palette.line).bg(palette.ground);
        let input = input.child(Input::new(&field.input).appearance(false).bordered(false));
        let label = div().text_size(theme::SMALL).text_color(palette.dim).child(label);
        div().flex().flex_col().gap(dp(4.0)).child(label).child(input)
    }

    pub(crate) fn problem(error: Option<&str>, palette: Palette) -> Option<Div> {
        let error = error?.to_owned();
        let row = div().flex().items_start().gap(dp(8.0));
        Some(row.child(palette.mark(NodeState::Failed)).child(div().flex_1().min_w_0().child(error)))
    }

    #[expect(clippy::too_many_arguments, reason = "the fields of one question")]
    fn removal_question(
        &self,
        (workspace, path): (&WorkspaceId, &Path),
        plans: Option<&Plans>,
        mode: RemovalMode,
        confirmed: &[Blocker],
        is_busy: bool,
        error: Option<&str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let name = store.state.workspaces.iter().find(|w| w.id == *workspace).map(|w| w.name.clone());
        let sheet = Self::sheet(t!("Remove {name}", name = name.unwrap_or_default()));
        let sheet = sheet.child(div().truncate().text_color(palette.faint).child(path.display().to_string()));
        let Some(plans) = plans else {
            let text = div().text_color(palette.dim).child(t!("Looking what would be lost\u{2026}"));
            let cancel = self.button("cancel", t!("Cancel"), false, cx);
            let cancel = cancel.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx)));
            let text = if error.is_none() { Some(text) } else { None };
            let sheet = sheet.children(text).children(Self::problem(error, palette));
            return sheet.child(div().flex().justify_end().child(cancel)).into_any_element();
        };
        let choice = |id: &'static str, own: RemovalMode, title: &'static str, text: &'static str| {
            let is_chosen = own == mode;
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .p(dp(10.0))
                .border_1()
                .rounded(theme::ROUND)
                .border_color(if is_chosen { palette.text } else { palette.line })
                .cursor_pointer()
                .child(div().child(title))
                .child(div().text_size(theme::SMALL).text_color(palette.dim).child(text))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(Modal::Removal { mode, confirmed, .. }) = &mut shell.modal {
                        *mode = own;
                        confirmed.clear();
                        cx.notify();
                    }
                }))
        };
        let keep = t!("Keeps a copy of everything that is not committed, and can be restored.");
        let choices = div()
            .flex()
            .gap(dp(8.0))
            .child(choice("archive", RemovalMode::Archive, t!("Archive"), keep))
            .child(choice("delete", RemovalMode::Delete, t!("Delete"), t!("Nothing brings it back.")));
        let blockers = if mode == RemovalMode::Archive { &plans.archive } else { &plans.delete };
        let is_blocked = blockers.iter().any(|blocker| blocker.is_absolute());
        let rows: Vec<_> = blockers
            .iter()
            .enumerate()
            .map(|(at, blocker)| {
                let (blocker, text) = (*blocker, describe(*blocker, &plans.facts));
                let row = div().id(("blocker", at)).flex().items_center().gap(dp(8.0));
                if blocker.is_absolute() {
                    return row.child(palette.mark(NodeState::Failed)).child(div().flex_1().child(text));
                }
                let is_agreed = confirmed.contains(&blocker);
                let tick = div().size(dp(13.0)).flex_none().border_1().rounded(dp(3.0)).border_color(palette.dim);
                let tick = tick.when(is_agreed, |tick| tick.bg(palette.text));
                row.cursor_pointer().child(tick).child(div().flex_1().child(text)).on_click(cx.listener(
                    move |shell, _, _, cx| {
                        if let Some(Modal::Removal { confirmed, .. }) = &mut shell.modal {
                            if confirmed.contains(&blocker) {
                                confirmed.retain(|agreed| *agreed != blocker);
                            } else {
                                confirmed.push(blocker);
                            }
                            cx.notify();
                        }
                    },
                ))
            })
            .collect();
        let is_ready = !is_busy && !is_blocked && blockers.iter().all(|blocker| confirmed.contains(blocker));
        let action = match (is_busy, mode) {
            (true, _) => t!("Removing\u{2026}"),
            (false, RemovalMode::Archive) => t!("Archive"),
            (false, RemovalMode::Delete) => t!("Delete"),
        };
        sheet
            .child(choices)
            .children(rows)
            .children(Self::problem(error, palette))
            .child(self.buttons(action, is_ready, cx))
            .into_any_element()
    }

    fn name_question(
        &self,
        what: &Naming,
        field: &Field,
        is_busy: bool,
        error: Option<&str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let small = |text: &'static str| div().text_size(theme::SMALL).text_color(palette.faint).child(text);
        let sheet = match what {
            Naming::Terminal(_) => Self::sheet(t!("Rename this session"))
                .child(self.labelled(t!("Name"), field, cx))
                .child(small(t!("Leave it empty to show what the agent or the program tells."))),
            Naming::NewGroup(_) => Self::sheet(t!("New group"))
                .child(self.labelled(t!("Name"), field, cx))
                .child(small(t!("Drag projects onto its name, or use their menu."))),
            Naming::RenamedGroup(name) => {
                Self::sheet(t!("Rename the group {name}", name = name)).child(self.labelled(t!("Name"), field, cx))
            }
            Naming::Group(id) => {
                let name =
                    store.state.projects.iter().find(|p| p.id == *id).map(|p| p.name.clone()).unwrap_or_default();
                let known: Vec<_> = store.groups().into_iter().map(str::to_owned).collect();
                let known = known.into_iter().enumerate().map(|(at, group)| {
                    let input = field.input.clone();
                    let row = div()
                        .id(("group", at))
                        .px(dp(10.0))
                        .py(dp(4.0))
                        .border_1()
                        .rounded(theme::ROUND)
                        .border_color(palette.line);
                    row.cursor_pointer().hover(|style| style.bg(palette.hover)).child(group.clone()).on_click(
                        cx.listener(move |shell, _, window, cx| {
                            input.update(cx, |input, cx| input.set_value(group.clone(), window, cx));
                            shell.accept(window, cx);
                        }),
                    )
                });
                Self::sheet(t!("Group of {name}", name = name))
                    .child(div().flex().flex_wrap().gap(dp(6.0)).children(known))
                    .child(self.labelled(t!("Group"), field, cx))
                    .child(small(t!("Projects with the same group stand together. Leave it empty for none.")))
            }
        };
        let buttons = self.buttons(if is_busy { t!("Saving\u{2026}") } else { t!("Save") }, !is_busy, cx);
        sheet.children(Self::problem(error, palette)).child(buttons).into_any_element()
    }

    fn agent_question(
        &self,
        workspace: &WorkspaceId,
        (kinds, chosen): (&[AgentKind], usize),
        prompt: &Text,
        notes: usize,
        hindrance: Option<&'static str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let rows = kinds.iter().enumerate().map(|(at, kind)| {
            Self::chip(Some(*kind), at == chosen, palette).id(("kind", at)).on_click(cx.listener(
                move |shell, _, _, cx| {
                    if let Some(Modal::Agent { chosen, .. }) = &mut shell.modal {
                        *chosen = at;
                        cx.notify();
                    }
                },
            ))
        });
        let rows = div().flex().flex_wrap().gap(dp(6.0)).children(rows);
        let workspaces = &self.store.read(cx).state.workspaces;
        let place = workspaces.iter().find(|w| w.id == *workspace).map(|w| w.name.clone()).unwrap_or_default();
        Self::sheet(t!("Start an agent in {place}", place = place))
            .child(rows)
            .child(self.text_field(t!("Prompt"), prompt, cx))
            .child(Self::hint(t!("Enter starts it. Shift+Enter begins a new line. Tab goes to the next agent."), cx))
            .children((notes > 0).then(|| {
                div().text_color(palette.dim).child(tn!(
                    notes,
                    "It also gets your note about the changes.",
                    "It also gets your {count} notes about the changes."
                ))
            }))
            .children(kinds.get(chosen).and_then(|kind| self.hooks_remark(*kind, cx)))
            .children(hindrance.map(|why| div().text_color(palette.danger).child(why)))
            .child(self.buttons(t!("Start"), !kinds.is_empty() && hindrance.is_none(), cx))
            .into_any_element()
    }

    fn palette_list(
        &self,
        query: &Field,
        entries: &[Entry],
        found: &[usize],
        chosen: usize,
        scroll: &ScrollHandle,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        // What was looked for is sorted by how well it fits, so it has no parts.
        let has_parts = query.input.read(cx).value().trim().is_empty();
        let mut last = None;
        let rows = found.iter().filter_map(|at| entries.get(*at)).enumerate().map(|(at, entry)| {
            let part = Some(entry.section()).filter(|part| has_parts && last.replace(*part) != Some(*part));
            let part = part.map(|part| {
                let part = div().px(dp(14.0)).pt(dp(8.0)).pb(dp(3.0)).child(part);
                part.text_size(theme::SMALL).text_color(palette.faint)
            });
            let row = div()
                .id(("entry", at))
                .flex()
                .items_center()
                .gap(dp(8.0))
                .h(dp(ENTRY))
                .mx(dp(6.0))
                .px(dp(8.0))
                .rounded(theme::ROUND)
                .cursor_pointer()
                .map(|row| if at == chosen { row.bg(palette.selected) } else { row.hover(|s| s.bg(palette.hover)) })
                .children(entry.state.map(|(state, _)| palette.mark(state)))
                .children(entry.state.map(|(_, kind)| icon(icon_of(kind), dp(13.0), palette.text)))
                .child(div().flex_1().min_w_0().truncate().text_ellipsis_middle().child(entry.text.clone()))
                .child(
                    div()
                        .min_w_0()
                        .max_w(dp(260.0))
                        .truncate()
                        .text_ellipsis_middle()
                        .text_size(theme::SMALL)
                        .text_color(palette.dim)
                        .child(entry.detail.clone()),
                )
                .children(entry.keys.clone())
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if let Some(Modal::Palette { at: chosen, .. }) = &mut shell.modal {
                        *chosen = at;
                    }
                    shell.accept(window, cx);
                }));
            div().flex_none().flex().flex_col().children(part).child(row)
        });
        let rows: Vec<_> = rows.collect();
        let field = div().flex_none().px(dp(6.0)).py(dp(4.0)).border_b_1().border_color(palette.line);
        let field = field.child(Input::new(&query.input).appearance(false).bordered(false));
        let nothing =
            found.is_empty().then(|| div().p(dp(14.0)).text_color(palette.dim).child(t!("Nothing like this")));
        let list = div().id("entries").min_h_0().flex().flex_col().max_h(dp(ENTRY * 14.0)).overflow_y_scroll();
        let list = list.track_scroll(scroll).children(rows).children(nothing);
        div().min_h_0().flex().flex_col().child(field).child(list.py(dp(6.0))).into_any_element()
    }

    fn unsaved_question(&self, path: &Path, is_busy: bool, error: Option<&str>, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let text = t!("\"{title}\" has unsaved changes. Do you want to save before closing?", title = title(path));
        let cancel = self.button("cancel", t!("Cancel"), false, cx);
        let lose = self.button("lose", t!("Don't Save"), false, cx);
        let save = self.button("accept", if is_busy { t!("Saving\u{2026}") } else { t!("Save") }, true, cx);
        let buttons = div()
            .flex()
            .justify_end()
            .gap(dp(8.0))
            .pt(dp(6.0))
            .child(cancel.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))))
            .child(lose.on_click(cx.listener(|shell, _, window, cx| shell.finish_closing(false, window, cx))))
            .child(save.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))));
        Self::sheet(t!("Unsaved Changes"))
            .child(div().text_color(palette.dim).child(text))
            .children(Self::problem(error, palette))
            .child(buttons)
            .into_any_element()
    }

    fn names_list(
        &self,
        query: &Field,
        is_listed: bool,
        found: &[PathBuf],
        chosen: usize,
        error: Option<&str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        // The chosen one stays in view.
        let first = (chosen + 1).saturating_sub(MOST_FOUND);
        let rows = found.iter().enumerate().skip(first).take(MOST_FOUND).map(|(at, path)| {
            let folder = path.parent().map(|folder| folder.display().to_string()).unwrap_or_default();
            div()
                .id(("name", at))
                .flex()
                .items_center()
                .gap(dp(10.0))
                .h(dp(30.0))
                .mx(dp(6.0))
                .px(dp(8.0))
                .rounded(theme::ROUND)
                .cursor_pointer()
                .when(at == chosen, |row| row.bg(palette.selected))
                .child(file_icon(path, palette.dim))
                .child(div().flex_none().max_w(dp(280.0)).truncate().child(title(path)))
                .child(
                    div().flex_1().min_w_0().truncate().text_size(theme::SMALL).text_color(palette.dim).child(folder),
                )
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if let Some(Modal::Files { at: chosen, .. }) = &mut shell.modal {
                        *chosen = at;
                    }
                    shell.accept(window, cx);
                }))
        });
        let field = div().px(dp(6.0)).py(dp(4.0)).border_b_1().border_color(palette.line);
        let field = field.child(Input::new(&query.input).appearance(false).bordered(false));
        let has_query = !query.input.read(cx).value().trim().is_empty();
        let remark = match error {
            Some(why) => Some(why.to_owned()),
            None if !found.is_empty() => None,
            None if !is_listed => Some(t!("Looking for files\u{2026}").to_owned()),
            None => Some(if has_query { t!("No matching files") } else { t!("Type a part of the name") }.to_owned()),
        };
        let remark = remark.map(|text| div().p(dp(14.0)).text_color(palette.dim).child(text));
        let rows: Vec<_> = rows.collect();
        let rows = (!rows.is_empty())
            .then(|| div().id("names").min_h_0().overflow_y_scroll().flex().flex_col().py(dp(6.0)).children(rows));
        div().min_h_0().flex().flex_col().child(field).children(rows).children(remark).into_any_element()
    }

    fn archives_list(&self, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let now = crate::store::now();
        let rows = store.state.archives.iter().enumerate().map(|(at, archive)| {
            let (restore, discard) = (archive.id.clone(), archive.id.clone());
            let is_sure = self.discarding.as_ref() == Some(&archive.id);
            let small = |id: SharedString, label: &'static str| {
                let button =
                    div().id(id).px(dp(8.0)).py(dp(3.0)).border_1().rounded(theme::ROUND).border_color(palette.line);
                button.cursor_pointer().hover(|style| style.bg(palette.hover)).child(label)
            };
            let detail = format!(
                "{} \u{b7} {}",
                archive.workspace.branch.clone().unwrap_or_default(),
                crate::sidebar::ago(archive.archived_at, now)
            );
            div()
                .flex()
                .items_center()
                .gap(dp(8.0))
                .py(dp(5.0))
                .child(div().flex_none().child(archive.workspace.name.clone()))
                .child(div().flex_1().min_w_0().truncate().text_color(palette.dim).child(detail))
                .child(
                    small(format!("restore-{at}").into(), t!("Restore"))
                        .on_click(cx.listener(move |shell, _, window, cx| shell.restore(restore.clone(), window, cx))),
                )
                .child(
                    small(format!("discard-{at}").into(), if is_sure { t!("Really delete") } else { t!("Delete") })
                        .on_click(cx.listener(move |shell, _, _, cx| shell.discard(&discard, cx))),
                )
        });
        let nothing = div().text_color(palette.dim).child(t!("No worktree is archived."));
        let is_empty = store.state.archives.is_empty();
        let list = div().id("archive-list").flex().flex_col().max_h(dp(420.0)).overflow_y_scroll().children(rows);
        Self::sheet(t!("Archived worktrees")).child(list).children(is_empty.then_some(nothing)).into_any_element()
    }

    fn restore(&mut self, archive: ArchiveId, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
        self.store.update(cx, |store, cx| {
            store.ask_then(Request::RestoreArchive { archive }, cx, |store, reply, cx| {
                if let Reply::Restored { workspace, missing } = reply {
                    if !store.state.workspaces.iter().any(|w| w.id == workspace.id) {
                        store.state.workspaces.push((*workspace).clone());
                    }
                    store.select(&workspace.id, cx);
                    if let Some(place) = missing {
                        let text = t!("restored without its ignored files; {place} is gone", place = place.display());
                        cx.emit(crate::store::Trouble(Failure::new(FailureKind::NotFound, text)));
                    }
                }
            });
        });
    }

    /// Nothing brings an archive back, so the second click on the same one does it.
    fn discard(&mut self, archive: &ArchiveId, cx: &mut Context<Self>) {
        if self.discarding.as_ref() == Some(archive) {
            self.discarding = None;
            self.ask(Request::DiscardArchive { archive: archive.clone() }, cx);
        } else {
            self.discarding = Some(archive.clone());
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_unsupported_file_when_choosing_the_outline_remark_then_it_names_the_language() {
        // Given
        let status = OutlineStatus::Unsupported;

        // When
        let remark = outline_remark(status, None, true, false);

        // Then
        assert_eq!(remark, Some("This language has no outline."));
    }

    #[test]
    fn given_pending_and_broken_outline_states_when_choosing_the_remark_then_each_says_its_reason() {
        // Given
        let empty = Outline::default();
        let mut filled = Outline::default();
        filled.symbols.push(kw_core::outline::Symbol {
            name: "run".to_owned(),
            signature: "fn run()".to_owned(),
            kind: Kind::Function,
            line: 1,
            letter: 0,
            letters: 3,
            span: 0..10,
            at: 3,
            depth: 0,
            parent: None,
        });

        // When
        let pending = outline_remark(OutlineStatus::Pending, None, true, false);
        let pending_empty = outline_remark(OutlineStatus::Pending, Some(&empty), true, false);
        let timeout = outline_remark(OutlineStatus::Timeout, Some(&empty), true, false);
        let unavailable = outline_remark(OutlineStatus::Unavailable, Some(&empty), true, false);
        let no_declarations = outline_remark(OutlineStatus::Ready, Some(&empty), true, false);
        let missing = outline_remark(OutlineStatus::Ready, Some(&filled), true, true);

        // Then
        assert_eq!(pending, Some("Looking for declarations\u{2026}"));
        assert_eq!(pending_empty, Some("Looking for declarations\u{2026}"));
        assert_eq!(timeout, Some("The outline took too long to read, so it is not shown."));
        assert_eq!(unavailable, Some("The outline of this file cannot be read."));
        assert_eq!(no_declarations, Some("No declarations in this file"));
        assert_eq!(missing, Some("No matching declarations"));
    }

    fn sample_symbol(name: &str, line: u32, at: usize) -> kw_core::outline::Symbol {
        kw_core::outline::Symbol {
            name: name.to_owned(),
            signature: name.to_owned(),
            kind: Kind::Function,
            line,
            letter: 0,
            letters: u32::try_from(name.chars().count()).unwrap(),
            span: at..at + name.len(),
            at,
            depth: 0,
            parent: None,
        }
    }

    #[test]
    fn given_identical_declarations_when_checking_whether_a_choice_is_unique_then_only_a_single_match_counts() {
        // Given
        let outline =
            Outline { symbols: vec![sample_symbol("run", 1, 0), sample_symbol("run", 2, 20)], ..Outline::default() };
        let chosen = outline.identity(0).unwrap();
        let unique = Outline { symbols: vec![sample_symbol("run", 1, 0)], ..Outline::default() };

        // When
        let duplicated = choice_is_unique(Some(&outline), Some(&chosen));
        let single = choice_is_unique(Some(&unique), Some(&chosen));
        let missing = choice_is_unique(None, Some(&chosen));

        // Then
        assert!(!duplicated);
        assert!(single);
        assert!(!missing);
    }

    #[test]
    fn given_a_chosen_declaration_after_a_timeout_when_the_outline_returns_then_it_is_restored() {
        // Given
        let outline = Outline {
            symbols: vec![sample_symbol("first", 1, 0), sample_symbol("second", 2, 20)],
            ..Outline::default()
        };
        let found = outline.search("");
        let chosen = outline.identity(1).unwrap();

        // When
        let restored = outline_choice(&outline, &found, Some(&chosen), false);
        let initial = outline_choice(&outline, &found, None, false);

        // Then
        assert_eq!(restored, (Some(1), Some(chosen)));
        assert_eq!(initial, (Some(0), outline.identity(0)));
    }
}
