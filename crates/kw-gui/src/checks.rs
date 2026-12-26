//! What the checks of the daemon have shown, and how the user sets them.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use kw_app::api::Request;
use kw_core::evidence::{Card, CheckPlan, Ending, Stage, Standing, Swap, USUAL_MINUTES};
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::layout::Content;
use kw_core::project::ProjectKind;

use crate::dialogs::{Field, Modal};
use crate::outcomes::Tone;
use crate::shell::Shell;
use crate::theme::{self, Palette, dp};

/// How a project is checked, as it is being written.
pub(crate) struct CheckForm {
    project: ProjectId,
    /// Checked as soon as the command is known.
    then: Option<WorkspaceId>,
    command: Field,
    setup: Field,
    minutes: Field,
    is_automatic: bool,
    swaps: bool,
    is_set: bool,
    pub(crate) is_busy: bool,
    pub(crate) error: Option<String>,
}

impl CheckForm {
    fn text(field: &Field, cx: &App) -> String {
        field.input.read(cx).value().trim().to_owned()
    }

    /// None when there is nothing to send.
    fn request(&self, cx: &App) -> Option<Request> {
        let (project, command) = (self.project.clone(), Self::text(&self.command, cx));
        if command.is_empty() {
            return self.is_set.then_some(Request::UnsetCheck { project });
        }
        let setup = Some(Self::text(&self.setup, cx)).filter(|setup| !setup.is_empty());
        let minutes = Self::text(&self.minutes, cx).parse().ok()?;
        let (is_automatic, swaps) = (self.is_automatic, self.swaps);
        Some(Request::SetCheck(CheckPlan { project, command, setup, is_automatic, swaps, minutes }))
    }
}

/// A few words for the line of a worktree. What is in order and what is out of date stay quiet.
pub fn part(card: &Card) -> Option<(&'static str, Tone)> {
    match (card.stage, &card.evidence) {
        (Some(Stage::Checking | Stage::Swapping), _) => return Some(("checking\u{2026}", Tone::Plain)),
        (Some(Stage::Waiting), _) => return Some(("check waits", Tone::Plain)),
        (None, None) => return card.trouble.is_some().then_some(("could not be checked", Tone::Danger)),
        (None, Some(evidence)) if card.standing == Standing::Fresh => {
            return match evidence.ending {
                Ending::Passed if evidence.swap == Some(Swap::Unproven) => Some(("tests prove nothing", Tone::Danger)),
                Ending::Passed => Some(("checked", Tone::Plain)),
                Ending::Failed(_) => Some(("check failed", Tone::Danger)),
                Ending::TimedOut => Some(("check took too long", Tone::Danger)),
                Ending::CutOff => None,
            };
        }
        (None, Some(_)) if card.standing == Standing::Unknown => {
            return Some(("check may be out of date", Tone::Plain));
        }
        (None, Some(_)) => {}
    }
    Some(("check out of date", Tone::Plain))
}

/// All that is known, one line each.
pub fn in_words(card: &Card) -> Vec<String> {
    let mut lines = Vec::new();
    lines.extend(card.trouble.as_ref().map(|why| format!("The last check did not run: {why}")));
    if let Some(evidence) = &card.evidence {
        let standing = match card.standing {
            _ if evidence.was_disturbed => "files changed while it ran",
            Standing::Fresh => "with the files as they are",
            Standing::Stale => "files have changed since then",
            Standing::Unknown => "not known whether files have changed since then",
        };
        lines.push(format!("{}: {}, {standing}", evidence.command, evidence.label()));
        lines.extend(evidence.swap.as_ref().map(Swap::label));
        lines.extend(evidence.tests_label());
    }
    lines
}

impl Shell {
    pub(crate) fn card_of(&self, id: &WorkspaceId, cx: &Context<Self>) -> Option<Card> {
        self.store.read(cx).state.checks.iter().find(|card| card.workspace == *id).cloned()
    }

    fn plan_of(&self, project: &ProjectId, cx: &Context<Self>) -> Option<CheckPlan> {
        self.store.read(cx).state.plans.iter().find(|plan| plan.project == *project).cloned()
    }

    /// Checks a worktree. Asks how first when nobody has said that yet.
    pub(crate) fn check_worktree(&mut self, id: &WorkspaceId, window: &mut Window, cx: &mut Context<Self>) {
        let workspaces = &self.store.read(cx).state.workspaces;
        let Some(project) = workspaces.iter().find(|w| w.id == *id).map(|w| w.project.clone()) else { return };
        if self.plan_of(&project, cx).is_some() {
            self.ask(Request::RunCheck { workspace: id.clone(), swaps: None }, cx);
        } else {
            self.ask_check(project, Some(id.clone()), window, cx);
        }
    }

    pub(crate) fn check_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.store.read(cx).selected().map(|workspace| workspace.id.clone()) {
            self.check_worktree(&id, window, cx);
        }
    }

    pub(crate) fn set_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.store.read(cx).selected().map(|workspace| workspace.project.clone()) {
            self.ask_check(project, None, window, cx);
        }
    }

    fn ask_check(
        &mut self,
        project: ProjectId,
        then: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_git = |shell: &Self, cx: &Context<Self>| {
            let projects = &shell.store.read(cx).state.projects;
            projects.iter().any(|one| one.id == project && one.kind == ProjectKind::Git)
        };
        if !is_git(self, cx) {
            return;
        }
        let known = self.plan_of(&project, cx);
        let field = |shell: &Self, hint, value: String, window: &mut Window, cx: &mut Context<Self>| {
            let field = shell.field(hint, window, cx, |_, _, cx| cx.notify());
            field.input.update(cx, |input, cx| input.set_value(value, window, cx));
            field
        };
        let of = |what: fn(&CheckPlan) -> String| known.as_ref().map(what).unwrap_or_default();
        let command = field(self, "npm test", of(|plan| plan.command.clone()), window, cx);
        let setup = field(self, "npm ci", of(|plan| plan.setup.clone().unwrap_or_default()), window, cx);
        let minutes = known.as_ref().map_or(USUAL_MINUTES, |plan| plan.minutes).to_string();
        let minutes = field(self, "30", minutes, window, cx);
        command.input.update(cx, |input, cx| input.focus(window, cx));
        let form = CheckForm {
            project,
            then,
            command,
            setup,
            minutes,
            is_automatic: known.as_ref().is_some_and(|plan| plan.is_automatic),
            swaps: known.as_ref().is_some_and(|plan| plan.swaps),
            is_set: known.is_some(),
            is_busy: false,
            error: None,
        };
        self.show(Modal::Check(Box::new(form)), window, cx);
    }

    pub(crate) fn accept_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Check(open)) = &mut self.modal else { return };
        let Some(request) = open.request(cx).filter(|_| !open.is_busy) else { return };
        (open.is_busy, open.error) = (true, None);
        let then = open.then.clone().filter(|_| matches!(request, Request::SetCheck(_)));
        self.run_modal(request, window, cx, move |shell, _, _, _, cx| {
            if let Some(workspace) = then {
                shell.ask(Request::RunCheck { workspace, swaps: None }, cx);
            }
        });
    }

    fn tick(
        id: &'static str,
        label: &'static str,
        is_on: bool,
        flip: fn(&mut CheckForm),
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let tick = div().size(dp(13.0)).flex_none().border_1().rounded(dp(3.0)).border_color(palette.dim);
        let tick = tick.when(is_on, |tick| tick.bg(palette.text));
        let line = div().id(id).flex().items_center().gap(dp(8.0)).cursor_pointer().child(tick).child(label);
        line.on_click(cx.listener(move |shell, _, _, cx| {
            if let Some(Modal::Check(open)) = &mut shell.modal {
                flip(open);
                cx.notify();
            }
        }))
    }

    pub(crate) fn check_question(&self, open: &CheckForm, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let projects = &self.store.read(cx).state.projects;
        let name = projects.iter().find(|project| project.id == open.project).map(|project| project.name.clone());
        let title = format!("Test command of {}", name.unwrap_or_default());
        let about = "Runs in your account at the top of the worktree, with the code that agents wrote there.";
        let about = div().text_size(theme::SMALL).text_color(palette.dim).child(about);
        let auto = "Check when an agent has finished";
        let auto = Self::tick("check-auto", auto, open.is_automatic, |open| open.is_automatic = !open.is_automatic, cx);
        let swaps = "Try new tests with the old code, where they should fail";
        let swaps = Self::tick("check-swap", swaps, open.swaps, |open| open.swaps = !open.swaps, cx);
        let is_empty = CheckForm::text(&open.command, cx).is_empty();
        let action = match (is_empty && open.is_set, &open.then) {
            (true, _) => "Forget it",
            (false, Some(_)) => "Save and check",
            (false, None) => "Save",
        };
        let is_ready = open.request(cx).is_some() && !open.is_busy;
        Self::sheet(title)
            .child(self.labelled("Command", &open.command, cx))
            .child(about)
            .child(auto)
            .child(swaps)
            .when(open.swaps, |sheet| {
                sheet.child(self.labelled("Prepare the copy with the old code (optional)", &open.setup, cx))
            })
            .child(self.labelled("Stop it after so many minutes", &open.minutes, cx))
            .children(Self::problem(open.error.as_deref(), palette))
            .child(self.buttons(action, is_ready, cx))
            .into_any_element()
    }

    /// The card of a worktree in the list of merges, with what can be done about it.
    pub(crate) fn check_lines(&self, id: &WorkspaceId, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let card = self.card_of(id, cx);
        let is_under_way = card.as_ref().is_some_and(|card| card.stage.is_some());
        let (label, tone) = card.as_ref().and_then(part).unwrap_or(("not checked", Tone::Plain));
        let color = if tone == Tone::Danger { palette.danger } else { palette.dim };
        let link = |name: &str, label: &'static str| {
            let link = div().id(SharedString::from(format!("{name}-{id}"))).flex_none().text_color(palette.dim);
            link.cursor_pointer().hover(|style| style.text_color(palette.text).underline()).child(label)
        };
        let (own, there) = (id.clone(), id.clone());
        let session = card.as_ref().and_then(|card| card.evidence.as_ref()?.session.clone());
        let is_there = |session: &_| self.store.read(cx).state.sessions.iter().any(|one| one.id == *session);
        let output = session.filter(is_there).map(|session| {
            link("output", "Output").on_click(cx.listener(move |shell, _, window, cx| {
                shell.store.update(cx, |store, cx| store.select(&there, cx));
                shell.open_tab(Content::Terminal(session.clone()), window, cx);
            }))
        });
        let run = (!is_under_way).then(|| {
            let run = link("check", "Check now");
            run.on_click(cx.listener(move |shell, _, window, cx| shell.check_worktree(&own, window, cx)))
        });
        let head = div().flex().gap(dp(12.0)).child(div().flex_1().text_color(color).child(label));
        let words = card.iter().flat_map(in_words).map(|line| div().text_color(palette.dim).child(line));
        let lines = div().flex().flex_col().pl(dp(28.0)).text_size(theme::SMALL);
        lines.child(head.children(output).children(run)).children(words)
    }
}
