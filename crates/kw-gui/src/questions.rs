//! Questions of a run that only the user can answer.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div,
};
use kw_app::api::{Reply, Request};
use kw_core::id::DecisionId;
use kw_core::orchestration::Decision;

use crate::dialogs::{Field, Modal};
use crate::link::off_thread;
use crate::shell::Shell;
use crate::store::Connection;
use crate::theme::{self, Palette, dp};

pub(crate) struct Question {
    decision: Decision,
    /// None until the user chooses, so that Enter alone never answers.
    pub(crate) chosen: Option<usize>,
    own: Field,
    /// The whole text is being fetched, or the answer is being sent.
    pub(crate) is_busy: bool,
    /// Somebody else has answered, or the run has ended.
    is_over: bool,
    pub(crate) error: Option<String>,
}

impl Question {
    pub(crate) fn is_ready(&self) -> bool {
        !self.is_busy && !self.is_over
    }

    pub(crate) fn step(&mut self, step: isize) {
        let count = self.decision.options.len();
        self.chosen = match self.chosen {
            _ if count == 0 => None,
            None if step < 0 => Some(count - 1),
            None => Some(0),
            Some(at) if step < 0 => Some((at + count - 1) % count),
            Some(at) => Some((at + 1) % count),
        };
    }

    /// What the user wrote counts before what they chose.
    fn answer(&self, cx: &Context<Shell>) -> Option<String> {
        let own = self.own.input.read(cx).value().trim().to_owned();
        let chosen = self.chosen.and_then(|at| self.decision.options.get(at)).cloned();
        Some(own).filter(|own| !own.is_empty()).or(chosen)
    }
}

impl Shell {
    /// The question that has waited longest.
    pub(crate) fn next_decision(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.store.read(cx).state.teams.decisions.first().map(|decision| decision.id.clone());
        if let Some(first) = first {
            self.ask_decision(&first, window, cx);
        }
    }

    pub(crate) fn ask_decision(&mut self, id: &DecisionId, window: &mut Window, cx: &mut Context<Self>) {
        let decisions = &self.store.read(cx).state.teams.decisions;
        let Some(decision) = decisions.iter().find(|decision| decision.id == *id).cloned() else { return };
        let own = self.field(later!("Your own answer"), window, cx, |_, _, cx| cx.notify());
        let input = own.input.clone();
        let run = Some(decision.run.clone());
        let question = Question { decision, chosen: None, own, is_busy: true, is_over: false, error: None };
        let asked = self.show(Modal::Decision(question), window, cx);
        input.update(cx, |input, cx| input.focus(window, cx));
        // The state has only the beginning of long questions.
        let backend = self.store.read(cx).backend().clone();
        let details = off_thread(move || backend.request(Request::ShowRun { run }));
        let id = id.clone();
        cx.spawn(async move |shell, cx| {
            let details = details.recv().await;
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| {
                let Some(Modal::Decision(open)) = &mut shell.modal else { return };
                if shell.asked != asked {
                    return;
                }
                open.is_busy = false;
                match details {
                    Ok(Ok(Reply::RunDetails(details))) => {
                        let whole = details.decisions.into_iter().find(|decision| decision.id == id);
                        open.decision = whole.unwrap_or_else(|| open.decision.clone());
                    }
                    Ok(Err(failure)) => open.error = Some(failure.message),
                    _ => {}
                }
                shell.notice_answered(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Somebody may have answered with `sr` in the meantime, or the run has ended. The dialog stays until the user closes
    /// it: they may be typing, and the rest of it would go to the terminal behind.
    pub(crate) fn notice_answered(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Decision(open)) = &mut self.modal else { return };
        let store = self.store.read(cx);
        let is_open = store.state.teams.decisions.iter().any(|decision| decision.id == open.decision.id);
        if store.connection == Connection::Live && !is_open && !open.is_busy {
            open.is_over = true;
            open.error = Some(t!("This question needs no answer any more.").to_owned());
        }
    }

    pub(crate) fn accept_decision(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(Modal::Decision(open)) = &mut self.modal else { return };
        let Some(answer) = open.answer(cx).filter(|_| open.is_ready()) else { return };
        (open.is_busy, open.error) = (true, None);
        let request = Request::Decide { decision: open.decision.id.clone(), answer };
        self.run_modal(request, window, cx, |_, _, _, _, _| {});
    }

    pub(crate) fn decision_question(&self, open: &Question, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let decision = &open.decision;
        let tasks = &self.store.read(cx).state.teams.tasks;
        let task = tasks.iter().find(|task| task.id == decision.task).map(|task| task.title.clone());
        let is_own = !open.own.input.read(cx).value().trim().is_empty();
        let options = decision.options.iter().enumerate().map(|(at, option)| {
            let is_chosen = open.chosen == Some(at) && !is_own;
            div()
                .id(("option", at))
                .px(dp(10.0))
                .py(dp(5.0))
                .border_1()
                .rounded(theme::ROUND)
                .border_color(if is_chosen { palette.text } else { palette.line })
                .when(is_chosen, |row| row.bg(palette.selected))
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .child(option.clone())
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(Modal::Decision(open)) = &mut shell.modal {
                        open.chosen = Some(at);
                        cx.notify();
                    }
                }))
        });
        let options = div().flex().flex_col().gap(dp(6.0)).children(options);
        let text = div().id("question").max_h(dp(280.0)).overflow_y_scroll().child(decision.question.clone());
        let is_ready = open.is_ready() && open.answer(cx).is_some();
        Self::sheet(t!("Your agents need a decision"))
            .children(task.map(|task| div().text_size(theme::SMALL).text_color(palette.dim).child(task)))
            .child(text)
            .child(div().id("options").max_h(dp(240.0)).overflow_y_scroll().child(options))
            .child(self.labelled(t!("Or in your own words"), &open.own, cx))
            .children(Self::problem(open.error.as_deref(), palette))
            .child(self.buttons(t!("Answer"), is_ready, cx))
            .into_any_element()
    }
}
