//! The files of a worktree at the turns of its agents, and going back to them.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use kw_app::api::{Failure, FailureKind, Reply, Request};
use kw_core::checkpoint::{Checkpoint, Moment};
use kw_core::id::WorkspaceId;
use kw_core::path::{FileName, one_line};

use crate::dialogs::Modal;
use crate::shell::Shell;
use crate::store::now;
use crate::theme::{self, Palette, dp};

/// Names of files that are shown. More would hide the buttons.
const NAMED: usize = 8;

pub(crate) struct TurnsForm {
    workspace: WorkspaceId,
    /// The newest first. None while the daemon looks.
    checkpoints: Option<Vec<Checkpoint>>,
    scroll: ScrollHandle,
    chosen: Option<u32>,
    /// What would be different. None while the daemon looks.
    files: Option<Vec<FileName>>,
    /// Too large to be kept, so they stay as they are.
    staying: Vec<FileName>,
    /// Why the last turn could not be kept.
    trouble: Option<String>,
    /// The user has been told that nobody knows what an agent there does.
    is_sure: bool,
    is_busy: bool,
    error: Option<String>,
}

impl TurnsForm {
    pub(crate) fn is_ready(&self) -> bool {
        !self.is_busy && self.files.as_ref().is_some_and(|files| !files.is_empty())
    }

    /// The next or previous one in the list, which ends at both ends.
    pub(crate) fn beside(&self, step: isize) -> Option<u32> {
        let all = self.checkpoints.as_ref()?;
        let at = all.iter().position(|one| Some(one.number) == self.chosen)?.checked_add_signed(step)?;
        let next = all.get(at)?;
        self.scroll.scroll_to_item(at);
        Some(next.number)
    }

    pub(crate) fn fail(&mut self, failure: Failure) {
        self.is_busy = false;
        self.is_sure = failure.kind == FailureKind::Blocked;
        self.error = Some(failure.message);
    }
}

fn count(files: usize) -> String {
    if files == 1 { "1 file".to_owned() } else { format!("{files} files") }
}

impl Shell {
    pub(crate) fn show_turns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected().map(|workspace| workspace.id.clone()) else { return };
        let form = TurnsForm {
            workspace: workspace.clone(),
            checkpoints: None,
            scroll: ScrollHandle::new(),
            chosen: None,
            files: None,
            staying: Vec::new(),
            trouble: None,
            is_sure: false,
            is_busy: false,
            error: None,
        };
        let asked = self.ask_plain(Modal::Turns(Box::new(form)), window, cx);
        let turns = self.store.read(cx).request(Request::ShowTurns { workspace }, cx);
        cx.spawn_in(window, async move |shell, cx| {
            let turns = turns.await;
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| {
                let is_open = shell.is_open(asked);
                let Some(Modal::Turns(open)) = shell.modal.as_mut().filter(|_| is_open) else { return };
                cx.notify();
                let history = match turns {
                    Ok(Reply::Turns(history)) => history,
                    Ok(_) => return,
                    Err(failure) => return open.fail(failure),
                };
                open.trouble = history.trouble;
                let newest: Vec<_> = history.checkpoints.into_iter().rev().collect();
                // Mostly the last turn is what somebody wants to undo.
                let usual = newest.iter().find(|one| one.moment == Moment::Before).or(newest.first());
                let usual = usual.map(|one| one.number);
                open.checkpoints = Some(newest);
                if let Some(number) = usual {
                    shell.choose_turn(number, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn choose_turn(&mut self, number: u32, cx: &mut Context<Self>) {
        let asked = self.asked;
        let Some(Modal::Turns(open)) = self.modal.as_mut() else { return };
        if open.is_busy {
            return;
        }
        (open.chosen, open.files, open.error, open.is_sure) = (Some(number), None, None, false);
        let request = Request::PreviewRewind { workspace: open.workspace.clone(), to: number };
        let preview = self.store.read(cx).request(request, cx);
        cx.spawn(async move |shell, cx| {
            let preview = preview.await;
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| {
                let is_open = shell.is_open(asked);
                let Some(Modal::Turns(open)) = shell.modal.as_mut().filter(|_| is_open) else { return };
                if open.chosen != Some(number) {
                    return;
                }
                match preview {
                    Ok(Reply::Rewound { files, staying, .. }) => (open.files, open.staying) = (Some(files), staying),
                    Ok(_) => {}
                    Err(failure) => open.fail(failure),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn accept_turn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Turns(open)) = &mut self.modal else { return };
        let Some(to) = open.chosen.filter(|_| open.is_ready()) else { return };
        (open.is_busy, open.error) = (true, None);
        let request = Request::Rewind { workspace: open.workspace.clone(), to, is_sure: open.is_sure };
        self.run_modal(request, window, cx, |_, _, _, _, _| {});
    }

    pub(crate) fn turns_question(&self, open: &TurnsForm, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let plain = |text: String| div().text_color(palette.dim).child(text);
        let sheet = Self::sheet("Go back to earlier files");
        let is_empty = open.checkpoints.as_ref().is_some_and(Vec::is_empty);
        let rows = open.checkpoints.iter().flatten().map(|one| {
            let (number, is_chosen) = (one.number, open.chosen == Some(one.number));
            let files = count(usize::try_from(one.files).unwrap_or(usize::MAX));
            let label = one.label();
            let mut letters = label.chars();
            let label: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
            let row = div().id(SharedString::from(format!("turn-{number}"))).flex().gap(dp(10.0)).px(dp(8.0));
            let row = row.py(dp(4.0)).rounded(theme::ROUND).cursor_pointer().hover(|style| style.bg(palette.hover));
            row.when(is_chosen, |row| row.bg(palette.hover))
                .child(div().flex_1().min_w_0().truncate().child(label))
                .child(div().flex_none().text_color(palette.dim).child(files))
                .child(
                    div()
                        .w(dp(32.0))
                        .flex_none()
                        .text_right()
                        .text_color(palette.dim)
                        .child(crate::sidebar::ago(one.at, now())),
                )
                .on_click(cx.listener(move |shell, _, _, cx| shell.choose_turn(number, cx)))
        });
        let list = div()
            .id("turns")
            .flex()
            .flex_col()
            .max_h(dp(230.0))
            .overflow_y_scroll()
            .track_scroll(&open.scroll)
            .children(rows);
        let result = match (&open.files, open.chosen) {
            (Some(files), _) if files.is_empty() => vec!["The files are like that now.".to_owned()],
            (Some(files), _) => {
                let names = files.iter().take(NAMED).map(FileName::shown);
                let more = files.len().saturating_sub(NAMED);
                let more = (more > 0).then(|| format!("and {} more", count(more)));
                std::iter::once(format!("{} will change:", count(files.len()))).chain(names).chain(more).collect()
            }
            (None, Some(_)) if open.error.is_none() => vec!["Comparing\u{2026}".to_owned()],
            (None, _) => Vec::new(),
        };
        let staying = open.files.as_ref().and(open.staying.first()).map(|first| {
            let more = open.staying.len() - 1;
            let more = if more > 0 { format!(" and {} more", count(more)) } else { String::new() };
            format!("Too large to be kept, so unchanged: {}{more}", first.shown())
        });
        let trouble = open.trouble.as_ref().map(|why| format!("The last turn could not be kept: {}", one_line(why)));
        let result = result.into_iter().chain(staying).map(|line| plain(line).truncate());
        let about = "Only files go back. Commits and what the agent remembers stay. \
                     The files as they are now are kept, so you can return to them.";
        let action = match (open.is_busy, open.is_sure) {
            (true, _) => "Going back\u{2026}",
            (false, true) => "Go back anyway",
            (false, false) => "Go back",
        };
        sheet
            .when(open.checkpoints.is_none() && open.error.is_none(), |sheet| {
                sheet.child(plain("Looking\u{2026}".into()))
            })
            .children(trouble.map(plain))
            .when(is_empty, |sheet| sheet.child(plain("No turn of an agent has been kept here yet.".into())))
            .when(!is_empty, |sheet| {
                sheet
                    .child(list)
                    .child(div().flex().flex_col().text_size(theme::SMALL).children(result))
                    .child(plain(about.to_owned()).text_size(theme::SMALL))
            })
            .children(Self::problem(open.error.as_deref(), palette))
            .child(self.buttons(action, open.is_ready(), cx))
            .into_any_element()
    }
}
