//! Questions in front of the window: new worktrees, their removal, starting agents, and the palette.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Action, AnyElement, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use kw_app::api::{Failure, FailureKind, FileAnswer, FileAsk, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::files::Names;
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, ArchiveId, ProjectId, SessionId, WorkspaceId};
use kw_core::layout::TabId;
use kw_core::notes::Note;
use kw_core::project::{ProjectKind, group_name};
use kw_core::removal::{Blocker, Known, RemovalFacts, RemovalMode};
use kw_core::source_control::Discard;
use kw_core::ui::{StartsWith, TerminalLook};

use crate::assets::{icon, icon_of};
use crate::changes::describe_discard;
use crate::editor::{Goal, title};
use crate::link::off_thread;
use crate::look::LookForm;
use crate::open_files::Away;
use crate::palette::search;
use crate::permissions::Allowed;
use crate::questions::Question;
use crate::shell::{self, NextChoice, PreviousChoice, Shell};
use crate::store::state_of;
use crate::theme::Palette;
use crate::welcome::Welcome;

const MOST_FOUND: usize = 12;
/// So long it takes to see that a dialog has appeared.
const NOTICED: Duration = Duration::from_millis(500);

/// A line of text, and what happens when something is typed into it.
pub(crate) struct Field {
    pub(crate) input: Entity<InputState>,
    _events: Subscription,
}

pub(crate) enum Modal {
    Worktree {
        project: ProjectId,
        name: Field,
        base: Field,
        /// Being created right now.
        is_busy: bool,
        error: Option<String>,
    },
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
        prompt: Field,
        /// What it is told as well.
        notes: Vec<Note>,
    },
    Palette {
        query: Field,
        entries: Vec<Entry>,
        found: Vec<usize>,
        at: usize,
    },
    Archives,
    /// How terminals look, and how they did before.
    Look {
        form: LookForm,
        before: TerminalLook,
    },
    /// What somebody new is asked.
    Welcome(Box<Welcome>),
    Computer(Allowed),
    Decision(Question),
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
}

impl Modal {
    pub(crate) fn look_form(&self) -> Option<&LookForm> {
        match self {
            Self::Look { form, .. } => Some(form),
            Self::Welcome(open) => Some(open.look()),
            _ => None,
        }
    }

    pub(crate) fn look_form_mut(&mut self) -> Option<&mut LookForm> {
        match self {
            Self::Look { form, .. } => Some(form),
            Self::Welcome(open) => Some(open.look_mut()),
            _ => None,
        }
    }

    /// These can appear while the user is typing, or right before the Enter they meant for the terminal. So Enter does
    /// nothing until they have chosen it.
    fn needs_choice(&self) -> bool {
        matches!(self, Self::Stop(_) | Self::Paste { .. } | Self::Discard(..) | Self::Delete { .. } | Self::Leave)
    }

    /// Has it everything it shows?
    pub(crate) fn is_ready(&self) -> bool {
        match self {
            Self::Removal { plans, is_busy, .. } => plans.is_some() && !is_busy,
            Self::Worktree { is_busy, .. } | Self::Name { is_busy, .. } => !is_busy,
            Self::Agent { kinds, .. } => !kinds.is_empty(),
            Self::Decision(open) => open.is_ready(),
            Self::Files { names, .. } => names.is_some(),
            Self::Unsaved { is_busy, .. } => !is_busy,
            Self::Welcome(open) => open.is_ready(),
            Self::Computer(open) => open.is_ready(),
            Self::Palette { .. } | Self::Archives | Self::Look { .. } => true,
            Self::Stop(_) | Self::Paste { .. } | Self::Discard(..) | Self::Delete { .. } | Self::Leave => true,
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
    does: Does,
}

#[derive(Clone)]
enum Does {
    Workspace(WorkspaceId),
    Agent(AgentId),
    Command(fn() -> Box<dyn Action>),
}

/// `one` is what it is called when there is one of it.
fn count(known: Known<u32>, one: &str, several: &str) -> String {
    match known {
        Known::Yes(1) => format!("1 {one}"),
        Known::Yes(count) => format!("{count} {several}"),
        Known::Unknown => format!("an unknown number of {several}"),
    }
}

/// What would be lost, or why it cannot be removed, in the words of the user.
pub fn describe(blocker: Blocker, facts: &RemovalFacts) -> String {
    match blocker {
        Blocker::MainWorktree => "This is the main folder of the repository.".into(),
        Blocker::FolderProject => "This is a plain folder and not a worktree.".into(),
        Blocker::Locked => "Git has locked this worktree.".into(),
        Blocker::ContainsOtherWorktree => "Another worktree is inside this folder.".into(),
        Blocker::OutsidePrograms => {
            let count = count(facts.outside_programs, "program", "programs");
            format!("Other applications have {count} running in it. End them first.")
        }
        Blocker::Unverified => "Something could not be checked, so nobody can say what would be lost.".into(),
        Blocker::LiveSessions => format!("End {}", count(facts.live_sessions, "running terminal", "running terminals")),
        Blocker::Uncommitted => {
            format!("Lose {}", count(facts.uncommitted, "uncommitted change", "uncommitted changes"))
        }
        Blocker::OrphanCommits => {
            format!("Move {} without a branch to a new one", count(facts.orphan_commits, "commit", "commits"))
        }
        Blocker::OperationInProgress => "Lose the merge or rebase that is under way".into(),
        Blocker::Submodules => "Lose the repositories of its submodules".into(),
        Blocker::HiddenChanges => "Lose changes that git status does not show".into(),
        Blocker::IgnoredFiles => {
            format!("Lose {}", count(facts.ignored_files, "ignored file or folder", "ignored files and folders"))
        }
        Blocker::UnsavedFiles => {
            format!("Lose unsaved text in {}", count(Known::Yes(facts.unsaved_files), "file", "files"))
        }
        Blocker::MissingFolder => "Forget a folder that is not there. If it comes back, staged changes are lost".into(),
    }
}

fn entry(text: impl Into<SharedString>, detail: impl Into<SharedString>, does: Does) -> Entry {
    Entry { text: text.into(), detail: detail.into(), does }
}

fn commands() -> Vec<Entry> {
    fn command(text: &'static str, does: fn() -> Box<dyn Action>) -> Entry {
        entry(text, "", Does::Command(does))
    }
    vec![
        command("New worktree\u{2026}", || Box::new(shell::NewWorktree)),
        command("Remove worktree\u{2026}", || Box::new(shell::RemoveWorktree)),
        command("New terminal", || Box::new(shell::NewTerminal)),
        command("Start agent\u{2026}", || Box::new(shell::StartAgent)),
        command("Split right", || Box::new(shell::SplitRight)),
        command("Split down", || Box::new(shell::SplitDown)),
        command("Review changes", || Box::new(shell::ReviewChanges)),
        command("Review the whole branch", || Box::new(shell::ReviewBranch)),
        command("Class diagram of the changes", || Box::new(shell::ReviewClasses)),
        command("Show or hide changes", || Box::new(shell::ToggleChanges)),
        command("Open file\u{2026}", || Box::new(shell::OpenFileByName)),
        command("Files", || Box::new(shell::ShowFiles)),
        command("Search in all files", || Box::new(shell::SearchFiles)),
        command("Save file", || Box::new(crate::editor::Save)),
        command("Save all files", || Box::new(shell::SaveAll)),
        command("Save files by themselves, or stop that", || Box::new(shell::ToggleSaveAlone)),
        command("Wrap long lines in files, or stop that", || Box::new(crate::editor::ToggleFileWrap)),
        command("Format file", || Box::new(crate::editor::FormatFile)),
        command("Next problem in the file", || Box::new(crate::editor::NextProblem)),
        command("Go to definition", || Box::new(gpui_component::input::GoToDefinition)),
        command("Use language servers and linters, or stop that", || Box::new(shell::ToggleServers)),
        command("Restart language servers and linters", || Box::new(shell::RestartServers)),
        command("Close tab", || Box::new(shell::CloseTab)),
        command("Zoom", || Box::new(shell::Zoom)),
        command("Show agents", || Box::new(shell::ShowAgents)),
        command("Next agent that needs you", || Box::new(shell::NextWaiting)),
        command("Back to where you were", || Box::new(shell::GoBack)),
        command("Toggle sidebar", || Box::new(shell::ToggleSidebar)),
        command("Answer the next question of a run", || Box::new(shell::NextDecision)),
        command("Find in the terminal", || Box::new(crate::terminal::Find)),
        command("Terminal look: background, theme, text size\u{2026}", || Box::new(shell::ChangeLook)),
        command("Set up killerwhale: default agent, look, first project\u{2026}", || Box::new(shell::SetUp)),
        command("Archived worktrees", || Box::new(shell::ShowArchives)),
        command("Permissions for computer use", || Box::new(shell::ShowPermissions)),
        command("Add project\u{2026}", || Box::new(shell::AddProject)),
    ]
}

impl Shell {
    pub(crate) fn field(
        &self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        changed: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Field {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let events = cx.subscribe_in(&input, window, move |shell, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => shell.accept(window, cx),
            InputEvent::Change => changed(shell, window, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        Field { input, _events: events }
    }

    pub(crate) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modal = None;
        self.focus_tab(window, cx);
    }

    /// A question without a text field has the keyboard itself.
    pub(crate) fn ask_plain(&mut self, modal: Modal, window: &mut Window, cx: &mut Context<Self>) -> u64 {
        let asked = self.show(modal, window, cx);
        window.focus(&self.modal_focus, cx);
        asked
    }

    /// Opens a dialog. Its number tells it from those before and after it.
    pub(crate) fn show(&mut self, modal: Modal, _: &Window, cx: &mut Context<Self>) -> u64 {
        self.modal = Some(modal);
        self.is_chosen = false;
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
        let (old, placeholder) = match &what {
            Naming::Terminal(session) => (store.given_name(Some(session)), "What it works on"),
            Naming::Group(id) => (
                store.state.projects.iter().find(|p| p.id == *id).and_then(|p| p.group.clone()),
                "Work, private, \u{2026}",
            ),
            Naming::NewGroup(_) => (None, "Work, private, \u{2026}"),
            Naming::RenamedGroup(name) => (Some(name.clone()), "Work, private, \u{2026}"),
        };
        let field = self.field(placeholder, window, cx, |_, _, cx| cx.notify());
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

    pub(crate) fn new_worktree(&mut self, project: Option<ProjectId>, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let is_git = |id: &ProjectId| store.state.projects.iter().any(|p| p.id == *id && p.kind == ProjectKind::Git);
        let current = store.selected().map(|workspace| workspace.project.clone());
        let Some(project) = project.or(current).filter(is_git) else {
            self.trouble = Some("worktrees need a project with a git repository".into());
            cx.notify();
            return;
        };
        let name = self.field("fix-login", window, cx, |_, _, cx| cx.notify());
        let base = self.field("main branch of the remote", window, cx, |_, _, _| {});
        name.input.update(cx, |input, cx| input.focus(window, cx));
        self.show(Modal::Worktree { project, name, base, is_busy: false, error: None }, window, cx);
    }

    pub(crate) fn ask_agent(&mut self, notes: Vec<Note>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected().map(|w| w.id.clone()) else { return };
        let prompt = self.field("What should it do? (optional)", window, cx, |_, _, _| {});
        prompt.input.update(cx, |input, cx| input.focus(window, cx));
        self.show(Modal::Agent { workspace, kinds: Vec::new(), chosen: 0, prompt, notes }, window, cx);
        self.store.update(cx, |store, cx| store.ask(Request::FindAgents, cx));
        let backend = self.store.read(cx).backend().clone();
        let installed = off_thread(move || backend.request(Request::InstalledAgents));
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Reply::Installed(found))) = installed.recv().await else { return };
            let _ = shell.update(cx, |shell, cx| {
                let usual = shell.store.read(cx).ui.starts_with;
                if let Some(Modal::Agent { kinds, chosen, .. }) = &mut shell.modal {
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
            let files = if unsaved == 1 { "file" } else { "files" };
            self.trouble = Some(format!("Save or close {unsaved} unsaved {files} in {name} first").into());
            return cx.notify();
        }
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
        let plans = off_thread(move || {
            let plan = |mode| match backend.request(Request::PlanRemoval { workspace: id.clone(), mode })? {
                Reply::Plan { facts, blockers } => Ok((facts, blockers)),
                _ => Err(Failure::new(FailureKind::Unavailable, "unexpected answer")),
            };
            let (facts, archive) = plan(RemovalMode::Archive)?;
            let (_, delete) = plan(RemovalMode::Delete)?;
            Ok::<_, Failure>(Plans { facts: *facts, archive, delete })
        });
        cx.spawn(async move |shell, cx| {
            let Ok(found) = plans.recv().await else { return };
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
        let mut entries: Vec<_> = Vec::new();
        for agent in store.state.agents.iter().filter(|agent| agent.is_alive() && agent.session.is_some()) {
            let place = store.state.workspaces.iter().find(|w| Some(&w.id) == agent.workspace.as_ref());
            let place = place.map(|w| w.name.clone()).unwrap_or_default();
            let given = store.given_name(agent.session.as_ref()).or_else(|| agent.task.clone());
            let text = format!("{} {}", agent.kind.label(), given.unwrap_or_default());
            let state = crate::theme::name(state_of(agent));
            entries.push(entry(text, format!("{place} \u{b7} {state}"), Does::Agent(agent.id.clone())));
        }
        for workspace in store.state.workspaces.iter().filter(|w| store.is_shown(w)) {
            let project = store.state.projects.iter().find(|p| p.id == workspace.project);
            let project = project.map(|p| p.name.clone()).unwrap_or_default();
            let branch = workspace.branch.clone().unwrap_or_default();
            entries.push(entry(
                format!("{project} / {}", workspace.name),
                branch,
                Does::Workspace(workspace.id.clone()),
            ));
        }
        entries.extend(commands());
        let query = self.field("Go to a workspace or agent, or run a command", window, cx, |shell, _, cx| {
            if let Some(Modal::Palette { query, entries, found, at }) = &mut shell.modal {
                let texts = entries.iter().map(|entry| entry.text.as_ref());
                *found = search(&query.input.read(cx).value(), texts);
                *at = 0;
                cx.notify();
            }
        });
        query.input.update(cx, |input, cx| input.focus(window, cx));
        let found = (0..entries.len()).collect();
        self.show(Modal::Palette { query, entries, found, at: 0 }, window, cx);
    }

    /// Lists all files, to open one by a part of its name.
    pub(crate) fn ask_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected().map(|workspace| workspace.id.clone()) else { return };
        let query = self.field("Name of a file, also with a line: main.rs:12", window, cx, |shell, _, cx| {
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
                _ => Err(Failure::new(FailureKind::Unavailable, "unexpected answer")),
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

    /// Enter, or the button that does it.
    pub(crate) fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.modal {
            Some(Modal::Worktree { project, name, base, is_busy, error }) => {
                let text = name.input.read(cx).value().trim().to_owned();
                if *is_busy || text.is_empty() {
                    return;
                }
                (*is_busy, *error) = (true, None);
                let base = Some(base.input.read(cx).value().trim().to_owned()).filter(|base| !base.is_empty());
                let request = Request::CreateWorktree { project: project.clone(), name: text, base, exact: false };
                self.run_modal(request, window, cx, |shell, reply, is_open, window, cx| {
                    if let Reply::Workspace(workspace) = reply {
                        // Whoever has closed the dialog is somewhere else now.
                        if !is_open {
                            return;
                        }
                        shell.store.update(cx, |store, cx| {
                            // The state with the new worktree may arrive after this answer.
                            if !store.state.workspaces.iter().any(|w| w.id == workspace.id) {
                                store.state.workspaces.push(workspace.clone());
                            }
                            store.select(&workspace.id, cx);
                        });
                        shell.start_usual(workspace.id, window, cx);
                    }
                });
            }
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
                        shell.trouble = Some(format!("removed, but some files could not be deleted: {place}").into());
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
            Some(Modal::Agent { workspace, kinds, chosen, prompt, notes }) => {
                let Some(kind) = kinds.get(*chosen).copied() else { return };
                let text = prompt.input.read(cx).value().trim().to_owned();
                let notes = notes.clone();
                let workspace = workspace.clone();
                self.modal = None;
                self.start_agent(kind, workspace, Some(text).filter(|text| !text.is_empty()), notes, window, cx);
            }
            Some(Modal::Palette { entries, found, at, .. }) => {
                let Some(does) = found.get(*at).and_then(|at| entries.get(*at)).map(|entry| entry.does.clone()) else {
                    return;
                };
                self.dismiss(window, cx);
                match does {
                    Does::Workspace(id) => {
                        self.store.update(cx, |store, cx| store.select(&id, cx));
                        self.focus_tab(window, cx);
                    }
                    Does::Agent(id) => self.show_agent(&id, window, cx),
                    Does::Command(action) => window.dispatch_action(action(), cx),
                }
            }
            Some(Modal::Stop(session)) => {
                let session = session.clone();
                self.dismiss(window, cx);
                self.ask(Request::CloseSession { session, force: true }, cx);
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
            Some(Modal::Files { found, goal, at, .. }) => {
                let Some(path) = found.get(*at).cloned() else { return };
                let goal = *goal;
                self.modal = None;
                self.open_file(path, true, goal, window, cx);
            }
            Some(Modal::Decision(_)) => self.accept_decision(window, cx),
            Some(Modal::Look { .. }) => self.dismiss(window, cx),
            Some(Modal::Welcome(_)) => self.accept_welcome(window, cx),
            Some(Modal::Computer(_)) => self.accept_permissions(window, cx),
            Some(Modal::Archives) | None => {}
        }
    }

    /// Escape, or a click beside the dialog.
    fn turn_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.modal {
            Some(Modal::Welcome(_)) => self.leave_welcome(cx),
            _ => self.dismiss(window, cx),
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
        let backend = self.store.read(cx).backend().clone();
        let asked = self.asked;
        let reply = off_thread(move || backend.request(request));
        cx.spawn_in(window, async move |shell, cx| {
            let Ok(reply) = reply.recv().await else { return };
            let _ = shell.update_in(cx, |shell, window, cx| match reply {
                Ok(reply) => {
                    let is_open = shell.is_open(asked);
                    if is_open {
                        shell.dismiss(window, cx);
                    }
                    then(shell, reply, is_open, window, cx);
                    cx.notify();
                }
                Err(failure) => {
                    let is_open = shell.is_open(asked);
                    let again = match shell.modal.as_mut().filter(|_| is_open) {
                        Some(Modal::Worktree { is_busy, error, .. } | Modal::Name { is_busy, error, .. }) => {
                            (*is_busy, *error) = (false, Some(failure.message));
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
            "enter" if self.modal_focus.is_focused(window) => {
                if self.is_chosen || !self.modal.as_ref().is_some_and(Modal::needs_choice) {
                    self.accept(window, cx);
                }
                return;
            }
            "down" => 1,
            "up" => -1,
            _ => return,
        };
        // Programs in terminals use the arrows all the time, so they may be meant for one.
        if self.modal.as_ref().is_some_and(Modal::needs_choice) || self.step_choice(step, cx) {
            cx.stop_propagation();
        }
    }

    /// Tab goes to the next choice, and in dialogs without one to the next field, which the toolkit does.
    fn step_with_tab(&mut self, step: isize, cx: &mut Context<Self>) {
        if !self.step_choice(step, cx) {
            cx.propagate();
        }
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
        let (at, count) = match &mut self.modal {
            Some(Modal::Palette { at, found, .. }) => (at, found.len().min(MOST_FOUND)),
            Some(Modal::Files { at, found, .. }) => (at, found.len()),
            Some(Modal::Agent { chosen, kinds, .. }) => (chosen, kinds.len()),
            _ => return false,
        };
        if count > 0 {
            *at = at.saturating_add_signed(if step < 0 { step.saturating_add_unsigned(count) } else { step }) % count;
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
        let button = div().id(id).flex_none().px(px(12.0)).py(px(5.0)).border_1().cursor_pointer();
        if is_main {
            button.bg(palette.text).border_color(palette.text).text_color(palette.ground).child(label)
        } else {
            let button = button.border_color(palette.line).text_color(palette.text);
            button.hover(|style| style.bg(palette.hover)).child(label)
        }
    }

    pub(crate) fn modal(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = Palette::get(cx);
        let modal = self.modal.as_ref()?;
        let content = match modal {
            Modal::Worktree { name, base, is_busy, error, .. } => {
                self.worktree_question(name, base, *is_busy, error.as_deref(), cx)
            }
            Modal::Removal { workspace, path, plans, mode, confirmed, is_busy, error } => {
                let place = (workspace, path.as_path());
                self.removal_question(place, plans.as_deref(), *mode, confirmed, *is_busy, error.as_deref(), cx)
            }
            Modal::Name { what, field, is_busy, error } => {
                self.name_question(what, field, *is_busy, error.as_deref(), cx)
            }
            Modal::Agent { workspace, kinds, chosen, prompt, notes } => {
                self.agent_question(workspace, kinds, *chosen, prompt, notes.len(), cx)
            }
            Modal::Palette { query, entries, found, at } => self.palette_list(query, entries, found, *at, cx),
            Modal::Archives => self.archives_list(cx),
            Modal::Look { form, before } => self.look_question(form, before, cx),
            Modal::Welcome(open) => self.welcome_sheet(open, cx),
            Modal::Computer(open) => self.permissions_sheet(open, cx),
            Modal::Files { query, names, found, at, error, .. } => {
                self.names_list(query, names.is_some(), found, *at, error.as_deref(), cx)
            }
            Modal::Unsaved { path, is_busy, error, .. } => self.unsaved_question(path, *is_busy, error.as_deref(), cx),
            Modal::Delete { path, why, .. } => {
                let text = format!(
                    "Couldn't move \"{}\" to the Trash ({why}). Delete it permanently? This cannot be undone.",
                    title(path)
                );
                self.question("Delete", text, "Delete", cx)
            }
            Modal::Leave => {
                let text = "The daemon keeps unsaved text, commit messages, and remarks while the window is closed, but it has not taken the latest ones. They would be lost.";
                self.question("Close anyway?", text.to_owned(), "Close and lose it", cx)
            }
            Modal::Decision(open) => self.decision_question(open, cx),
            Modal::Stop(session) => {
                let agent = self
                    .store
                    .read(cx)
                    .state
                    .agents
                    .iter()
                    .find(|agent| agent.is_alive() && agent.session.as_ref() == Some(session));
                let text = match agent {
                    Some(agent) => format!("{} runs in this terminal and ends with it.", agent.kind.label()),
                    None => "Whatever runs in this terminal ends with it.".to_owned(),
                };
                self.question("Close this terminal?", text, "End it", cx)
            }
            Modal::Discard(_, files) => {
                let (title, text) = describe_discard(files);
                self.question(title, text, "Discard", cx)
            }
            Modal::Paste { text, .. } => {
                let lines = text.lines().count();
                let text = format!("It has {lines} lines and could run commands as soon as it is pasted.");
                self.question("Paste this text?", text, "Paste", cx)
            }
        };
        let is_welcome = matches!(modal, Modal::Welcome(_));
        // Whoever changes the look wants to see the terminals meanwhile.
        let is_look = matches!(modal, Modal::Look { .. });
        let is_list = matches!(modal, Modal::Palette { .. } | Modal::Files { .. });
        let sheet = div()
            .id("modal")
            .occlude()
            .track_focus(&self.modal_focus)
            .key_context("Dialog")
            .on_key_down(cx.listener(Self::modal_key))
            .on_action(cx.listener(|shell, _: &NextChoice, _, cx| shell.step_with_tab(1, cx)))
            .on_action(cx.listener(|shell, _: &PreviousChoice, _, cx| shell.step_with_tab(-1, cx)))
            .w(px(if is_welcome { 700.0 } else { 520.0 }))
            .max_h(gpui::relative(0.8))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.line)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .map(|sheet| if is_list { sheet } else { sheet.p(px(if is_welcome { 28.0 } else { 18.0 })) })
            .child(content);
        Some(
            div()
                .id("modal-ground")
                .occlude()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .map(|ground| if is_look { ground.justify_end().pr(px(24.0)) } else { ground.justify_center() })
                .items_start()
                .pt(px(if is_welcome { 64.0 } else { 96.0 }))
                .when(!is_look, |ground| ground.bg(gpui::black().opacity(if palette.is_dark { 0.45 } else { 0.2 })))
                .on_mouse_down(MouseButton::Left, cx.listener(|shell, _, window, cx| shell.turn_away(window, cx)))
                .child(sheet),
        )
    }

    pub(crate) fn sheet(title: impl Into<SharedString>) -> Div {
        let title: SharedString = title.into();
        div().flex().flex_col().gap(px(12.0)).child(div().text_size(px(15.0)).child(title))
    }

    pub(crate) fn buttons(&self, main: &'static str, is_ready: bool, cx: &Context<Self>) -> Div {
        let cancel = self.button("cancel", "Cancel", false, cx);
        let accept = self.button("accept", main, true, cx).when(!is_ready, |button| button.opacity(0.4));
        div()
            .flex()
            .justify_end()
            .gap(px(8.0))
            .pt(px(6.0))
            .child(cancel.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))))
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
        let hint = div().flex_1().text_size(px(11.0)).text_color(palette.faint).child("Tab, then Enter");
        let cancel = self.button("cancel", "Cancel", false, cx);
        let accept = self.button("accept", accept, self.is_chosen, cx);
        let buttons = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .pt(px(6.0))
            .child(hint)
            .child(cancel.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))))
            .child(accept.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))));
        Self::sheet(title).child(text).child(buttons).into_any_element()
    }

    pub(crate) fn labelled(&self, label: &'static str, field: &Field, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let input = div().border_1().border_color(palette.line).bg(palette.ground);
        let input = input.child(Input::new(&field.input).appearance(false).bordered(false));
        let label = div().text_size(px(11.0)).text_color(palette.dim).child(label);
        div().flex().flex_col().gap(px(4.0)).child(label).child(input)
    }

    pub(crate) fn problem(error: Option<&str>, palette: Palette) -> Option<Div> {
        let error = error?.to_owned();
        let row = div().flex().items_start().gap(px(8.0));
        Some(row.child(palette.mark(NodeState::Failed)).child(div().flex_1().min_w_0().child(error)))
    }

    fn worktree_question(
        &self,
        name: &Field,
        base: &Field,
        is_busy: bool,
        error: Option<&str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_ready = !is_busy && !name.input.read(cx).value().trim().is_empty();
        Self::sheet("New worktree")
            .child(self.labelled("Name, also of the branch", name, cx))
            .child(self.labelled("Start from", base, cx))
            .children(Self::problem(error, Palette::get(cx)))
            .child(self.buttons(if is_busy { "Creating\u{2026}" } else { "Create" }, is_ready, cx))
            .into_any_element()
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
        let sheet = Self::sheet(format!("Remove {}", name.unwrap_or_default()));
        let sheet = sheet.child(div().truncate().text_color(palette.faint).child(path.display().to_string()));
        let Some(plans) = plans else {
            let text = div().text_color(palette.dim).child("Looking what would be lost\u{2026}");
            let cancel = self.button("cancel", "Cancel", false, cx);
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
                .p(px(10.0))
                .border_1()
                .border_color(if is_chosen { palette.text } else { palette.line })
                .cursor_pointer()
                .child(div().child(title))
                .child(div().text_size(px(11.0)).text_color(palette.dim).child(text))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(Modal::Removal { mode, confirmed, .. }) = &mut shell.modal {
                        *mode = own;
                        confirmed.clear();
                        cx.notify();
                    }
                }))
        };
        let keep = "Keeps a copy of everything that is not committed, and can be restored.";
        let choices = div()
            .flex()
            .gap(px(8.0))
            .child(choice("archive", RemovalMode::Archive, "Archive", keep))
            .child(choice("delete", RemovalMode::Delete, "Delete", "Nothing brings it back."));
        let blockers = if mode == RemovalMode::Archive { &plans.archive } else { &plans.delete };
        let is_blocked = blockers.iter().any(|blocker| blocker.is_absolute());
        let rows: Vec<_> = blockers
            .iter()
            .enumerate()
            .map(|(at, blocker)| {
                let (blocker, text) = (*blocker, describe(*blocker, &plans.facts));
                let row = div().id(("blocker", at)).flex().items_center().gap(px(8.0));
                if blocker.is_absolute() {
                    return row.child(palette.mark(NodeState::Failed)).child(div().flex_1().child(text));
                }
                let is_agreed = confirmed.contains(&blocker);
                let tick = div().size(px(13.0)).flex_none().border_1().border_color(palette.dim);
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
            (true, _) => "Removing\u{2026}",
            (false, RemovalMode::Archive) => "Archive",
            (false, RemovalMode::Delete) => "Delete",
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
        let small = |text: &'static str| div().text_size(px(11.0)).text_color(palette.faint).child(text);
        let sheet = match what {
            Naming::Terminal(_) => Self::sheet("Rename this session")
                .child(self.labelled("Name", field, cx))
                .child(small("Leave it empty to show what the agent or the program tells.")),
            Naming::NewGroup(_) => Self::sheet("New group")
                .child(self.labelled("Name", field, cx))
                .child(small("Drag projects onto its name, or use their menu.")),
            Naming::RenamedGroup(name) => {
                Self::sheet(format!("Rename the group {name}")).child(self.labelled("Name", field, cx))
            }
            Naming::Group(id) => {
                let name =
                    store.state.projects.iter().find(|p| p.id == *id).map(|p| p.name.clone()).unwrap_or_default();
                let known: Vec<_> = store.groups().into_iter().map(str::to_owned).collect();
                let known = known.into_iter().enumerate().map(|(at, group)| {
                    let input = field.input.clone();
                    let row = div().id(("group", at)).px(px(10.0)).py(px(4.0)).border_1().border_color(palette.line);
                    row.cursor_pointer().hover(|style| style.bg(palette.hover)).child(group.clone()).on_click(
                        cx.listener(move |shell, _, window, cx| {
                            input.update(cx, |input, cx| input.set_value(group.clone(), window, cx));
                            shell.accept(window, cx);
                        }),
                    )
                });
                Self::sheet(format!("Group of {name}"))
                    .child(div().flex().flex_wrap().gap(px(6.0)).children(known))
                    .child(self.labelled("Group", field, cx))
                    .child(small("Projects with the same group stand together. Leave it empty for none."))
            }
        };
        let buttons = self.buttons(if is_busy { "Saving\u{2026}" } else { "Save" }, !is_busy, cx);
        sheet.children(Self::problem(error, palette)).child(buttons).into_any_element()
    }

    fn agent_question(
        &self,
        workspace: &WorkspaceId,
        kinds: &[AgentKind],
        chosen: usize,
        prompt: &Field,
        notes: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let rows = kinds.iter().enumerate().map(|(at, kind)| {
            div()
                .id(("kind", at))
                .px(px(10.0))
                .py(px(4.0))
                .border_1()
                .border_color(if at == chosen { palette.text } else { palette.line })
                .text_color(if at == chosen { palette.text } else { palette.dim })
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(icon(icon_of(*kind), px(14.0), if at == chosen { palette.text } else { palette.dim }))
                .child(kind.label())
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(Modal::Agent { chosen, .. }) = &mut shell.modal {
                        *chosen = at;
                        cx.notify();
                    }
                }))
        });
        let rows = div().flex().flex_wrap().gap(px(6.0)).children(rows);
        let workspaces = &self.store.read(cx).state.workspaces;
        let place = workspaces.iter().find(|w| w.id == *workspace).map(|w| w.name.clone()).unwrap_or_default();
        Self::sheet(format!("Start an agent in {place}"))
            .child(rows)
            .child(self.labelled("Prompt", prompt, cx))
            .children((notes > 0).then(|| {
                let notes = if notes == 1 { "your note".to_owned() } else { format!("your {notes} notes") };
                div().text_color(palette.dim).child(format!("It also gets {notes} about the changes."))
            }))
            .child(self.buttons("Start", !kinds.is_empty(), cx))
            .into_any_element()
    }

    fn palette_list(
        &self,
        query: &Field,
        entries: &[Entry],
        found: &[usize],
        chosen: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let shown = found.iter().take(MOST_FOUND).filter_map(|at| entries.get(*at)).enumerate();
        let rows = shown.map(|(at, entry)| {
            div()
                .id(("entry", at))
                .flex()
                .items_center()
                .gap(px(10.0))
                .h(px(30.0))
                .px(px(14.0))
                .cursor_pointer()
                .when(at == chosen, |row| row.bg(palette.selected))
                .child(div().flex_1().min_w_0().truncate().child(entry.text.clone()))
                .child(div().flex_none().text_size(px(11.0)).text_color(palette.dim).child(entry.detail.clone()))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if let Some(Modal::Palette { at: chosen, .. }) = &mut shell.modal {
                        *chosen = at;
                    }
                    shell.accept(window, cx);
                }))
        });
        let field = div().px(px(6.0)).py(px(4.0)).border_b_1().border_color(palette.line);
        let field = field.child(Input::new(&query.input).appearance(false).bordered(false));
        let nothing = found.is_empty().then(|| div().p(px(14.0)).text_color(palette.dim).child("Nothing like this"));
        div().flex().flex_col().child(field).children(rows).children(nothing).into_any_element()
    }

    fn unsaved_question(&self, path: &Path, is_busy: bool, error: Option<&str>, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let text = format!("\"{}\" has unsaved changes. Do you want to save before closing?", title(path));
        let cancel = self.button("cancel", "Cancel", false, cx);
        let lose = self.button("lose", "Don't Save", false, cx);
        let save = self.button("accept", if is_busy { "Saving\u{2026}" } else { "Save" }, true, cx);
        let buttons = div()
            .flex()
            .justify_end()
            .gap(px(8.0))
            .pt(px(6.0))
            .child(cancel.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))))
            .child(lose.on_click(cx.listener(|shell, _, window, cx| shell.finish_closing(false, window, cx))))
            .child(save.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))));
        Self::sheet("Unsaved Changes")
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
                .gap(px(10.0))
                .h(px(30.0))
                .px(px(14.0))
                .cursor_pointer()
                .when(at == chosen, |row| row.bg(palette.selected))
                .child(div().flex_none().max_w(px(280.0)).truncate().child(title(path)))
                .child(div().flex_1().min_w_0().truncate().text_size(px(11.0)).text_color(palette.dim).child(folder))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if let Some(Modal::Files { at: chosen, .. }) = &mut shell.modal {
                        *chosen = at;
                    }
                    shell.accept(window, cx);
                }))
        });
        let field = div().px(px(6.0)).py(px(4.0)).border_b_1().border_color(palette.line);
        let field = field.child(Input::new(&query.input).appearance(false).bordered(false));
        let has_query = !query.input.read(cx).value().trim().is_empty();
        let remark = match error {
            Some(why) => Some(why.to_owned()),
            None if !found.is_empty() => None,
            None if !is_listed => Some("Looking for files\u{2026}".to_owned()),
            None => Some(if has_query { "No matching files" } else { "Type a part of the name" }.to_owned()),
        };
        let remark = remark.map(|text| div().p(px(14.0)).text_color(palette.dim).child(text));
        div().flex().flex_col().child(field).children(rows).children(remark).into_any_element()
    }

    fn archives_list(&self, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let now = crate::store::now();
        let rows = store.state.archives.iter().enumerate().map(|(at, archive)| {
            let (restore, discard) = (archive.id.clone(), archive.id.clone());
            let is_sure = self.discarding.as_ref() == Some(&archive.id);
            let small = |id: SharedString, label: &'static str| {
                let button = div().id(id).px(px(8.0)).py(px(3.0)).border_1().border_color(palette.line);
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
                .gap(px(8.0))
                .py(px(5.0))
                .child(div().flex_none().child(archive.workspace.name.clone()))
                .child(div().flex_1().min_w_0().truncate().text_color(palette.dim).child(detail))
                .child(
                    small(format!("restore-{at}").into(), "Restore")
                        .on_click(cx.listener(move |shell, _, window, cx| shell.restore(restore.clone(), window, cx))),
                )
                .child(
                    small(format!("discard-{at}").into(), if is_sure { "Really delete" } else { "Delete" })
                        .on_click(cx.listener(move |shell, _, _, cx| shell.discard(&discard, cx))),
                )
        });
        let nothing = div().text_color(palette.dim).child("No worktree is archived.");
        let is_empty = store.state.archives.is_empty();
        let list = div().id("archive-list").flex().flex_col().max_h(px(420.0)).overflow_y_scroll().children(rows);
        Self::sheet("Archived worktrees").child(list).children(is_empty.then_some(nothing)).into_any_element()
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
                        let text = format!("restored without its ignored files; {} is gone", place.display());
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
