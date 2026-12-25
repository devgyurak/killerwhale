//! What two sides do to the files they conflict in, next to each other, and the agent that puts them together.

use std::collections::BTreeSet;
use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Subscription, Window, div,
};
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::path::FileName;
use kw_core::radar::{Missing, Opponent, Step, task};
use kw_core::source_control::{Scope, short_ref};
use kw_core::ui::ReviewStyle;

use crate::review::{Review, ReviewSignal};
use crate::shell::Shell;
use crate::terminal;
use crate::theme::{self, Palette, dp};

/// The two sides of a conflict, as far as there are two.
pub(crate) struct Clash {
    pub(crate) project: ProjectId,
    pub(crate) own: WorkspaceId,
    /// Each with its name.
    sides: Vec<(String, Entity<Review>)>,
    _signals: Vec<Subscription>,
}

impl Clash {
    pub(crate) fn reviews(&self) -> impl Iterator<Item = &Entity<Review>> {
        self.sides.iter().map(|(_, review)| review)
    }
}

/// One file below the other, and never side by side: each side has only a half of the room.
fn narrow(style: ReviewStyle) -> ReviewStyle {
    ReviewStyle { is_split: false, shows_classes: false, ..style }
}

impl Shell {
    /// Compares what both sides did to these files, and goes to one of them. Without another side there is only the work of
    /// the worktree itself.
    pub(crate) fn show_clash(
        &mut self,
        own: &WorkspaceId,
        other: Option<Option<&WorkspaceId>>,
        base: &str,
        files: &[FileName],
        file: &FileName,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.store.read(cx).selected().map(|selected| selected.project.clone()) else { return };
        let since = || Scope::Since(Some(base.to_owned()));
        let mut sides = vec![(self.worktree_name(own, cx), own.clone(), since())];
        match other {
            Some(Some(other)) => sides.push((self.worktree_name(other, cx), other.clone(), since())),
            Some(None) => sides.push((short_ref(base).to_owned(), own.clone(), Scope::Incoming(base.to_owned()))),
            None => {}
        }
        let only: BTreeSet<PathBuf> = files.iter().map(|file| file.0.clone()).collect();
        let (store, style) = (self.store.clone(), narrow(self.store.read(cx).settings.review));
        let font = terminal::font(&self.settings, cx);
        let mut signals = Vec::new();
        let sides = sides.into_iter().map(|(name, workspace, scope)| {
            let (store, font, only) = (store.clone(), font.clone(), only.clone());
            let review = cx.new(|cx| Review::new(workspace, scope, store, style, font, cx).only(only, file.0.clone()));
            signals.push(cx.subscribe(&review, |shell, _, ReviewSignal::Styled(style), cx| {
                let ReviewStyle { wraps, shows_whitespace, .. } = *style;
                shell.store.update(cx, |store, cx| {
                    store.change_settings(
                        |settings| {
                            (settings.review.wraps, settings.review.shows_whitespace) = (wraps, shows_whitespace);
                        },
                        cx,
                    );
                });
            }));
            (name, review)
        });
        let sides = sides.collect();
        self.clash = Some(Clash { project, own: own.clone(), sides, _signals: signals });
        cx.notify();
    }

    pub(crate) fn follow_clash_style(&self, style: ReviewStyle, cx: &mut Context<Self>) {
        for review in self.clash.iter().flat_map(Clash::reviews) {
            review.update(cx, |review, cx| review.style(|own| *own = narrow(style), cx));
        }
    }

    pub(crate) fn clash_view(&self, clash: &Clash, steps: &[Step], base: &str, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let back = self.button("back-to-merges", "\u{2039} Merge order", false, cx);
        let back = back.on_click(cx.listener(|shell, _, _, cx| {
            shell.clash = None;
            cx.notify();
        }));
        let names = clash.sides.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(" and ");
        let step = steps.iter().find(|step| step.workspace == clash.own);
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(dp(10.0))
            .px(dp(12.0))
            .py(dp(8.0))
            .border_b_1()
            .border_color(palette.line)
            .child(back)
            .child(div().flex_1().min_w_0().truncate().font_weight(gpui::FontWeight::SEMIBOLD).child(names))
            .children(step.map(|step| self.solve_button(step, steps, base, cx)));
        let sides = clash.sides.iter().enumerate().map(|(nth, (name, review))| {
            let title = div().flex_none().px(dp(12.0)).py(dp(5.0)).text_size(theme::SMALL).text_color(palette.dim);
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .when(nth > 0, |side| side.border_l_1().border_color(palette.line))
                .child(title.truncate().child(format!("What {name} changes")))
                .child(div().flex_1().min_h_0().child(review.clone()))
        });
        let sides = div().flex_1().min_h_0().flex().children(sides);
        div().size_full().flex().flex_col().child(head).child(sides).into_any_element()
    }

    /// Nobody can work at the same files as an agent that is not done.
    pub(crate) fn solve_button(&self, step: &Step, steps: &[Step], base: &str, cx: &Context<Self>) -> AnyElement {
        if step.missing.contains(&Missing::Rest) {
            let palette = Palette::get(cx);
            let text = "An agent can solve it once the one at work there is done.";
            return div().flex_none().text_size(theme::SMALL).text_color(palette.faint).child(text).into_any_element();
        }
        let (step, base) = (step.clone(), base.to_owned());
        let open = |id: &WorkspaceId| {
            steps.iter().any(|other| other.workspace == *id && other.missing.contains(&Missing::Commit))
        };
        let open: Vec<_> = step.with.iter().filter_map(|rival| rival.workspace.clone()).filter(open).collect();
        let button = self.button("solve", "Let an agent solve it\u{2026}", false, cx);
        button
            .on_click(cx.listener(move |shell, _, window, cx| shell.solve(&step, &open, &base, window, cx)))
            .into_any_element()
    }

    /// The task can be read and changed before an agent gets it: names of files and branches come from the work of others.
    fn solve(&mut self, step: &Step, open: &[WorkspaceId], base: &str, window: &mut Window, cx: &mut Context<Self>) {
        let workspaces = &self.store.read(cx).state.workspaces;
        let opponents = step.with.iter().filter_map(|other| {
            let own = other.workspace.as_ref().and_then(|id| workspaces.iter().find(|known| known.id == *id));
            let is_open = other.workspace.as_ref().is_some_and(|id| open.contains(id));
            own.map(|own| Opponent {
                name: own.name.clone(),
                path: own.path.to_string(),
                branch: own.branch.clone().filter(|_| !is_open),
            })
        });
        let text = task(step, base, &opponents.collect::<Vec<_>>());
        self.brief(step.workspace.clone(), Some((None, text)), Vec::new(), window, cx);
    }
}
