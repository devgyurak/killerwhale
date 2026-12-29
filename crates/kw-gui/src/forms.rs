//! Dialogs with several fields: new worktrees with somebody to work in them, and new pull requests.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    MouseButton, ParentElement, StatefulInteractiveElement, Styled, Subscription, Window, div,
};
use gpui_component::input::{InputEvent, InputState, Textarea, TextareaState};
use kw_app::api::{Look, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::project::ProjectKind;
use kw_core::pull_request::{Agreed, PullPlan, is_into_itself};
use kw_core::source_control::Branch;
use kw_core::ui::StartsWith;

use crate::assets::{icon, icon_of};
use crate::dialogs::{Briefing, Field, Modal};
use crate::palette::search;
use crate::shell::Shell;
use crate::sidebar::ago;
use crate::store::now;
use crate::theme::{self, Palette, dp};
use crate::words::Hinted;

const MOST_BRANCHES: usize = 6;

/// Several lines of text.
pub(crate) struct Text {
    pub(crate) input: Entity<TextareaState>,
    _events: Subscription,
}

/// What Enter does in a text of several lines.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnEnter {
    /// Sends it, as in a chat. With Shift there is a new line.
    Accept,
    NewLine,
}

pub(crate) struct NewTree {
    pub(crate) project: ProjectId,
    pub(crate) name: Field,
    base: Field,
    /// None until the daemon has listed them.
    branches: Option<Arc<Vec<Branch>>>,
    /// What the user has typed, unlike a branch the arrows have put into the field.
    typed: String,
    at: Option<usize>,
    is_choosing: bool,
    /// The terminal, and the agents that are installed.
    choices: Vec<StartsWith>,
    starts: StartsWith,
    choice_focus: FocusHandle,
    prompt: Text,
    pub(crate) is_busy: bool,
    pub(crate) error: Option<String>,
}

pub(crate) struct PullForm {
    workspace: WorkspaceId,
    title: Field,
    body: Text,
    base: Field,
    is_draft: bool,
    /// None until the daemon has told it.
    plan: Option<PullPlan>,
    /// Title, text and base as they were suggested.
    suggested: Option<[String; 3]>,
    pub(crate) is_busy: bool,
    pub(crate) error: Option<String>,
}

impl NewTree {
    pub(crate) fn is_ready(&self) -> bool {
        !self.is_busy
    }

    /// The branches that fit what was typed, the last used first.
    fn found(&self) -> Vec<&Branch> {
        let Some(branches) = &self.branches else { return Vec::new() };
        let found = search(&self.typed, branches.iter().map(Branch::label));
        found.into_iter().filter_map(|at| branches.get(at)).collect()
    }

    /// The whole name of a branch from the list, so that no other one with the same short name is taken.
    fn base(&self, text: &str) -> Option<String> {
        let text = text.trim();
        let known = self.branches.iter().flat_map(|all| all.iter()).find(|branch| branch.label() == text);
        let name = known.map_or_else(|| text.to_owned(), |branch| branch.name.clone());
        Some(name).filter(|name| !name.is_empty())
    }
}

impl PullForm {
    fn needs_push(&self) -> bool {
        matches!(self.plan, Some(PullPlan::Possible { needs_push: true, .. }))
    }

    /// Why there can be none like this. None also while nobody knows yet.
    /// What the user sees, and agrees to with the button.
    fn agreed(&self) -> Option<Agreed> {
        match &self.plan {
            Some(PullPlan::Possible { from, head, .. }) => Some(Agreed { from: from.clone(), head: head.clone() }),
            _ => None,
        }
    }

    fn blocked(&self, base: &str) -> Option<String> {
        match &self.plan {
            Some(PullPlan::Blocked { why }) => Some(why.clone()),
            // One in another project has its owner in the name, so it is never the same.
            Some(PullPlan::Possible { from, .. }) if is_into_itself(base, "origin", from) => {
                Some(t!("A branch cannot be merged into itself. Make a worktree for the changes.").to_owned())
            }
            _ => None,
        }
    }

    fn texts(&self, cx: &App) -> [String; 3] {
        let line = |field: &Field| field.input.read(cx).value().trim().to_owned();
        [line(&self.title), self.body.input.read(cx).value().to_string(), line(&self.base)]
    }

    fn is_possible(&self, cx: &App) -> bool {
        let [title, _, base] = self.texts(cx);
        let is_known = self.plan.is_some() && self.blocked(&base).is_none();
        is_known && !self.is_busy && !title.is_empty() && !base.is_empty()
    }
}

/// What was written into dialogs that were closed. It is there again when they are opened the next time.
#[derive(Default)]
pub(crate) struct Kept {
    /// Name and prompt of a new worktree.
    trees: HashMap<ProjectId, [String; 2]>,
    /// Which agent, if that was known, and what it was to do.
    pub(crate) prompts: HashMap<WorkspaceId, (Option<AgentKind>, String)>,
    /// Title, text and base of a pull request.
    pulls: HashMap<WorkspaceId, [String; 3]>,
    /// By the number of a dialog that was closed while the daemon was at it. Only needed again when that fails.
    under_way: HashMap<u64, Written>,
}

enum Written {
    Tree(ProjectId, [String; 2]),
    Pull(WorkspaceId, [String; 3]),
}

impl Kept {
    /// The daemon has answered a dialog. What was written since then counts more.
    pub(crate) fn settle(&mut self, asked: u64, has_failed: bool) {
        match self.under_way.remove(&asked).filter(|_| has_failed) {
            Some(Written::Tree(project, texts)) => drop(self.trees.entry(project).or_insert(texts)),
            Some(Written::Pull(workspace, texts)) => drop(self.pulls.entry(workspace).or_insert(texts)),
            None => {}
        }
    }
}

impl Shell {
    /// Before a dialog goes away without having done anything.
    pub(crate) fn keep_text(&mut self, cx: &App) {
        match &self.modal {
            Some(Modal::Worktree(open)) => {
                let name = open.name.input.read(cx).value().trim().to_owned();
                let texts = [name, open.prompt.input.read(cx).value().to_string()];
                if open.is_busy {
                    self.kept.under_way.insert(self.asked, Written::Tree(open.project.clone(), texts));
                } else if texts.iter().any(|text| !text.trim().is_empty()) {
                    self.kept.trees.insert(open.project.clone(), texts);
                }
            }
            Some(Modal::Agent { workspace, kinds, chosen, prompt, offered, .. }) => {
                let text = prompt.input.read(cx).value().to_string();
                if let Some(offered) = offered {
                    // Ours can be had again, and must not take the place of what the user has begun to write.
                    if *offered != text && !text.trim().is_empty() {
                        let kept = self.kept.prompts.entry(workspace.clone());
                        kept.or_insert_with(|| (kinds.get(*chosen).copied(), text));
                    }
                } else if !text.trim().is_empty() {
                    self.kept.prompts.insert(workspace.clone(), (kinds.get(*chosen).copied(), text));
                }
            }
            Some(Modal::Pull(open)) => {
                let texts = open.texts(cx);
                let is_own = open.suggested.as_ref() != Some(&texts) && texts.iter().any(|text| !text.is_empty());
                if open.is_busy {
                    self.kept.under_way.insert(self.asked, Written::Pull(open.workspace.clone(), texts));
                } else if is_own {
                    self.kept.pulls.insert(open.workspace.clone(), texts);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn text(
        &self,
        hint: &'static str,
        lines: (usize, usize),
        on_enter: OnEnter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Text {
        let accepts = on_enter == OnEnter::Accept;
        let input = cx.new(|cx| {
            let input = TextareaState::new(window, cx).auto_grow(lines.0, lines.1).hinted(hint, window, cx);
            input.submit_on_enter(accepts)
        });
        let events = cx.subscribe_in(&input, window, move |shell, _, event, window, cx| match event {
            InputEvent::PressEnter { secondary, shift } if *secondary || accepts && !shift => shell.accept(window, cx),
            _ => {}
        });
        Text { input, _events: events }
    }

    pub(crate) fn new_worktree(&mut self, project: Option<ProjectId>, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let is_git = |id: &ProjectId| store.state.projects.iter().any(|p| p.id == *id && p.kind == ProjectKind::Git);
        let current = store.selected().map(|workspace| workspace.project.clone());
        let Some(project) = project.or(current).filter(is_git) else {
            self.trouble = Some(t!("worktrees need a project with a git repository").into());
            cx.notify();
            return;
        };
        let starts = store.settings.starts_with.unwrap_or(StartsWith::Terminal);
        let any = store.workspaces_of(&project).find(|workspace| workspace.present).map(|own| own.id.clone());
        let name = self.field("fix-login", window, cx, |_, _, cx| cx.notify());
        let base = Self::base_field(window, cx);
        let prompt = self.text(later!("What should it do? (optional)"), (3, 12), OnEnter::Accept, window, cx);
        let [own_name, own_prompt] = self.kept.trees.remove(&project).unwrap_or_default();
        name.input.update(cx, |input, cx| {
            input.set_value(own_name, window, cx);
            input.focus(window, cx);
        });
        prompt.input.update(cx, |input, cx| input.set_value(own_prompt, window, cx));
        let open = NewTree {
            project,
            name,
            base,
            branches: None,
            typed: String::new(),
            at: None,
            is_choosing: false,
            choices: vec![starts],
            starts,
            choice_focus: cx.focus_handle().tab_stop(true),
            prompt,
            is_busy: false,
            error: None,
        };
        let asked = self.show(Modal::Worktree(Box::new(open)), window, cx);
        self.store.update(cx, |store, cx| store.ask(Request::FindAgents, cx));
        self.fill(asked, Request::InstalledAgents, cx, |open, reply| {
            if let Reply::Installed(found) = reply {
                let agents = found.into_iter().map(StartsWith::Agent);
                open.choices = std::iter::once(StartsWith::Terminal).chain(agents).collect();
                // The usual one may not be there any more.
                if !open.choices.contains(&open.starts) {
                    open.starts = StartsWith::Terminal;
                }
            }
        });
        if let Some(workspace) = any {
            self.fill(asked, Request::Look { workspace, look: Look::Branches }, cx, |open, reply| {
                if let Reply::Branches(branches) = reply {
                    open.branches = Some(Arc::new(branches));
                }
            });
        }
    }

    /// Asks for something the open dialog can do without.
    fn fill(
        &self,
        asked: u64,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut NewTree, Reply) + 'static,
    ) {
        let reply = self.store.read(cx).request(request, cx);
        cx.spawn(async move |shell, cx| {
            let Ok(reply) = reply.await else { return };
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| {
                let is_open = shell.is_open(asked);
                if let Some(Modal::Worktree(open)) = shell.modal.as_mut().filter(|_| is_open) {
                    then(open, reply);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn base_field(window: &mut Window, cx: &mut Context<Self>) -> Field {
        let input = cx.new(|cx| InputState::new(window, cx).hinted(later!("main branch of the remote"), window, cx));
        let events = cx.subscribe_in(&input, window, |shell, input, event, window, cx| {
            let Some(Modal::Worktree(open)) = &mut shell.modal else { return };
            match event {
                InputEvent::PressEnter { .. } => return shell.accept(window, cx),
                InputEvent::Change => {
                    let value = input.read(cx).value();
                    let chosen = open.at.and_then(|at| open.found().get(at).map(|branch| branch.label().to_owned()));
                    if chosen.as_deref() != Some(&*value) {
                        (open.typed, open.at) = (value.to_string(), None);
                    }
                    open.is_choosing = true;
                }
                InputEvent::Focus => open.is_choosing = true,
                InputEvent::Blur => open.is_choosing = false,
            }
            cx.notify();
        });
        Field::new(input, events)
    }

    /// Is the keyboard at the row of agents, which takes no text?
    pub(crate) fn is_choosing_who(&self, window: &Window) -> bool {
        matches!(&self.modal, Some(Modal::Worktree(open)) if open.choice_focus.is_focused(window))
    }

    /// Are the arrows for the text that is written, and not for the agents beside it?
    pub(crate) fn needs_arrows(&self, cx: &Context<Self>) -> bool {
        match &self.modal {
            Some(Modal::Agent { prompt, .. }) => !prompt.input.read(cx).value().is_empty(),
            Some(Modal::Handover(open)) => open.has_text(cx),
            _ => false,
        }
    }

    /// The arrows go through the branches while somebody writes one, and through who works there. Returns whether they did.
    pub(crate) fn step_in_form(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(Modal::Worktree(open)) = &mut self.modal else { return false };
        if open.choice_focus.is_focused(window) {
            let count = open.choices.len();
            let at = open.choices.iter().position(|choice| *choice == open.starts).unwrap_or(0);
            let step = if step < 0 { count.saturating_sub(1) } else { 1 };
            open.starts = open.choices.get((at + step) % count.max(1)).copied().unwrap_or(open.starts);
            cx.notify();
            return true;
        }
        let found = open.found().len();
        if !open.base.input.focus_handle(cx).is_focused(window) || found == 0 {
            return false;
        }
        let at = match open.at {
            None if step < 0 => found - 1,
            None => 0,
            Some(at) if step < 0 => (at + found - 1) % found,
            Some(at) => (at + 1) % found,
        };
        self.take_branch(at, window, cx);
        true
    }

    fn take_branch(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Worktree(open)) = &mut self.modal else { return };
        let Some(label) = open.found().get(at).map(|branch| branch.label().to_owned()) else { return };
        open.at = Some(at);
        let input = open.base.input.clone();
        input.update(cx, |input, cx| input.set_value(label, window, cx));
        cx.notify();
    }

    pub(crate) fn accept_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Worktree(open)) = &mut self.modal else { return };
        let name = open.name.input.read(cx).value().trim().to_owned();
        if open.is_busy || name.is_empty() {
            return;
        }
        (open.is_busy, open.error) = (true, None);
        let base = open.base(&open.base.input.read(cx).value());
        let starts = open.starts;
        let prompt = open.prompt.input.read(cx).value().trim().to_owned();
        let request = Request::CreateWorktree { project: open.project.clone(), name, base, exact: false };
        self.run_modal(request, window, cx, move |shell, reply, is_open, window, cx| {
            let Reply::Workspace(workspace) = reply else { return };
            let id = workspace.id.clone();
            if !is_open {
                // Whoever has closed the dialog is somewhere else now. The agent begins there all the same.
                if let StartsWith::Agent(kind) = starts {
                    shell.start_quietly(Briefing { kind, workspace: id, prompt, notes: Vec::new() }, cx);
                }
                return;
            }
            shell.store.update(cx, |store, cx| {
                // The state with the new worktree may arrive after this answer.
                if !store.state.workspaces.iter().any(|known| known.id == id) {
                    store.state.workspaces.push(workspace);
                }
                store.select(&id, cx);
            });
            match starts {
                StartsWith::Agent(kind) => {
                    let briefing = Briefing { kind, workspace: id, prompt, notes: Vec::new() };
                    shell.start_agent(briefing, window, cx);
                }
                StartsWith::Terminal => shell.new_terminal(None, window, cx),
            }
        });
    }

    pub(crate) fn text_field(&self, label: &'static str, text: &Text, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let input = div().border_1().rounded(theme::ROUND).border_color(palette.line).bg(palette.ground);
        let input = input.child(Textarea::new(&text.input).appearance(false).bordered(false));
        let label = div().text_size(theme::SMALL).text_color(palette.dim).child(label);
        div().flex().flex_col().gap(dp(4.0)).child(label).child(input)
    }

    pub(crate) fn hint(text: &'static str, cx: &Context<Self>) -> Div {
        div().text_size(theme::SMALL).text_color(Palette::get(cx).faint).child(text)
    }

    /// Something to choose, with the picture of an agent.
    pub(crate) fn chip(kind: Option<AgentKind>, is_chosen: bool, palette: Palette) -> Div {
        let color = if is_chosen { palette.text } else { palette.dim };
        div()
            .px(dp(10.0))
            .py(dp(4.0))
            .border_1()
            .rounded(theme::ROUND)
            .border_color(if is_chosen { palette.text } else { palette.line })
            .text_color(color)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(dp(6.0))
            .children(kind.map(|kind| icon(icon_of(kind), dp(14.0), color)))
            .child(kind.map_or(t!("Terminal"), AgentKind::label))
    }

    pub(crate) fn worktree_question(&self, open: &NewTree, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let is_ready = !open.is_busy && !open.name.input.read(cx).value().trim().is_empty();
        let store = self.store.read(cx);
        let project = store.state.projects.iter().find(|project| project.id == open.project);
        let title =
            project.map_or_else(|| t!("New worktree").to_owned(), |own| t!("New worktree of {name}", name = own.name));
        let found = if open.is_choosing { open.found() } else { Vec::new() };
        let first = open.at.map_or(0, |at| (at + 1).saturating_sub(MOST_BRANCHES));
        let more = found.len().saturating_sub(first + MOST_BRANCHES);
        let now = now();
        let branches =
            found.iter().enumerate().skip(first).take(MOST_BRANCHES).map(|(at, branch)| {
                let time = u64::try_from(branch.time).unwrap_or(0).saturating_mul(1000);
                div()
                    .id(("branch", at))
                    .flex()
                    .items_center()
                    .gap(dp(10.0))
                    .h(dp(24.0))
                    .px(dp(6.0))
                    .rounded(theme::ROUND)
                    .cursor_pointer()
                    .map(|row| {
                        if open.at == Some(at) { row.bg(palette.selected) } else { row.hover(|s| s.bg(palette.hover)) }
                    })
                    .child(div().flex_1().min_w_0().truncate().text_ellipsis_middle().child(branch.label().to_owned()))
                    .child(div().flex_none().text_size(theme::SMALL).text_color(palette.dim).child(ago(time, now)))
                    // The list goes away when the field loses the keyboard, which is before a click would end.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |shell, _, window, cx| {
                            cx.stop_propagation();
                            shell.take_branch(at, window, cx);
                        }),
                    )
            });
        let branches: Vec<_> = branches.collect();
        let more = (more > 0).then(|| {
            let more = div().px(dp(10.0)).py(dp(3.0)).text_size(theme::SMALL).text_color(palette.dim);
            more.child(t!("{count} more", count = found.len() - first - MOST_BRANCHES))
        });
        let branches = (!branches.is_empty()).then(|| {
            let list = div()
                .mt(dp(-8.0))
                .p(dp(4.0))
                .border_1()
                .rounded(theme::ROUND)
                .border_color(palette.line)
                .bg(palette.ground);
            list.children(branches).children(more)
        });
        let choices = open.choices.iter().enumerate().map(|(at, choice)| {
            let kind = match choice {
                StartsWith::Agent(kind) => Some(*kind),
                StartsWith::Terminal => None,
            };
            let choice = *choice;
            Self::chip(kind, choice == open.starts, palette).id(("starts", at)).on_click(cx.listener(
                move |shell, _, _, cx| {
                    if let Some(Modal::Worktree(open)) = &mut shell.modal {
                        open.starts = choice;
                        cx.notify();
                    }
                },
            ))
        });
        let choices = div()
            .id("starts")
            .track_focus(&open.choice_focus)
            .mx(dp(-3.0))
            .p(dp(2.0))
            .border_1()
            .rounded(theme::ROUND)
            .border_color(gpui::transparent_black())
            .focus(|style| style.border_color(palette.dim))
            .flex()
            .flex_wrap()
            .gap(dp(6.0))
            .children(choices);
        let label = div().text_size(theme::SMALL).text_color(palette.dim).child(t!("Then start"));
        let choices = div().flex().flex_col().gap(dp(2.0)).child(label).child(choices);
        let has_agent = matches!(open.starts, StartsWith::Agent(_));
        Self::sheet(title)
            .child(self.labelled(t!("Name, also of the branch"), &open.name, cx))
            .child(self.labelled(t!("Start from"), &open.base, cx))
            .children(branches)
            .child(choices)
            .when(open.is_busy && has_agent, |sheet| {
                sheet.child(Self::hint(t!("The agent starts also when this is closed now."), cx))
            })
            .when(has_agent, |sheet| {
                let hint = Self::hint(t!("Enter creates it. Shift+Enter begins a new line."), cx);
                sheet.child(self.text_field(t!("Prompt"), &open.prompt, cx)).child(hint)
            })
            .children(Self::problem(open.error.as_deref(), palette))
            .child(self.buttons(if open.is_busy { t!("Creating\u{2026}") } else { t!("Create") }, is_ready, cx))
            .into_any_element()
    }

    /// Asks what a new pull request says. Nothing is sent before the user presses the button.
    pub(crate) fn ask_pull(&mut self, workspace: WorkspaceId, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.field(later!("What it does"), window, cx, |_, _, cx| cx.notify());
        let base = self.field("main", window, cx, |_, _, cx| cx.notify());
        let body = self.text(later!("Why, and what to look at (optional)"), (6, 14), OnEnter::NewLine, window, cx);
        let [own_title, own_body, own_base] = self.kept.pulls.remove(&workspace).unwrap_or_default();
        title.input.update(cx, |input, cx| {
            input.set_value(own_title, window, cx);
            input.focus(window, cx);
        });
        body.input.update(cx, |input, cx| input.set_value(own_body, window, cx));
        base.input.update(cx, |input, cx| input.set_value(own_base, window, cx));
        let fields = (title.input.clone(), base.input.clone(), body.input.clone());
        let open = PullForm {
            workspace: workspace.clone(),
            title,
            body,
            base,
            is_draft: false,
            plan: None,
            suggested: None,
            is_busy: false,
            error: None,
        };
        let asked = self.show(Modal::Pull(Box::new(open)), window, cx);
        let draft = self.store.read(cx).request(Request::Look { workspace, look: Look::PullDraft }, cx);
        cx.spawn_in(window, async move |shell, cx| {
            let draft = draft.await;
            // The window may be gone.
            let _ = shell.update_in(cx, |shell, window, cx| {
                let is_open = shell.is_open(asked);
                let Some(Modal::Pull(open)) = shell.modal.as_mut().filter(|_| is_open) else { return };
                cx.notify();
                let draft = match draft {
                    Ok(Reply::PullDraft(draft)) => draft,
                    Ok(_) => return,
                    Err(failure) => return open.error = Some(failure.message),
                };
                let suggested = [draft.title.trim(), &draft.body, draft.base.trim()].map(str::to_owned);
                (open.plan, open.suggested) = (Some(draft.plan), Some(suggested));
                let (title, base, body) = fields;
                // What the user was quicker to type stays.
                title.update(cx, |input, cx| {
                    if input.value().is_empty() {
                        input.set_value(draft.title, window, cx);
                    }
                });
                base.update(cx, |input, cx| {
                    if input.value().is_empty() {
                        input.set_value(draft.base, window, cx);
                    }
                });
                body.update(cx, |input, cx| {
                    if input.value().is_empty() {
                        input.set_value(draft.body, window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn accept_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Pull(open)) = &mut self.modal else { return };
        if !open.is_possible(cx) {
            return;
        }
        let ([title, body, base], push) = (open.texts(cx), open.needs_push());
        (open.is_busy, open.error) = (true, None);
        let workspace = open.workspace.clone();
        let request = Request::CreatePullRequest {
            workspace: workspace.clone(),
            base,
            title,
            body,
            draft: open.is_draft,
            // The daemon does it once nothing else is in the way.
            push,
            agreed: open.agreed(),
        };
        self.run_modal(request, window, cx, move |shell, _, _, _, cx| {
            shell.outcomes.update(cx, |outcomes, cx| outcomes.renew(&workspace, cx));
        });
    }

    pub(crate) fn pull_question(&self, open: &PullForm, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let blocked = open.blocked(open.base.input.read(cx).value().trim());
        let way = match &open.plan {
            Some(PullPlan::Possible { into, from, .. }) => {
                Some(t!("From {from} into {into}", from = from, into = into))
            }
            _ => None,
        };
        let way = way.map(|way| div().text_size(theme::SMALL).text_color(palette.dim).child(way));
        let tick = div().size(dp(13.0)).flex_none().border_1().rounded(dp(3.0)).border_color(palette.dim);
        let tick = tick.when(open.is_draft, |tick| tick.bg(palette.text));
        let draft = div().id("draft").flex().items_center().gap(dp(8.0)).cursor_pointer().child(tick);
        let draft = draft.child(t!("Create as draft")).on_click(cx.listener(|shell, _, _, cx| {
            if let Some(Modal::Pull(open)) = &mut shell.modal {
                open.is_draft = !open.is_draft;
                cx.notify();
            }
        }));
        let action = match (open.is_busy, open.needs_push()) {
            (true, _) => t!("Creating\u{2026}"),
            (false, true) => t!("Push and create"),
            (false, false) => t!("Create"),
        };
        Self::sheet(t!("New pull request"))
            .child(self.labelled(t!("Title"), &open.title, cx))
            .child(self.text_field(t!("Description"), &open.body, cx))
            .child(self.labelled(t!("Merge into"), &open.base, cx))
            .children(way)
            .child(draft)
            .children(Self::problem(open.error.as_deref().or(blocked.as_deref()), palette))
            .child(self.buttons(action, open.is_possible(cx), cx))
            .into_any_element()
    }
}
