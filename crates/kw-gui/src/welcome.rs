//! What a new user sees first, and the questions they are asked then: which agent they use most, how the terminals look, the
//! first project, and whether its tests run by themselves.
//!
//! What is answered counts at once. Whoever closes the window in between is asked the rest the next time.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use kw_app::api::{FailureKind, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::evidence::{CheckPlan, USUAL_MINUTES};
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::project::ProjectKind;
use kw_core::ui::{FirstSteps, StartsWith};

use crate::assets::{LOGO, LOGO_REVERSED, icon, icon_of};
use crate::dialogs::{Briefing, Field, Modal, NOTICED};
use crate::link::off_thread;
use crate::look::LookForm;
use crate::shell::{Shell, no_dialog};
use crate::store::Connection;
use crate::theme::{self, Palette, dp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Agent,
    Look,
    Project,
    Tests,
}

const STEPS: [Step; 4] = [Step::Agent, Step::Look, Step::Project, Step::Tests];
/// Only asked right after a project was added, so nobody begins or comes back later than here.
const PROJECT: usize = 2;

impl Step {
    fn title(self) -> &'static str {
        match self {
            Self::Agent => t!("Pick your default agent"),
            Self::Look => t!("Make it feel like home"),
            Self::Project => t!("Add your first project"),
            Self::Tests => t!("Test what agents say is done?"),
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::Agent => {
                t!("killerwhale works with every agent that runs in a terminal. New worktrees start with this one.")
            }
            Self::Look => t!("Terminals look as in your Ghostty, unless you choose something else here."),
            Self::Project => {
                t!(
                    "Choose a folder in a git repository. Agents you start in its terminals show up here, in whatever folder below it."
                )
            }
            Self::Tests => {
                t!(
                    "killerwhale can run the tests whenever an agent is done, and shows whether they pass. Nothing runs before you say so."
                )
            }
        }
    }
}

/// Between the choice of an agent that only reports with hooks and the next question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Offer {
    /// Nobody knows yet whether it has them.
    Looking,
    Asked,
    /// Something is left for the user to do.
    Installed,
}

/// The first project, once it is there, and how it is tested.
struct Tests {
    project: ProjectId,
    command: Field,
}

pub(crate) struct Welcome {
    /// Says where the user is, before the first question.
    greets: bool,
    at: usize,
    offer: Option<Offer>,
    /// Whether agents get hooks by themselves. None when the user has said that before.
    adds_hooks: Option<bool>,
    tests: Option<Tests>,
    /// Installed agents. None while the daemon looks for them.
    installed: Option<Vec<AgentKind>>,
    /// None until the user has chosen or the agents are known.
    chosen: Option<StartsWith>,
    look: LookForm,
    /// A folder that is in no repository, and may be added all the same.
    plain: Option<PathBuf>,
    is_busy: bool,
    error: Option<String>,
    /// Asked whether they really want to skip it.
    is_leaving: bool,
}

impl Welcome {
    pub(crate) fn look(&self) -> &LookForm {
        &self.look
    }

    pub(crate) fn look_mut(&mut self) -> &mut LookForm {
        &mut self.look
    }

    fn step(&self) -> Step {
        STEPS.get(self.at).copied().unwrap_or(Step::Project)
    }

    pub(crate) fn tests_command(&self) -> Option<&Field> {
        self.tests.as_ref().map(|tests| &tests.command)
    }

    /// The agent whose hooks are the question now.
    fn offered(&self) -> Option<AgentKind> {
        match (self.offer, self.chosen) {
            (Some(Offer::Asked | Offer::Installed), Some(StartsWith::Agent(kind))) => Some(kind),
            _ => None,
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.installed.is_some() && !self.is_busy
    }
}

impl Shell {
    /// Whoever has a project already, for example from the command line, knows their way.
    pub(crate) fn welcome_new_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let is_known = store.is_ready() && store.connection == Connection::Live;
        if self.is_welcomed || !is_known || self.modal.is_some() {
            return;
        }
        self.is_welcomed = true;
        let steps = store.ui.first_steps;
        if !steps.are_over && store.state.projects.is_empty() {
            self.show_welcome(steps.done, window, cx);
        }
    }

    pub(crate) fn show_welcome(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let look = self.look_form(window, cx);
        let welcome = Welcome {
            greets: at == 0,
            at: at.min(PROJECT),
            offer: None,
            adds_hooks: self.owes_word(cx).then_some(true),
            tests: None,
            installed: None,
            chosen: self.store.read(cx).settings.starts_with,
            look,
            plain: None,
            is_busy: false,
            error: None,
            is_leaving: false,
        };
        let asked = self.ask_plain(Modal::Welcome(Box::new(welcome)), window, cx);
        self.look_at_hooks(window, cx);
        let backend = self.store.read(cx).backend().clone();
        let installed = off_thread(move || backend.request(Request::InstalledAgents));
        cx.spawn(async move |shell, cx| {
            let Ok(found) = installed.recv().await else { return };
            // The window is gone.
            let _ = shell.update(cx, |shell, cx| {
                let is_open = shell.asked == asked;
                let Some(Modal::Welcome(open)) = shell.modal.as_mut().filter(|_| is_open) else { return };
                // Without an answer everything can still be chosen.
                let found = if let Ok(Reply::Installed(found)) = found { found } else { Vec::new() };
                open.chosen.get_or_insert(found.first().map_or(StartsWith::Terminal, |kind| StartsWith::Agent(*kind)));
                open.installed = Some(found);
                cx.notify();
            });
        })
        .detach();
    }

    fn change_welcome(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Welcome)) {
        if let Some(Modal::Welcome(open)) = &mut self.modal {
            change(open);
            cx.notify();
        }
    }

    fn remember_steps(&self, steps: FirstSteps, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.ui.first_steps = steps;
            store.save(cx);
        });
    }

    /// Escape and a click beside it do not throw the questions away at once.
    pub(crate) fn leave_welcome(&mut self, cx: &mut Context<Self>) {
        self.change_welcome(cx, |open| open.is_leaving = !open.is_leaving);
    }

    pub(crate) fn flip_hooks_choice(&mut self, cx: &mut Context<Self>) {
        self.change_welcome(cx, |open| open.adds_hooks = open.adds_hooks.map(|is_on| !is_on));
    }

    /// Whoever leaves the last question without an answer does not want what it is about, and gets to their project.
    fn end_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_steps(FirstSteps { done: STEPS.len(), are_over: true }, cx);
        let tests = if let Some(Modal::Welcome(open)) = &mut self.modal { open.tests.take() } else { None };
        self.dismiss(window, cx);
        if let Some(Tests { project, .. }) = tests {
            self.answer_tests(&project, cx);
            self.awaited = Some(project);
            self.enter_awaited(window, cx);
        }
    }

    fn ask_tests(&mut self, project: ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        // They are over when the window closes now. Then the project is asked about where it is shown.
        self.remember_steps(FirstSteps { done: STEPS.len(), are_over: true }, cx);
        let command = self.field("npm test", window, cx, |_, _, cx| cx.notify());
        command.input.update(cx, |input, cx| input.focus(window, cx));
        let tests = Tests { project: project.clone(), command };
        self.change_welcome(cx, |open| (open.at, open.is_busy, open.tests) = (PROJECT + 1, false, Some(tests)));
        // An Enter that was meant for the folder is no consent.
        self.asked_at = cx.background_executor().now();
        self.suggest_check(project, self.asked, window, cx);
    }

    /// Has the tests of the first project run by themselves from now on.
    fn turn_tests_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_noticed = cx.background_executor().now().saturating_duration_since(self.asked_at) >= NOTICED;
        let Some(Modal::Welcome(open)) = &mut self.modal else { return };
        let Some(tests) = &open.tests else { return };
        let (project, command) = (tests.project.clone(), tests.command.input.read(cx).value().trim().to_owned());
        if command.is_empty() || !is_noticed {
            return;
        }
        (open.is_busy, open.error) = (true, None);
        let plan =
            CheckPlan { project, command, setup: None, is_automatic: true, swaps: false, minutes: USUAL_MINUTES };
        let asked = self.asked;
        let reply = self.store.read(cx).request(Request::SetCheck(plan), cx);
        cx.spawn_in(window, async move |shell, cx| {
            let reply = reply.await;
            // The window is gone.
            let _ = shell.update_in(cx, |shell, window, cx| match reply {
                _ if !shell.is_open(asked) => {}
                Ok(_) => shell.end_welcome(window, cx),
                Err(failure) => shell.change_welcome(cx, |open| {
                    (open.is_busy, open.error) = (false, Some(failure.message));
                }),
            });
        })
        .detach();
        cx.notify();
    }

    /// The button that goes on, and Enter.
    pub(crate) fn accept_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_projects = !self.store.read(cx).state.projects.is_empty();
        let now = cx.background_executor().now();
        let is_noticed = now.saturating_duration_since(self.asked_at) >= NOTICED;
        let Some(Modal::Welcome(open)) = &mut self.modal else { return };
        if open.is_busy {
            return;
        }
        if open.is_leaving {
            open.is_leaving = false;
            return cx.notify();
        }
        if open.greets {
            open.greets = false;
            self.asked_at = now;
            return cx.notify();
        }
        let (step, at, adds_hooks) = (open.step(), open.at, open.adds_hooks);
        match step {
            // An Enter for the welcome, held a little too long, says nothing about hooks.
            Step::Agent if adds_hooks.is_some() && !is_noticed => return,
            Step::Agent => {
                // They are still looked for.
                let Some(chosen) = open.chosen else { return };
                self.store.update(cx, |store, cx| {
                    store.change_settings(|settings| settings.starts_with = Some(chosen), cx);
                });
                if let Some(wanted) = adds_hooks {
                    self.ask(Request::AnswerHooks { wanted }, cx);
                } else if let StartsWith::Agent(kind) = chosen
                    && self.offer_hooks(kind, window, cx)
                {
                    return;
                }
            }
            // It counted when it was typed or clicked.
            Step::Look => {}
            Step::Project if has_projects => return self.end_welcome(window, cx),
            Step::Project => return self.choose_first(window, cx),
            Step::Tests => return self.turn_tests_on(window, cx),
        }
        self.ask_next(at, window, cx);
    }

    /// Returns whether there is something to wait for before the next question.
    fn offer_hooks(&mut self, kind: AgentKind, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The daemon does it.
        let is_automatic = self.store.read(cx).state.adds_hooks;
        let Some(Modal::Welcome(open)) = &mut self.modal else { return false };
        let now = cx.background_executor().now();
        match open.offer {
            _ if is_automatic || kind.reports_by_itself() => return false,
            Some(Offer::Installed) => return false,
            // An Enter for the choice, held a little too long, is no consent.
            Some(Offer::Asked) if now.saturating_duration_since(self.asked_at) < NOTICED => {}
            Some(Offer::Asked) => self.set_hooks(kind, true, window, cx),
            None | Some(Offer::Looking) if !self.reports.are_known() => open.offer = Some(Offer::Looking),
            None | Some(Offer::Looking) if self.reports.missing(kind).is_some() => {
                (open.offer, self.asked_at) = (Some(Offer::Asked), now);
            }
            None | Some(Offer::Looking) => return false,
        }
        cx.notify();
        true
    }

    pub(crate) fn hooks_are_known(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(&self.modal, Some(Modal::Welcome(open)) if open.offer == Some(Offer::Looking) && !open.is_leaving) {
            self.accept_welcome(window, cx);
        }
    }

    pub(crate) fn hooks_were_set(&mut self, kind: AgentKind, window: &mut Window, cx: &mut Context<Self>) {
        let has_rest = self.reports.rest(kind).is_some();
        let is_missing = self.reports.missing(kind).is_some();
        let Some(Modal::Welcome(open)) = &mut self.modal else { return };
        if open.offer != Some(Offer::Asked) || open.chosen != Some(StartsWith::Agent(kind)) || is_missing {
            return;
        }
        if has_rest {
            open.offer = Some(Offer::Installed);
        } else {
            let at = open.at;
            self.ask_next(at, window, cx);
        }
    }

    fn ask_next(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let has_projects = !self.store.read(cx).state.projects.is_empty();
        let is_last = at + 1 == PROJECT && has_projects;
        if is_last {
            return self.end_welcome(window, cx);
        }
        let over = self.store.read(cx).ui.first_steps.are_over;
        self.remember_steps(FirstSteps { done: at + 1, are_over: over }, cx);
        self.change_welcome(cx, |open| (open.at, open.offer) = (at + 1, None));
    }

    fn choose_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("Add project").into()),
        };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |shell, cx| {
            let Ok(chosen) = chosen.await else { return };
            // The window is gone.
            let _ =
                shell.update_in(cx, |shell, window, cx| match chosen.map(|paths| paths.into_iter().flatten().next()) {
                    Ok(Some(path)) => shell.add_first(path, false, window, cx),
                    Ok(None) => {}
                    Err(error) => shell.change_welcome(cx, |open| open.error = Some(no_dialog(&error))),
                });
        })
        .detach();
    }

    /// Adds the first project, and starts in it what the user has chosen.
    pub fn add_first(&mut self, path: PathBuf, as_folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.change_welcome(cx, |open| (open.is_busy, open.error, open.plain) = (true, None, None));
        let asked = self.asked;
        let reply = self.store.read(cx).request(Request::AddProject { path: path.clone(), as_folder, group: None }, cx);
        cx.spawn_in(window, async move |shell, cx| {
            let reply = reply.await;
            // The window is gone.
            let _ = shell.update_in(cx, |shell, window, cx| match reply {
                Ok(Reply::Project(project)) => {
                    shell.store.update(cx, |store, cx| store.added(&project, None, cx));
                    let is_open = shell.is_open(asked);
                    if is_open && project.kind == ProjectKind::Git {
                        return shell.ask_tests(project.id, window, cx);
                    }
                    if is_open {
                        shell.end_welcome(window, cx);
                    }
                    shell.awaited = Some(project.id.clone());
                    shell.enter_awaited(window, cx);
                }
                Ok(_) => shell.change_welcome(cx, |open| open.is_busy = false),
                Err(failure) => shell.change_welcome(cx, |open| {
                    open.is_busy = false;
                    let is_plain = failure.kind == FailureKind::Invalid && !as_folder;
                    open.plain = is_plain.then_some(path);
                    open.error = Some(if is_plain {
                        t!("This folder is in no git repository. Terminals and agents work in it, but there are no worktrees and no changes to look at.")
                            .to_owned()
                    } else {
                        failure.message
                    });
                }),
            });
        })
        .detach();
    }

    /// Goes to a project that was just added, as soon as its folder is known here.
    pub(crate) fn enter_awaited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = &self.awaited else { return };
        let Some(workspace) = self.main_of(project, cx) else { return };
        self.awaited = None;
        self.store.update(cx, |store, cx| store.select(&workspace, cx));
        self.start_usual(workspace, window, cx);
    }

    fn main_of(&self, project: &ProjectId, cx: &Context<Self>) -> Option<WorkspaceId> {
        let own = self.store.read(cx).workspaces_of(project).collect::<Vec<_>>();
        own.iter().find(|workspace| workspace.is_main).or(own.first()).map(|workspace| workspace.id.clone())
    }

    /// Starts what the user has chosen for new worktrees.
    pub(crate) fn start_usual(&mut self, workspace: WorkspaceId, window: &mut Window, cx: &mut Context<Self>) {
        match self.store.read(cx).settings.starts_with {
            Some(StartsWith::Agent(kind)) => {
                let briefing = Briefing { kind, workspace, prompt: String::new(), notes: Vec::new() };
                self.start_agent(briefing, window, cx);
            }
            Some(StartsWith::Terminal) | None => self.new_terminal(None, window, cx),
        }
    }

    pub(crate) fn welcome_sheet(&self, open: &Welcome, cx: &Context<Self>) -> AnyElement {
        if open.greets {
            return self.greeting(open, cx).into_any_element();
        }
        let palette = Palette::get(cx);
        let step = open.step();
        // Of a project that is there already nobody asks here.
        let is_asked = open.tests.is_some() || self.store.read(cx).state.projects.is_empty();
        let count = if is_asked { STEPS.len() } else { PROJECT + 1 };
        let marks = STEPS.iter().take(count).enumerate().map(|(at, step)| {
            let color = if at <= open.at { palette.text } else { palette.line };
            let mark = div().id(("step", at)).flex_1().flex().flex_col().gap(dp(6.0));
            // What is there cannot be taken back here.
            let is_past = at < open.at && open.tests.is_none();
            let name = match step {
                Step::Agent => t!("Agent"),
                Step::Look => t!("Look"),
                Step::Project => t!("Project"),
                Step::Tests => t!("Tests"),
            };
            let dim = if at == open.at { palette.text } else { palette.faint };
            mark.child(div().h(dp(2.0)).w_full().rounded_full().bg(color))
                .child(div().text_size(theme::SMALL).text_color(dim).child(format!("{} {name}", at + 1)))
                .when(is_past, |mark| {
                    mark.cursor_pointer().on_click(cx.listener(move |shell, _, _, cx| {
                        shell.change_welcome(cx, |open| (open.at, open.offer) = (at, None));
                    }))
                })
        });
        let title = open.offered().map_or(SharedString::from(step.title()), |kind| {
            t!("Let {agent} report what it does", agent = kind.label()).into()
        });
        let content = match step {
            Step::Agent => match open.offered() {
                Some(kind) => self.hooks_offer(kind, cx),
                None => self.agent_choices(open, cx),
            },
            Step::Look => self.look_choices(&open.look, cx),
            Step::Project => self.first_project(open, cx),
            Step::Tests => self.first_tests(open, cx),
        };
        div()
            .flex()
            .flex_col()
            .gap(dp(20.0))
            .child(div().flex().gap(dp(6.0)).children(marks))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(dp(6.0))
                    .child(div().text_size(theme::TITLE).font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                    .children(open.offered().is_none().then(|| div().text_color(palette.dim).child(step.about()))),
            )
            .child(div().id("welcome-content").min_h(dp(210.0)).max_h(dp(380.0)).overflow_y_scroll().child(content))
            .child(self.welcome_buttons(open, cx))
            .into_any_element()
    }

    fn greeting(&self, open: &Welcome, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let logo = if palette.is_dark { LOGO_REVERSED } else { LOGO };
        let title =
            div().text_size(dp(26.0)).font_weight(gpui::FontWeight::SEMIBOLD).child(t!("Welcome to killerwhale"));
        let about =
            t!("Give several agents their work and step away. Back again, see what changed and what needs you first.");
        let about = div().max_w(dp(420.0)).text_center().text_color(palette.dim).child(about);
        let greeting = div().flex().flex_col().items_center().pt(dp(36.0)).pb(dp(28.0));
        let greeting = greeting.child(icon(logo, dp(132.0), palette.text)).child(title.pt(dp(20.0)).pb(dp(10.0)));
        div().flex().flex_col().gap(dp(20.0)).child(greeting.child(about)).child(self.welcome_buttons(open, cx))
    }

    fn welcome_buttons(&self, open: &Welcome, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let row = div().flex().items_center().gap(dp(8.0));
        let later = |id, label| {
            self.button(id, label, false, cx)
                .on_click(cx.listener(|shell, _, window, cx| shell.end_welcome(window, cx)))
        };
        let next = |label| {
            self.button("accept", label, true, cx)
                .on_click(cx.listener(|shell, _, window, cx| shell.accept_welcome(window, cx)))
        };
        if open.is_leaving {
            let text = t!("Skip the setup? \u{201c}Set up killerwhale\u{201d} in the palette brings it back.");
            return row
                .child(div().flex_1().min_w_0().text_color(palette.dim).child(text))
                .child(later("skip", t!("Skip")))
                .child(next(t!("Keep going")));
        }
        let has_projects = !self.store.read(cx).state.projects.is_empty();
        let is_changing = self.reports.is_changing();
        let label = match open.step() {
            _ if open.greets => t!("Get started"),
            Step::Agent if open.offer == Some(Offer::Asked) && is_changing => t!("Installing\u{2026}"),
            Step::Agent if open.offer == Some(Offer::Asked) => t!("Install hooks"),
            Step::Look if has_projects => t!("Done"),
            Step::Agent | Step::Look => t!("Continue"),
            Step::Project if open.is_busy => t!("Adding\u{2026}"),
            Step::Project if has_projects => t!("Done"),
            Step::Project => t!("Choose a folder\u{2026}"),
            Step::Tests => t!("Yes, run them"),
        };
        let has_offer = open.offered().is_some();
        let back = (open.at > 0 && open.tests.is_none() || has_offer).then(|| {
            self.button("back", t!("Back"), false, cx).on_click(cx.listener(|shell, _, _, cx| {
                shell.change_welcome(cx, |open| match open.offer.take() {
                    Some(_) => {}
                    None => open.at = open.at.saturating_sub(1),
                });
            }))
        });
        let at = open.at;
        let without = (open.offer == Some(Offer::Asked)).then(|| {
            self.button("without", t!("Not now"), false, cx)
                .on_click(cx.listener(move |shell, _, window, cx| shell.ask_next(at, window, cx)))
        });
        let lacks_command = |open: &Welcome| {
            let command = open.tests_command().map(|command| command.input.read(cx).value());
            command.is_some_and(|command| command.trim().is_empty())
        };
        let is_looking = open.chosen.is_none() || open.offer == Some(Offer::Looking) || is_changing;
        let is_waiting =
            !open.greets && (open.is_busy || open.step() == Step::Agent && is_looking || lacks_command(open));
        // Both answers are as easy to reach.
        let later =
            if open.tests.is_some() { later("not-now", t!("Not now")) } else { later("later", t!("Set up later")) };
        row.child(later)
            .child(div().flex_1())
            .children(back)
            .children(without)
            .child(next(label).when(is_waiting, |button| button.opacity(0.4)))
    }

    fn agent_choices(&self, open: &Welcome, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let installed = open.installed.as_deref().unwrap_or_default();
        let chosen = open.chosen.and_then(|chosen| match chosen {
            StartsWith::Agent(kind) => Some(kind),
            StartsWith::Terminal => None,
        });
        let choice = |id: SharedString, own: StartsWith, name: &'static str, about: &'static str, is_there: bool| {
            let is_chosen = open.chosen == Some(own);
            let color = if is_chosen { palette.text } else { palette.dim };
            let sign = match own {
                StartsWith::Agent(kind) => icon(icon_of(kind), dp(18.0), color).into_any_element(),
                StartsWith::Terminal => div().w(dp(18.0)).text_color(color).child(">_").into_any_element(),
            };
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(dp(10.0))
                .w(dp(208.0))
                .px(dp(12.0))
                .py(dp(8.0))
                .border_1()
                .rounded(theme::ROUND)
                .border_color(if is_chosen { palette.text } else { palette.line })
                .when(is_chosen, |choice| choice.bg(palette.selected))
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .child(sign)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().text_color(if is_there { palette.text } else { palette.dim }).child(name))
                        .child(div().text_size(theme::SMALL).text_color(palette.faint).child(about)),
                )
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.change_welcome(cx, |open| open.chosen = Some(own));
                }))
        };
        // Those that are there come first.
        let is_there = |kind: &AgentKind| installed.contains(kind);
        let (there, missing): (Vec<_>, Vec<_>) = AgentKind::ALL.into_iter().partition(is_there);
        let agents = there.into_iter().map(|kind| (kind, true)).chain(missing.into_iter().map(|kind| (kind, false)));
        let agents = agents.map(|(kind, is_there)| {
            let about = if is_there { t!("Installed") } else { t!("Not installed") };
            choice(format!("agent-{}", kind.program()).into(), StartsWith::Agent(kind), kind.label(), about, is_there)
        });
        let terminal =
            choice("agent-none".into(), StartsWith::Terminal, t!("Only a terminal"), t!("Start agents yourself"), true);
        let remark = match &open.installed {
            None => Some(t!("Looking for installed agents\u{2026}")),
            Some(found) if found.is_empty() => {
                Some(t!("No agent was found on your PATH. Pick one to install later, or go on with a terminal."))
            }
            Some(_) => None,
        };
        div()
            .flex()
            .flex_col()
            .gap(dp(12.0))
            .children(remark.map(|text| div().text_color(palette.dim).child(text)))
            .child(div().flex().flex_wrap().gap(dp(8.0)).children(agents).child(terminal))
            .children(match open.adds_hooks {
                Some(is_on) => Some(self.hooks_choice(is_on, installed, chosen, cx)),
                None => self.hooks_note(chosen, cx),
            })
    }

    fn first_project(&self, open: &Welcome, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let usual = match self.store.read(cx).settings.starts_with {
            Some(StartsWith::Agent(kind)) => t!("{agent} starts in it right away.", agent = kind.label()),
            _ => t!("A terminal opens in it right away.").to_owned(),
        };
        let plain = open.plain.clone().map(|path| {
            self.button("plain", t!("Add it as a plain folder"), false, cx)
                .on_click(cx.listener(move |shell, _, window, cx| shell.add_first(path.clone(), true, window, cx)))
        });
        div()
            .flex()
            .flex_col()
            .gap(dp(12.0))
            .child(div().text_color(palette.dim).child(usual))
            .children(Self::problem(open.error.as_deref(), palette))
            .children(plain.map(|button| div().flex().child(button)))
    }

    fn first_tests(&self, open: &Welcome, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let about = t!(
            "Runs in your account at the top of the worktree, with the code that agents wrote there. It takes time and battery. \u{201c}Set the test command of the project\u{201d} in the palette changes it or turns it off."
        );
        div()
            .flex()
            .flex_col()
            .gap(dp(12.0))
            .children(
                open.tests_command().map(|command| self.labelled(t!("Command that tests this project"), command, cx)),
            )
            .child(div().text_size(theme::SMALL).text_color(palette.dim).child(about))
            .children(Self::problem(open.error.as_deref(), palette))
    }
}
