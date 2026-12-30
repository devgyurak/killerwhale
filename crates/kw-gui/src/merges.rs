//! The worktrees of the project in the order to merge them, with what somebody has to solve on the way.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, div,
};
use gpui_component::tooltip::Tooltip;
use kw_app::api::{Reply, Request};
use kw_core::agent::Activity;
use kw_core::evidence::{CheckPlan, Evidence, Standing};
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::path::FileName;
use kw_core::radar::{Blind, Conflict, Findings, MergeOrder, Missing, RadarMode, Step};
use kw_core::source_control::short_ref;

use crate::file_icons::file_icon;
use crate::shell::Shell;
use crate::store::{Connection, Store};
use crate::theme::{self, Palette, dp};

/// What the order depends on, as far as the window knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Basis {
    project: ProjectId,
    findings: Option<Findings>,
    /// Commit of each worktree, and whether an agent works there.
    worktrees: Vec<(WorkspaceId, Option<String>, bool)>,
    plan: Option<CheckPlan>,
    checks: Vec<(WorkspaceId, Option<Evidence>, Standing)>,
}

pub struct Merges {
    store: Entity<Store>,
    /// Nobody asks while no tab shows it: every merge is tried out for the answer.
    is_shown: bool,
    known: Option<(Basis, Result<MergeOrder, String>)>,
    asking: Option<Task<()>>,
    _store: Subscription,
}

impl Merges {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&store, |merges, _, cx| merges.follow(cx));
        Self { store, is_shown: false, known: None, asking: None, _store: subscription }
    }

    fn basis(&self, cx: &Context<Self>) -> Option<Basis> {
        let store = self.store.read(cx);
        let project = store.selected().filter(|_| store.connection == Connection::Live)?.project.clone();
        let is_busy = |id: &WorkspaceId| {
            store.agents_in(id).any(|agent| {
                matches!(agent.status.activity, Activity::Working | Activity::Background | Activity::NeedsYou(_))
                    || agent.status.might_have_background()
            })
        };
        let own = store.state.workspaces.iter().filter(|w| w.project == project && w.present);
        let is_own = |id: &WorkspaceId| store.state.workspaces.iter().any(|w| w.id == *id && w.project == project);
        let checks = store.state.checks.iter().filter(|card| is_own(&card.workspace));
        let checks = checks.map(|card| (card.workspace.clone(), card.evidence.clone(), card.standing)).collect();
        let plan = store.state.plans.iter().find(|plan| plan.project == project).cloned();
        let worktrees = own.map(|w| (w.id.clone(), w.head.clone(), is_busy(&w.id))).collect();
        let findings = store.state.conflicts.iter().find(|findings| findings.project == project).cloned();
        Some(Basis { project, findings, worktrees, plan, checks })
    }

    pub fn show(&mut self, is_shown: bool, cx: &mut Context<Self>) {
        if self.is_shown != is_shown {
            self.is_shown = is_shown;
            self.follow(cx);
        }
    }

    /// Asks when something has changed since the last answer, one question at a time.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let basis = self.basis(cx);
        let is_known = |basis: &Basis| self.known.as_ref().is_some_and(|(known, _)| known == basis);
        if let Some(basis) = basis.filter(|basis| self.is_shown && self.asking.is_none() && !is_known(basis)) {
            self.ask(basis, cx);
        }
    }

    pub fn renew(&mut self, cx: &mut Context<Self>) {
        if let Some(basis) = self.basis(cx).filter(|_| self.asking.is_none()) {
            self.ask(basis, cx);
        }
    }

    fn ask(&mut self, basis: Basis, cx: &mut Context<Self>) {
        let reply = self.store.read(cx).request(Request::OrderMerges { project: basis.project.clone() }, cx);
        self.asking = Some(cx.spawn(async move |merges, cx| {
            let answer = match reply.await {
                Ok(Reply::MergeOrder(order)) => Ok(order),
                Ok(_) => Err(t!("the daemon gave an unexpected answer").to_owned()),
                Err(failure) => Err(failure.message),
            };
            // The window may be gone.
            let _ = merges.update(cx, |merges, cx| {
                merges.asking = None;
                merges.known = Some((basis, answer));
                merges.follow(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// None while nothing is known about this project.
    pub(crate) fn answer(&self, project: &ProjectId) -> Option<&Result<MergeOrder, String>> {
        self.known.as_ref().filter(|(basis, _)| basis.project == *project).map(|(_, answer)| answer)
    }
}

/// With whom a worktree would conflict, for its line in the sidebar and in words.
pub fn conflicts(
    findings: &Findings,
    own: &WorkspaceId,
    name: impl Fn(&WorkspaceId) -> String,
) -> Option<(String, Vec<String>)> {
    let base = short_ref(&findings.base);
    let others: Vec<_> = findings.of(own).collect();
    let called = |other: Option<&WorkspaceId>| other.map_or_else(|| base.to_owned(), &name);
    let in_words = others.iter().map(|(other, conflict)| {
        let files = tn!(conflict.count, "{count} file", "{count} files");
        t!("Would conflict with {name} in {files}", name = called(*other), files = files)
    });
    let short = match others.as_slice() {
        [] => return None,
        [(other, _)] => t!("conflicts with {name}", name = called(*other)),
        several => t!("conflicts with {count}", count = several.len()),
    };
    Some((short, in_words.collect()))
}

impl Shell {
    pub(crate) fn worktree_name(&self, id: &WorkspaceId, cx: &App) -> String {
        let workspaces = &self.store.read(cx).state.workspaces;
        workspaces.iter().find(|w| w.id == *id).map_or_else(|| id.to_string(), |w| w.name.clone())
    }

    pub(crate) fn merges_view(&self, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let Some(project) = self.store.read(cx).selected().map(|workspace| workspace.project.clone()) else {
            return div().into_any_element();
        };
        let merges = self.merges.read(cx);
        if let Some(clash) = self.clash.as_ref().filter(|clash| clash.project == project) {
            // The comparison stays while the order is worked out again.
            let order = merges.answer(&project).and_then(|answer| answer.as_ref().ok());
            let (steps, base) = order.map_or((&[][..], ""), |order| (&order.steps, &order.base));
            return self.clash_view(clash, steps, base, cx);
        }
        let say = |text: String| div().text_color(palette.dim).child(text).into_any_element();
        let content = match merges.answer(&project) {
            None => vec![say(t!("Trying out the merges\u{2026}").to_owned())],
            Some(Err(why)) => vec![say(t!("The order is not known: {why}", why = why))],
            Some(Ok(order)) if order.steps.is_empty() && order.blind.is_empty() => {
                vec![say(t!("No worktree has work that {base} does not have.", base = short_ref(&order.base)))]
            }
            Some(Ok(order)) => {
                let steps = order.steps.iter().enumerate().map(|(at, step)| self.merge_step(at, step, order, cx));
                steps.chain(order.blind.iter().map(|blind| self.unseen(blind, cx))).collect()
            }
        };
        let base = merges.answer(&project).and_then(|answer| answer.as_ref().ok()).map(|order| short_ref(&order.base));
        let title =
            base.map_or_else(|| t!("Merge order").to_owned(), |base| t!("Merge order into {base}", base = base));
        let refresh = self.button("renew-merges", t!("Refresh"), false, cx);
        let refresh = refresh.when(merges.asking.is_some(), |button| button.opacity(0.4));
        let head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(dp(8.0))
            .child(div().flex_1().min_w(dp(160.0)).font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .child(self.radar_choice(cx))
            .child(
                self.button("set-check", t!("Set test command\u{2026}"), false, cx)
                    .on_click(cx.listener(|shell, _, window, cx| shell.set_check(window, cx))),
            )
            .child(refresh.on_click(cx.listener(|shell, _, _, cx| shell.merges.update(cx, Merges::renew))));
        let about = t!("Tried out with what is not committed. Nothing is merged: that stays with you.");
        let about = div().text_size(theme::SMALL).text_color(palette.faint).child(about);
        let sheet = div().flex().flex_col().gap(dp(10.0)).max_w(dp(760.0)).p(dp(20.0)).child(head).child(about);
        div().id("merges").size_full().overflow_y_scroll().child(sheet.children(content)).into_any_element()
    }

    /// What is done about conflicts from now on.
    fn radar_choice(&self, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let now = self.store.read(cx).state.radar;
        let choices = [
            (RadarMode::Off, t!("Off"), t!("Worktrees are only compared while you look here.")),
            (RadarMode::Show, t!("Show"), t!("Worktrees that would conflict are marked in the sidebar.")),
            (
                RadarMode::Tell,
                t!("Tell agents"),
                t!("They are marked, and agents that work in them get one line about it."),
            ),
        ];
        let choices = choices.into_iter().map(|(mode, label, about)| {
            div()
                .id(label)
                .px(dp(8.0))
                .py(dp(3.0))
                .cursor_pointer()
                .rounded(theme::ROUND)
                .text_color(if mode == now { palette.text } else { palette.dim })
                .when(mode == now, |choice| choice.bg(palette.selected))
                .hover(|style| style.text_color(palette.text))
                .tooltip(move |window, cx| Tooltip::new(about).build(window, cx))
                .on_click(cx.listener(move |shell, _, _, cx| shell.ask(Request::WatchConflicts { mode }, cx)))
                .child(label)
        });
        let label = div().pr(dp(4.0)).text_color(palette.dim).child(t!("Conflict watch"));
        div().flex().flex_none().items_center().gap(dp(2.0)).text_size(theme::SMALL).child(label).children(choices)
    }

    fn unseen(&self, blind: &Blind, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let text = t!(
            "{name} could not be looked at: {why}",
            name = self.worktree_name(&blind.workspace, cx),
            why = blind.why
        );
        div().text_color(palette.dim).child(text).into_any_element()
    }

    fn merge_step(&self, at: usize, step: &Step, order: &MergeOrder, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let files = tn!(step.files, "{count} file", "{count} files");
        let missing = step.missing.iter().map(|missing| match missing {
            Missing::Rest => t!("an agent may be at work in it").to_owned(),
            Missing::Commit => t!("not everything is committed").to_owned(),
            Missing::Check => t!("its check has not passed with these files").to_owned(),
        });
        let about = std::iter::once(files).chain(missing).collect::<Vec<_>>().join(", ");
        let there = step.workspace.clone();
        let name = div()
            .id(SharedString::from(format!("merge-{}", step.workspace)))
            .min_w_0()
            .truncate()
            .text_ellipsis_middle()
            .cursor_pointer()
            .hover(|style| style.underline())
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.store.update(cx, |store, cx| store.select(&there, cx));
                shell.focus_tab(window, cx);
            }))
            .child(self.worktree_name(&step.workspace, cx));
        let head = div()
            .flex()
            .items_center()
            .gap(dp(8.0))
            .child(div().flex_none().w(dp(20.0)).text_color(palette.faint).child((at + 1).to_string()))
            .child(name)
            .child(div().flex_1().min_w_0().truncate().text_size(theme::SMALL).text_color(palette.dim).child(about));
        let conflict = step.conflict.as_ref().map(|conflict| self.conflict_of(step, conflict, order, cx));
        div()
            .flex()
            .flex_col()
            .gap(dp(6.0))
            .p(dp(10.0))
            .bg(palette.panel)
            .rounded(theme::ROUND)
            .child(head)
            .child(self.check_lines(&step.workspace, cx))
            .children(conflict)
            .into_any_element()
    }

    fn conflict_of(&self, step: &Step, conflict: &Conflict, order: &MergeOrder, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let own = &step.workspace;
        let mut groups = Vec::new();
        for (nth, rival) in step.with.iter().enumerate() {
            let other = rival.workspace.as_ref();
            let name = other.map_or_else(|| short_ref(&order.base).to_owned(), |id| self.worktree_name(id, cx));
            let files: Vec<_> = rival.conflict.files.iter().collect();
            let title = t!("Conflicts with {name}", name = name);
            groups.push((format!("{own}-{nth}"), title, Some(other), files, rival.conflict.count));
        }
        let others = step.others();
        if !others.is_empty() || step.with.is_empty() {
            let count = if step.with.is_empty() { conflict.count } else { count_of(&others) };
            groups.push((
                format!("{own}-all"),
                t!("Conflicts with the ones before it together").to_owned(),
                None,
                others,
                count,
            ));
        }
        let groups =
            groups.into_iter().map(|(id, title, other, files, count)| {
                let rest = count.saturating_sub(count_of(&files));
                let all: Vec<FileName> = files.iter().map(|file| (*file).clone()).collect();
                let rows = files.into_iter().enumerate().map(|(at, file)| {
                    let (own, other, base) = (own.clone(), other.map(|other| other.cloned()), order.base.clone());
                    let (file, all) = (file.clone(), all.clone());
                    div()
                        .id(SharedString::from(format!("clash-{id}-{at}")))
                        .max_w_full()
                        .flex()
                        .items_center()
                        .gap(dp(5.0))
                        .text_color(palette.dim)
                        .cursor_pointer()
                        .hover(|style| style.text_color(palette.text).underline())
                        .child(file_icon(&file.0, palette.dim))
                        .child(div().min_w_0().truncate().text_ellipsis_middle().child(file.shown()))
                        .tooltip(|window, cx| Tooltip::new(t!("Compare what both sides changed")).build(window, cx))
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            shell.show_clash(&own, other.as_ref().map(Option::as_ref), &base, &all, &file, window, cx);
                        }))
                });
                div().flex().flex_col().child(div().text_color(palette.danger).child(title)).children(rows).children(
                    (rest > 0).then(|| div().text_color(palette.dim).child(t!("and {count} more", count = rest))),
                )
            });
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(dp(6.0))
            .pl(dp(28.0))
            .text_size(theme::SMALL)
            .children(groups)
            .child(self.solve_button(step, &order.steps, &order.base, cx))
    }
}

fn count_of(files: &[&FileName]) -> u32 {
    u32::try_from(files.len()).unwrap_or(u32::MAX)
}
