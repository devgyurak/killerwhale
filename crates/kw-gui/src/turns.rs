//! The files of a worktree at the turns of its agents, and going back to them.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div,
};
use kw_app::api::{Failure, FailureKind, Reply, Request};
use kw_core::checkpoint::{Checkpoint, Effect, Moment, count};
use kw_core::id::WorkspaceId;
use kw_core::path::{FileName, one_line};

use crate::dialogs::Modal;
use crate::shell::Shell;
use crate::store::now;
use crate::theme::{self, Palette, dp};

/// Names of files that are shown. More would hide the buttons.
const NAMED: usize = 8;
/// Before what belongs to the line above.
const INDENT: &str = "\u{2003}";

pub(crate) struct TurnsForm {
    workspace: WorkspaceId,
    /// The newest first. None while the daemon looks.
    checkpoints: Option<Vec<Checkpoint>>,
    scroll: ScrollHandle,
    chosen: Option<u32>,
    /// What would be different. None while the daemon looks.
    effect: Option<Effect>,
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
        !self.is_busy && self.effect.as_ref().is_some_and(|effect| !effect.is_empty())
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

/// How many files of each group are named: a half each, and what one does not need goes to the others.
fn shares(sizes: &[usize]) -> Vec<usize> {
    let half = NAMED / sizes.len().max(1);
    let spare = NAMED.saturating_sub(sizes.iter().map(|size| half.min(*size)).sum());
    sizes.iter().map(|size| (*size).min(half + spare)).collect()
}

/// What will be different, for the user.
fn told(effect: &Effect) -> Vec<String> {
    let groups: Vec<_> = effect.groups().collect();
    let shares = shares(&groups.iter().map(|(_, files)| files.len()).collect::<Vec<_>>());
    let lines = groups.into_iter().zip(shares).flat_map(|((what, files), share)| {
        let more = files.len() - share;
        let more = (more > 0).then(|| format!("{INDENT}{}", t!("and {files} more", files = count(more))));
        let names = files.iter().take(share).map(|file| format!("{INDENT}{}", file.shown()));
        std::iter::once(t!("{files} will be {what}:", files = count(files.len()), what = what)).chain(names).chain(more)
    });
    lines.collect()
}

impl Shell {
    pub(crate) fn show_turns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected().map(|workspace| workspace.id.clone()) else { return };
        let form = TurnsForm {
            workspace: workspace.clone(),
            checkpoints: None,
            scroll: ScrollHandle::new(),
            chosen: None,
            effect: None,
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
        (open.chosen, open.effect, open.error, open.is_sure) = (Some(number), None, None, false);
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
                    Ok(Reply::Rewound { files, gone, staying, .. }) => {
                        (open.effect, open.staying) = (Some(Effect::of(files, gone.as_deref())), staying);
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
        let sheet = Self::sheet(t!("Go back to earlier files"));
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
                        .min_w(dp(32.0))
                        .flex_none()
                        .whitespace_nowrap()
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
        let result = match (&open.effect, open.chosen) {
            (Some(effect), _) if effect.is_empty() => vec![t!("The files are like that now.").to_owned()],
            (Some(effect), _) => told(effect),
            (None, Some(_)) if open.error.is_none() => vec![t!("Comparing\u{2026}").to_owned()],
            (None, _) => Vec::new(),
        };
        let staying = open.effect.as_ref().and(open.staying.first()).map(|first| {
            let more = open.staying.len() - 1;
            let more =
                if more > 0 { format!(" {}", t!("and {files} more", files = count(more))) } else { String::new() };
            format!("{}: {}{more}", t!("Too large to be kept, so unchanged"), first.shown())
        });
        let trouble =
            open.trouble.as_ref().map(|why| t!("The last turn could not be kept: {why}", why = one_line(why)));
        let result = result.into_iter().chain(staying).map(|line| plain(line).truncate());
        let about = t!("Only files go back. Commits and what the agent remembers stay. \
                     The files as they are now are kept, so you can return to them, and deleted ones come back then.");
        let action = match (open.is_busy, open.is_sure) {
            (true, _) => t!("Going back\u{2026}"),
            (false, true) => t!("Go back anyway"),
            (false, false) => t!("Go back"),
        };
        sheet
            .when(open.checkpoints.is_none() && open.error.is_none(), |sheet| {
                sheet.child(plain(t!("Looking\u{2026}").into()))
            })
            .children(trouble.map(plain))
            .when(is_empty, |sheet| sheet.child(plain(t!("No turn of an agent has been kept here yet.").into())))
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

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::one_group(&[13], &[8])]
    #[case::two_long_ones(&[20, 30], &[4, 4])]
    #[case::few_deleted(&[2, 30], &[2, 6])]
    #[case::few_restored(&[30, 1], &[7, 1])]
    #[case::few_of_both(&[2, 5], &[2, 5])]
    #[case::nothing(&[], &[])]
    fn given_groups_of_files_when_there_is_little_room_then_each_has_its_share(
        #[case] sizes: &[usize],
        #[case] expected: &[usize],
    ) {
        // Given
        let is_much = sizes.iter().sum::<usize>() > NAMED;

        // When
        let shares = shares(sizes);

        // Then
        assert_eq!(shares, expected);
        assert!(!is_much || shares.iter().sum::<usize>() == 8);
    }

    #[test]
    fn given_files_of_which_some_are_deleted_when_telling_then_these_come_first() {
        // Given
        let files = |names: &[&str]| names.iter().map(|name| FileName(name.into())).collect::<Vec<_>>();
        let effect = Effect::of(files(&["a.ts", "later.txt", "z.ts"]), Some(&files(&["later.txt"])));

        // When
        let told = told(&effect);

        // Then
        assert_eq!(
            told,
            [
                "1 file will be deleted:",
                "\u{2003}later.txt",
                "2 files will be restored:",
                "\u{2003}a.ts",
                "\u{2003}z.ts",
            ]
        );
    }
}
