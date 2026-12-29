//! What the user has allowed agents to do with other applications.

use gpui::{AnyElement, Context, Div, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window, div};
use kw_app::api::{Reply, Request};
use kw_core::computer::{Answer, Ask, Grant, Permissions};
use kw_core::graph::NodeState;

use crate::dialogs::Modal;
use crate::link::off_thread;
use crate::shell::Shell;
use crate::theme::{self, Palette, dp};

#[derive(Default)]
pub(crate) struct Allowed {
    /// None until the helper has answered.
    known: Option<Permissions>,
    is_busy: bool,
    error: Option<String>,
}

impl Allowed {
    pub(crate) fn is_ready(&self) -> bool {
        !self.is_busy
    }

    fn is_missing_any(&self) -> bool {
        self.known.as_ref().is_some_and(|known| [known.accessibility, known.screenshots].contains(&Grant::NotGranted))
    }
}

impl Shell {
    pub(crate) fn show_permissions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_plain(Modal::Computer(Allowed::default()), window, cx);
        self.ask_permissions(false, cx);
    }

    /// The user comes back from the settings of the system.
    pub(crate) fn look_at_permissions_again(&mut self, cx: &mut Context<Self>) {
        if matches!(self.modal, Some(Modal::Computer(_))) {
            self.ask_permissions(false, cx);
        }
    }

    /// The system asks the user only after a click or Enter in this dialog.
    pub(crate) fn accept_permissions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Computer(open)) = &self.modal else { return };
        if open.is_missing_any() {
            self.ask_permissions(true, cx);
        } else if !open.is_busy {
            self.dismiss(window, cx);
        }
    }

    fn ask_permissions(&mut self, request: bool, cx: &mut Context<Self>) {
        let Some(Modal::Computer(open)) = &mut self.modal else { return };
        if open.is_busy {
            return;
        }
        open.is_busy = true;
        cx.notify();
        let backend = self.store.read(cx).backend().clone();
        let ask = Ask::Permissions { request, only: None };
        let answer = off_thread(move || backend.request(Request::Computer { scope: None, ask }));
        cx.spawn(async move |shell, cx| {
            let answer = answer.recv().await;
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| {
                let Some(Modal::Computer(open)) = &mut shell.modal else { return };
                open.is_busy = false;
                (open.known, open.error) = match answer {
                    Ok(Ok(Reply::Computer(Ok(Answer::Permissions(known))))) => (Some(known), None),
                    Ok(Ok(Reply::Computer(Err(refusal)))) => (None, Some(refusal.message)),
                    Ok(Err(failure)) => (None, Some(failure.message)),
                    _ => (None, Some(t!("the daemon gave no answer").to_owned())),
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn permissions_sheet(&self, open: &Allowed, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let small = |text: String| div().text_size(theme::SMALL).text_color(palette.dim).child(text);
        let row = |what: &'static str, grant: Grant| -> Div {
            let (state, text) = match grant {
                Grant::Granted => (NodeState::Done, t!("allowed")),
                Grant::NotGranted => (NodeState::Stopped, t!("not allowed")),
                Grant::NotNeeded => (NodeState::Done, t!("needs no permission here")),
            };
            let row = div().flex().items_center().gap(dp(8.0)).py(dp(5.0)).child(palette.mark(state));
            row.child(div().flex_1().child(what)).child(div().text_color(palette.dim).child(text))
        };
        let rows = open.known.as_ref().map(|known| {
            div()
                .flex()
                .flex_col()
                .child(row(t!("Read and operate windows"), known.accessibility))
                .child(row(t!("Take pictures of windows"), known.screenshots))
        });
        let is_missing = open.is_missing_any();
        let program = open.known.as_ref().filter(|_| is_missing).and_then(|known| known.program.as_ref());
        let program = program.map(|path| small(t!("The program to allow is {path}", path = path.display())));
        let waiting =
            (open.known.is_none() && open.error.is_none()).then(|| small(t!("Asking the system\u{2026}").into()));
        let buttons = if is_missing {
            self.buttons(t!("Ask for permission"), !open.is_busy, cx)
        } else {
            let close = self.button("close", t!("Close"), false, cx);
            let close = close.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx)));
            div().flex().justify_end().pt(dp(6.0)).child(close)
        };
        Self::sheet(t!("Computer use"))
            .child(
                div()
                    .text_color(palette.dim)
                    .child(t!("With your permission, agents can read and operate the windows of other applications.")),
            )
            .children(rows)
            .children(program)
            .children(waiting)
            .children(Self::problem(open.error.as_deref(), palette))
            .child(buttons)
            .into_any_element()
    }
}
