//! `kw cost` and `kw score`

use kw_app::api::{Reply, Request, State};
use kw_core::id::ProjectId;
use kw_core::ledger::{FEW, Report, Score, WorktreeCost};
use kw_core::prices::AS_OF;

use crate::{App, Result};

fn project_name(state: &State, id: &ProjectId) -> String {
    state.projects.iter().find(|project| project.id == *id).map_or_else(|| id.to_string(), |p| p.name.clone())
}

/// Columns under each other, all but the last one.
fn columns<const N: usize>(rows: &[[String; N]]) -> Vec<String> {
    let widths: [usize; N] =
        std::array::from_fn(|at| rows.iter().map(|row| row[at].chars().count()).max().unwrap_or_default());
    let line = |row: &[String; N]| {
        let cells = row.iter().zip(widths).map(|(cell, width)| format!("{cell:<width$}"));
        cells.collect::<Vec<_>>().join("  ").trim_end().to_owned()
    };
    rows.iter().map(line).collect()
}

fn told_costs(state: &State, report: &Report, is_all: bool) -> String {
    if report.worktrees.is_empty() {
        return "nothing is known about what agents have used here".to_owned();
    }
    let row = |cost: &WorktreeCost| {
        let is_there = state.workspaces.iter().any(|workspace| workspace.id == cost.workspace);
        let place =
            if is_all { format!("{}/{}", project_name(state, &cost.project), cost.name) } else { cost.name.clone() };
        let agents = cost.agents.iter().map(|(kind, bill)| format!("{} {}", kind.label(), bill.label()));
        let gone = if is_there { "" } else { "  (removed)" };
        [cost.bill.label(), format!("{place}{gone}"), agents.collect::<Vec<_>>().join(", ")]
    };
    let mut lines = columns(&report.worktrees.iter().map(row).collect::<Vec<_>>());
    let task = |id| state.teams.tasks.iter().find(|task| task.id == id);
    let tasks =
        report.tasks.iter().filter_map(|cost| Some([cost.bill.label(), task(cost.task.clone())?.title.clone()]));
    let tasks = columns(&tasks.collect::<Vec<_>>());
    if !tasks.is_empty() {
        lines.push("tasks of runs:".to_owned());
        lines.extend(tasks);
    }
    lines.push(format!("at the prices of the API on {AS_OF}; a turn that still runs is read every 10 minutes"));
    lines.join("\n")
}

fn told_scores(state: &State, scores: &[Score], is_all: bool) -> String {
    if scores.is_empty() {
        return "no agent has finished a turn with changes here yet".to_owned();
    }
    let row = |score: &Score| {
        let name = score.kind.label();
        let name = if is_all { format!("{}/{name}", project_name(state, &score.project)) } else { name.to_owned() };
        let works = if score.works == 1 { "1 work".to_owned() } else { format!("{} works", score.works) };
        [name, works, score.check_label(), score.review_label()]
    };
    let mut lines = columns(&scores.iter().map(row).collect::<Vec<_>>());
    if scores.iter().any(Score::is_thin) {
        lines.push(format!("with fewer than {FEW} checks a share says little"));
    }
    lines.join("\n")
}

impl App {
    fn ledger(&mut self, project: Option<&str>, is_all: bool) -> Result<Report> {
        let project = if is_all { None } else { Some(self.project_or_current(project)?) };
        match self.ask(&Request::ShowLedger { project })? {
            Reply::Ledger(report) => Ok(report),
            other => Err(format!("unexpected answer: {other:?}").into()),
        }
    }

    pub fn cost(&mut self, project: Option<&str>, is_all: bool) -> Result<()> {
        let report = self.ledger(project, is_all)?;
        let state = self.state()?;
        let costs = serde_json::json!({"worktrees": report.worktrees, "tasks": report.tasks});
        self.show(&costs, || told_costs(&state, &report, is_all))
    }

    pub fn score(&mut self, project: Option<&str>, is_all: bool) -> Result<()> {
        let report = self.ledger(project, is_all)?;
        let state = self.state()?;
        self.show(&report.scores, || told_scores(&state, &report.scores, is_all))
    }
}
