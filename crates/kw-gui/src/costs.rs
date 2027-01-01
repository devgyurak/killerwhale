//! What the agents of a project have cost, and how their work went.

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, Context, Div, IntoElement, ParentElement, Styled, Window, div};
use kw_app::api::{Reply, Request};
use kw_core::ledger::{FEW, Report, Score, WorktreeCost};
use kw_core::prices::AS_OF;

use crate::dialogs::Modal;
use crate::shell::Shell;
use crate::theme::{self, Palette, dp};

/// Rows of a part that are shown. The dearest are first, and `sr cost` has them all.
const SHOWN: usize = 12;

pub(crate) struct Costs {
    project: String,
    /// The daemon's answer. None while it looks.
    report: Option<Result<Report, String>>,
}

fn heading(text: &'static str) -> Div {
    div().pt(dp(4.0)).font_weight(gpui::FontWeight::SEMIBOLD).child(text)
}

/// Something, more about it, and a value at the end.
fn row(name: String, detail: String, value: String, palette: Palette) -> Div {
    div()
        .flex()
        .gap(dp(10.0))
        .child(div().max_w(dp(220.0)).flex_none().truncate().child(name))
        .child(div().flex_1().min_w_0().truncate().text_color(palette.dim).child(detail))
        .child(div().flex_none().child(value))
}

fn more(all: usize, palette: Palette) -> Option<Div> {
    let left = all.checked_sub(SHOWN).filter(|left| *left > 0)?;
    Some(div().text_size(theme::SMALL).text_color(palette.dim).child(t!("and {left} more in \"sr cost\"", left = left)))
}

impl Shell {
    pub(crate) fn show_costs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let Some(project) = store.selected().map(|workspace| workspace.project.clone()) else { return };
        let known = store.state.projects.iter().find(|known| known.id == project);
        let name = known.map(|known| known.name.clone()).unwrap_or_default();
        let report = store.request(Request::ShowLedger { project: Some(project) }, cx);
        let asked = self.ask_plain(Modal::Costs(Box::new(Costs { project: name, report: None })), window, cx);
        cx.spawn(async move |shell, cx| {
            let report = match report.await {
                Ok(Reply::Ledger(report)) => Ok(report),
                Ok(_) => Err(t!("the daemon gave an unexpected answer").to_owned()),
                Err(failure) => Err(failure.message),
            };
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| {
                let is_open = shell.is_open(asked);
                if let Some(Modal::Costs(open)) = shell.modal.as_mut().filter(|_| is_open) {
                    open.report = Some(report);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn costs_sheet(&self, open: &Costs, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let plain = |text: String| div().text_color(palette.dim).child(text);
        let sheet = Self::sheet(t!("Costs and scores of {project}", project = open.project));
        let report = match &open.report {
            None => return sheet.child(plain(t!("Adding up\u{2026}").into())).into_any_element(),
            Some(Err(why)) => return sheet.children(Self::problem(Some(why), palette)).into_any_element(),
            Some(Ok(report)) => report,
        };
        let state = &self.store.read(cx).state;
        let worktree = |cost: &WorktreeCost| {
            let is_there = state.workspaces.iter().any(|workspace| workspace.id == cost.workspace);
            let agents = cost.agents.iter().map(|(kind, bill)| format!("{} {}", kind.label(), bill.label()));
            // With one agent it would only say the same again.
            let agents = if let [(kind, _)] = cost.agents[..] {
                kind.label().to_owned()
            } else {
                agents.collect::<Vec<_>>().join(", ")
            };
            let detail = if is_there { agents } else { t!("removed \u{b7} {agents}", agents = agents) };
            row(cost.name.clone(), detail, cost.bill.label(), palette)
        };
        let worktrees = div().flex().flex_col().gap(dp(4.0)).child(heading(t!("Worktrees")));
        let worktrees = if report.worktrees.is_empty() {
            worktrees.child(plain(t!("Nothing is known about what agents have used here.").into()))
        } else {
            worktrees
                .children(report.worktrees.iter().take(SHOWN).map(worktree))
                .children(more(report.worktrees.len(), palette))
        };
        let tasks: Vec<_> = report
            .tasks
            .iter()
            .filter_map(|cost| {
                let task = state.teams.tasks.iter().find(|task| task.id == cost.task)?;
                Some(row(task.title.clone(), String::new(), cost.bill.label(), palette))
            })
            .collect();
        let score = |score: &Score| {
            let works = tn!(score.works, "{count} work", "{count} works");
            let first = row(score.kind.label().to_owned(), works, score.check_label(), palette);
            div().flex().flex_col().child(first).child(plain(score.review_label()).text_size(theme::SMALL))
        };
        let scores = div().flex().flex_col().gap(dp(4.0)).child(heading(t!("First checks and reviews")));
        let scores = if report.scores.is_empty() {
            scores.child(plain(t!("No agent has finished a turn with changes here yet.").into()))
        } else {
            scores.children(report.scores.iter().map(score))
        };
        let is_thin = report.scores.iter().any(Score::is_thin);
        let mut about =
            t!("At the prices of the API on {date}. A turn that still runs is read every 10 minutes.", date = AS_OF);
        if is_thin {
            let thin = t!("With fewer than {few} checks a share says little.", few = FEW);
            about = format!("{about} {thin}");
        }
        sheet
            .child(worktrees)
            .when(!tasks.is_empty(), |sheet| {
                let count = tasks.len();
                let part = div().flex().flex_col().gap(dp(4.0)).child(heading(t!("Tasks of runs")));
                sheet.child(part.children(tasks.into_iter().take(SHOWN)).children(more(count, palette)))
            })
            .child(scores)
            .child(plain(about).text_size(theme::SMALL))
            .into_any_element()
    }
}
