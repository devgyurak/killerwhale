//! Lets another agent, or another model, go on in the terminal of an agent.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div,
};
use kw_app::api::{Accepted, Failure, FailureKind, Reply, Request, Successor};
use kw_core::agent::AgentKind;
use kw_core::id::{AgentId, SessionId};

use crate::dialogs::{Field, Modal};
use crate::forms::{OnEnter, Text};
use crate::shell::Shell;
use crate::theme::{Palette, dp};

pub(crate) struct HandoverForm {
    agent: AgentId,
    from: AgentKind,
    /// None while the daemon looks for them.
    kinds: Option<Vec<AgentKind>>,
    chosen: usize,
    model: Field,
    more: Text,
    /// What the user has been told would be lost. Asking again agrees to it.
    losses: Vec<String>,
    is_busy: bool,
    error: Option<String>,
}

impl HandoverForm {
    fn kind(&self) -> Option<AgentKind> {
        self.kinds.as_ref()?.get(self.chosen).copied()
    }

    pub(crate) fn is_ready(&self) -> bool {
        !self.is_busy && self.kind().is_some()
    }

    /// Then the arrows move in it.
    pub(crate) fn has_text(&self, cx: &App) -> bool {
        !self.more.input.read(cx).value().trim().is_empty()
    }

    pub(crate) fn step(&mut self, step: isize) {
        let count = self.kinds.as_ref().map_or(0, Vec::len);
        let next = self.chosen.checked_add_signed(step).unwrap_or(count.saturating_sub(1));
        self.choose(if next < count { next } else { 0 });
    }

    /// What is lost by ending the one that is there now does not depend on this.
    fn choose(&mut self, at: usize) {
        self.chosen = at;
        if self.losses.is_empty() {
            self.error = None;
        }
    }

    pub(crate) fn fail(&mut self, failure: Failure) {
        self.is_busy = false;
        if failure.kind == FailureKind::Blocked {
            self.losses.push(failure.message.clone());
        } else {
            self.losses.clear();
        }
        self.error = Some(failure.message);
    }
}

impl Shell {
    /// For the agent in a terminal. None means the one that is shown.
    pub(crate) fn ask_handover(&mut self, session: Option<SessionId>, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let session = session.or_else(|| self.terminal_shown(cx));
        let own = store.state.agents.iter().filter(|agent| agent.session.is_some() && agent.session == session);
        // The latest one, when others were there before it.
        let Some(agent) = own.max_by_key(|agent| (agent.is_alive(), agent.started_at)) else {
            self.trouble = Some(t!("There is no agent in this terminal.").into());
            return cx.notify();
        };
        let (agent, from) = (agent.id.clone(), agent.kind);
        let model = self.field(later!("The one it uses anyway"), window, cx, |_, _, cx| cx.notify());
        let more = self.text(later!("What do you want to add? (optional)"), (2, 8), OnEnter::Accept, window, cx);
        more.input.update(cx, |input, cx| input.focus(window, cx));
        let form = HandoverForm {
            agent,
            from,
            kinds: None,
            chosen: 0,
            model,
            more,
            losses: Vec::new(),
            is_busy: false,
            error: None,
        };
        let asked = self.show(Modal::Handover(Box::new(form)), window, cx);
        let installed = self.store.read(cx).request(Request::InstalledAgents, cx);
        cx.spawn(async move |shell, cx| {
            let installed = installed.await;
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| {
                let is_open = shell.is_open(asked);
                let Some(Modal::Handover(open)) = shell.modal.as_mut().filter(|_| is_open) else { return };
                match installed {
                    Ok(Reply::Installed(found)) => {
                        open.chosen = found.iter().position(|kind| *kind != open.from).unwrap_or(0);
                        open.kinds = Some(found);
                    }
                    Ok(_) => {}
                    Err(failure) => open.fail(failure),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn accept_handover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Handover(open)) = &mut self.modal else { return };
        let Some(kind) = open.kind().filter(|_| open.is_ready()) else { return };
        let given = |text: String| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let model = given(open.model.input.read(cx).value().to_string());
        let more = given(open.more.input.read(cx).value().to_string());
        if kind == open.from && model.is_none() {
            open.error = Some(t!("Choose another agent, or name another model for this one.").into());
            return cx.notify();
        }
        (open.is_busy, open.error) = (true, None);
        // The Enter that accepts it is a new line in the text, too, and would stay there when this is refused.
        let text = more.clone().unwrap_or_default();
        open.more.input.update(cx, |input, cx| input.set_value(text, window, cx));
        let to = Successor { kind, model, more };
        let accepted = if open.losses.is_empty() { Accepted::Nothing } else { Accepted::To(open.losses.clone()) };
        let request = Request::HandOver { agent: open.agent.clone(), to, accepted };
        self.run_modal(request, window, cx, |_, _, _, _, _| {});
        cx.notify();
    }

    pub(crate) fn handover_question(&self, open: &HandoverForm, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let rows = open.kinds.iter().flatten().enumerate().map(|(at, kind)| {
            Self::chip(Some(*kind), at == open.chosen, palette).id(("next", at)).on_click(cx.listener(
                move |shell, _, _, cx| {
                    if let Some(Modal::Handover(open)) = &mut shell.modal {
                        open.choose(at);
                        cx.notify();
                    }
                },
            ))
        });
        let from = open.from.label();
        let about = match open.kind() {
            Some(kind) if kind == open.from => {
                t!(
                    "The conversation goes on with another model. {from} starts again in the same terminal.",
                    from = from
                )
            }
            Some(kind) => t!(
                "{from} ends, and {agent} goes on in the same terminal and folder. It is told the first request and the latest \
                 messages, which its provider gets with that.",
                from = from,
                agent = kind.label()
            ),
            None => t!("Looking for agents\u{2026}").to_owned(),
        };
        let action = match (open.is_busy, !open.losses.is_empty()) {
            (true, _) => t!("Changing\u{2026}"),
            (false, true) => t!("Continue anyway"),
            (false, false) => t!("Continue"),
        };
        Self::sheet(t!("Continue the work of {from} with", from = from))
            .when(open.kinds.is_some(), |sheet| sheet.child(div().flex().flex_wrap().gap(dp(6.0)).children(rows)))
            .child(self.labelled(t!("Model"), &open.model, cx))
            .child(self.text_field(t!("Request"), &open.more, cx))
            .child(div().text_color(palette.dim).child(about))
            .child(Self::hint(t!("The arrows choose the agent. Tab goes to the next field."), cx))
            .children(Self::problem(open.error.as_deref(), palette))
            .child(self.buttons(action, open.is_ready(), cx))
            .into_any_element()
    }
}
