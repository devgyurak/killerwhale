//! What two sides do to the files they conflict in, next to each other, and the agent that puts them together.

use std::sync::{Arc, Mutex};

use gpui::Focusable;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Subscription, Window, div,
};
use kw_core::agent::Activity;
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::path::FileName;
use kw_core::radar::{Conflict, Missing, Opponent, Step, task};
use kw_core::source_control::{Scope, short_ref};
use kw_core::ui::ReviewStyle;

use crate::dialogs::Modal;
use crate::review::{OnlySet, Review, ReviewSignal};
use crate::shell::Shell;
use crate::terminal;
use crate::theme::{self, Palette, dp};

/// The two sides of a conflict, as far as there are two.
pub(crate) struct Clash {
    pub(crate) project: ProjectId,
    pub(crate) own: WorkspaceId,
    /// Each with its name and workspace.
    sides: Vec<(String, WorkspaceId, Entity<Review>)>,
    /// What the two conflicted in when the comparison was opened, which shows that moment.
    then: Option<Conflict>,
    _signals: Vec<Subscription>,
}

impl Clash {
    pub(crate) fn reviews(&self) -> impl Iterator<Item = &Entity<Review>> {
        self.reviews_of(|_| true)
    }

    pub(crate) fn reviews_of(&self, is_of: impl Fn(&WorkspaceId) -> bool) -> impl Iterator<Item = &Entity<Review>> {
        self.sides.iter().filter(move |(_, workspace, _)| is_of(workspace)).map(|(_, _, review)| review)
    }

    pub(crate) fn sides(&self) -> impl Iterator<Item = (&WorkspaceId, &Entity<Review>)> {
        self.sides.iter().map(|(_, workspace, review)| (workspace, review))
    }
}

/// One file below the other, and never side by side: each side has only a half of the room.
fn narrow(style: ReviewStyle) -> ReviewStyle {
    ReviewStyle { is_split: false, shows_classes: false, ..style }
}

impl Shell {
    /// Compares what both sides did to these files, and goes to one of them. Without another side there is only the work of
    /// the worktree itself.
    #[expect(clippy::too_many_arguments, reason = "the two sides, file set, clicked file and window of one comparison")]
    pub(crate) fn show_clash(
        &mut self,
        own: &WorkspaceId,
        other: Option<Option<&WorkspaceId>>,
        base: &str,
        files: &[FileName],
        file: &FileName,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keep_clash_drafts(cx);
        let Some(project) = self.store.read(cx).selected().map(|selected| selected.project.clone()) else { return };
        let since = || Scope::Since(Some(base.to_owned()));
        let mut sides = vec![(self.worktree_name(own, cx), own.clone(), since())];
        match other {
            Some(Some(other)) => sides.push((self.worktree_name(other, cx), other.clone(), since())),
            Some(None) => sides.push((short_ref(base).to_owned(), own.clone(), Scope::Incoming(base.to_owned()))),
            None => {}
        }
        let only: Arc<Mutex<OnlySet>> =
            Arc::new(Mutex::new(OnlySet::new(files.iter().map(|file| file.0.clone()).collect())));
        let (store, style) = (self.store.clone(), narrow(self.store.read(cx).settings.review));
        let font = terminal::font(&self.settings, cx);
        let mut signals = Vec::new();
        let sides = sides.into_iter().map(|(name, workspace, scope)| {
            let (store, font, only) = (store.clone(), font.clone(), only.clone());
            let review = cx.new(|cx| {
                Review::new(workspace.clone(), scope, store, style, font, cx).only_shared(only, file.0.clone())
            });
            signals.push(cx.subscribe(&review, |shell, _, signal, cx| match signal {
                ReviewSignal::Styled(style) => {
                    let ReviewStyle { wraps, shows_whitespace, .. } = *style;
                    shell.store.update(cx, |store, cx| {
                        store.change_settings(
                            |settings| {
                                (settings.review.wraps, settings.review.shows_whitespace) = (wraps, shows_whitespace);
                            },
                            cx,
                        );
                    });
                    shell.keep_style(cx);
                }
                ReviewSignal::Classes { shows } => {
                    if let Some(clash) = &shell.clash {
                        for side in clash.reviews() {
                            side.update(cx, |review, cx| review.choose_classes(*shows, cx));
                        }
                    }
                    cx.notify();
                }
                ReviewSignal::OnlyChanged => {
                    if let Some(clash) = &shell.clash {
                        for side in clash.reviews() {
                            side.update(cx, |review, cx| review.only_changed(cx));
                        }
                    }
                    cx.notify();
                }
            }));
            (name, workspace, review)
        });
        let sides = sides.collect();
        let order = self.merges.read(cx).answer(&project).and_then(|answer| answer.as_ref().ok());
        let step = order.and_then(|order| order.steps.iter().find(|step| step.workspace == *own));
        let then = step.and_then(|step| step.conflict.clone());
        self.clash = Some(Clash { project, then, own: own.clone(), sides, _signals: signals });
        if let Some(review) = self.clash.as_ref().and_then(|clash| clash.reviews().next()).cloned() {
            window.focus(&review.focus_handle(cx), cx);
            window.on_next_frame(move |window, cx| {
                let handle = review.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            });
        }
        self.follow_tree(cx);
        self.watch_tree(cx);
        cx.notify();
    }

    pub(crate) fn follow_clash_style(&self, style: ReviewStyle, cx: &mut Context<Self>) {
        for review in self.clash.iter().flat_map(Clash::reviews) {
            review.update(cx, |review, cx| review.style(|own| *own = narrow(style), cx));
        }
    }

    pub(crate) fn clash_view(&self, clash: &Clash, steps: &[Step], base: &str, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let back = self.button("back-to-merges", t!("\u{2039} Merge order"), false, cx);
        let back = back.on_click(cx.listener(|shell, _, _, cx| {
            shell.keep_clash_drafts(cx);
            shell.clash = None;
            shell.watch_tree(cx);
            cx.notify();
        }));
        let names = match &clash.sides[..] {
            [(one, _, _), (other, _, _)] => t!("{one} and {other}", one = one, other = other),
            sides => sides.iter().map(|(name, _, _)| name.as_str()).collect(),
        };
        let step = steps.iter().find(|step| step.workspace == clash.own);
        let is_old = step.is_some_and(|step| step.conflict.is_some() && step.conflict != clash.then);
        let is_old = is_old.then(|| {
            let text = t!("They conflict in other files by now. Go back to see which.");
            div().flex_none().text_size(theme::SMALL).text_color(palette.danger).child(text)
        });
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
            .children(is_old)
            .children(step.map(|step| self.solve_button(step, steps, base, cx)));
        let sides = clash.sides.iter().enumerate().map(|(nth, (name, _, review))| {
            let title = div().flex_none().px(dp(12.0)).py(dp(5.0)).text_size(theme::SMALL).text_color(palette.dim);
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .when(nth > 0, |side| side.border_l_1().border_color(palette.line))
                .child(title.truncate().child(t!("What {name} changes", name = name)))
                .child(div().flex_1().min_h_0().child(review.clone()))
        });
        let sides = div().flex_1().min_h_0().flex().children(sides);
        div().size_full().flex().flex_col().child(head).child(sides).into_any_element()
    }

    /// Why no other agent can begin in a worktree now: two at the same files would undo each other's work.
    pub(crate) fn hindrance(&self, workspace: &WorkspaceId, cx: &Context<Self>) -> Option<&'static str> {
        let agents = &self.store.read(cx).state.agents;
        let there: Vec<_> =
            agents.iter().filter(|agent| agent.is_alive() && agent.workspace.as_ref() == Some(workspace)).collect();
        if there.iter().any(|agent| {
            matches!(agent.status.activity, Activity::Working | Activity::Background | Activity::NeedsYou(_))
                || agent.status.might_have_background()
        }) {
            return Some(t!("An agent can solve it once the one at work there is done."));
        }
        let is_unknown = there.iter().any(|agent| agent.status.activity == Activity::Unknown);
        is_unknown.then_some(t!(
            "Nobody can tell whether the agent there is at work. Another one can solve it once it has ended."
        ))
    }

    pub(crate) fn solve_button(&self, step: &Step, steps: &[Step], base: &str, cx: &Context<Self>) -> AnyElement {
        let workspaces = &self.store.read(cx).state.workspaces;
        let is_known = |id: &WorkspaceId| workspaces.iter().any(|known| known.id == *id && known.present);
        let hindrance = if step.conflict.is_none() {
            Some(t!("This conflict is gone."))
        } else if !step.with.iter().filter_map(|rival| rival.workspace.as_ref()).all(is_known) {
            Some(t!("The other worktree is gone."))
        } else {
            self.hindrance(&step.workspace, cx)
        };
        if let Some(why) = hindrance {
            let palette = Palette::get(cx);
            return div().flex_none().text_size(theme::SMALL).text_color(palette.faint).child(why).into_any_element();
        }
        let (step, base) = (step.clone(), base.to_owned());
        let open = |id: &WorkspaceId| {
            steps.iter().any(|other| other.workspace == *id && other.missing.contains(&Missing::Commit))
        };
        let open: Vec<_> = step.with.iter().filter_map(|rival| rival.workspace.clone()).filter(open).collect();
        let button = self.button("solve", t!("Let an agent solve it\u{2026}"), false, cx);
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
        let own = workspaces.iter().find(|known| known.id == step.workspace).and_then(|own| own.branch.clone());
        let text = task(step, base, own.as_deref(), &opponents.collect::<Vec<_>>());
        self.brief(step.workspace.clone(), Some((None, text.clone())), Vec::new(), window, cx);
        if let Some(Modal::Agent { offered, .. }) = &mut self.modal {
            *offered = Some(text);
        }
    }
}
