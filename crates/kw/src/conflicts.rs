//! `kw conflicts` and `kw merge-order`

use clap::ValueEnum;
use kw_app::api::{Reply, Request, State};
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::radar::{Blind, Conflict, Findings, Missing, RadarMode, Step};
use kw_core::source_control::short_ref;

use crate::{App, Result};

#[derive(Clone, Copy, ValueEnum)]
pub enum Watch {
    /// Nobody looks, unless you ask.
    Off,
    /// They are shown in the window.
    Show,
    /// Agents that work in one of the worktrees are told, too.
    Tell,
}

impl From<Watch> for RadarMode {
    fn from(watch: Watch) -> Self {
        match watch {
            Watch::Off => Self::Off,
            Watch::Show => Self::Show,
            Watch::Tell => Self::Tell,
        }
    }
}

fn name(state: &State, id: &WorkspaceId) -> String {
    state.workspaces.iter().find(|w| w.id == *id).map_or_else(|| id.to_string(), |w| w.name.clone())
}

fn files(conflict: &Conflict) -> Vec<String> {
    let named = u32::try_from(conflict.files.len()).unwrap_or(u32::MAX);
    let rest = conflict.count.saturating_sub(named);
    let names = conflict.files.iter().map(|file| format!("    {}", file.0.display()));
    names.chain((rest > 0).then(|| format!("    and {rest} more files"))).collect()
}

fn unseen(state: &State, blind: &[Blind]) -> Vec<String> {
    blind
        .iter()
        .map(|blind| format!("{} could not be looked at: {}", name(state, &blind.workspace), blind.why))
        .collect()
}

fn told(state: &State, findings: &Findings, own: Option<&WorkspaceId>) -> String {
    let mut lines = Vec::new();
    let is_wanted =
        |one: &WorkspaceId, other: Option<&WorkspaceId>| own.is_none_or(|own| own == one || Some(own) == other);
    for clash in findings.clashes.iter().filter(|clash| is_wanted(&clash.one, clash.other.as_ref())) {
        let other = clash.other.as_ref().map_or_else(|| short_ref(&findings.base).to_owned(), |id| name(state, id));
        lines.push(format!("{} and {other} conflict in", name(state, &clash.one)));
        lines.extend(files(&clash.conflict));
    }
    let blind: Vec<_> = findings.blind.iter().filter(|blind| is_wanted(&blind.workspace, None)).cloned().collect();
    if lines.is_empty() && blind.is_empty() {
        lines.push("nothing conflicts".into());
    }
    lines.extend(unseen(state, &blind));
    lines.join("\n")
}

fn step(state: &State, base: &str, at: usize, step: &Step) -> String {
    let count = if step.files == 1 { "1 file".to_owned() } else { format!("{} files", step.files) };
    let missing = step.missing.iter().map(|missing| match missing {
        Missing::Rest => "an agent works in it",
        Missing::Commit => "not everything is committed",
        Missing::Check => "its check has not passed with these files",
    });
    let about = std::iter::once(count).chain(missing.map(str::to_owned)).collect::<Vec<_>>().join(", ");
    let mut lines = vec![format!("{}. {}  ({about})", at + 1, name(state, &step.workspace))];
    if let Some(conflict) = &step.conflict {
        let with = step.against(base, |id| name(state, id));
        lines.push(format!("   conflicts with {with} in"));
        lines.extend(files(conflict));
    }
    lines.join("\n")
}

impl App {
    pub(crate) fn project_or_current(&mut self, wanted: Option<&str>) -> Result<ProjectId> {
        match wanted {
            Some(wanted) => self.project_named(wanted),
            None => Ok(self.workspace(None)?.project),
        }
    }

    pub fn conflicts(&mut self, worktree: Option<&str>, all: bool, watch: Option<Watch>) -> Result<()> {
        if let Some(watch) = watch {
            return self.perform(&Request::WatchConflicts { mode: watch.into() });
        }
        let workspace = self.workspace(worktree)?;
        let Reply::Conflicts(findings) = self.ask(&Request::FindConflicts { project: workspace.project })? else {
            return Err("unexpected answer".into());
        };
        let state = self.state()?;
        self.show(&findings, || told(&state, &findings, (!all).then_some(&workspace.id)))
    }

    pub fn merge_order(&mut self, project: Option<&str>) -> Result<()> {
        let project = self.project_or_current(project)?;
        let Reply::MergeOrder(order) = self.ask(&Request::OrderMerges { project })? else {
            return Err("unexpected answer".into());
        };
        let state = self.state()?;
        self.show(&order, || {
            let steps = order.steps.iter().enumerate().map(|(at, next)| step(&state, &order.base, at, next));
            let mut lines: Vec<_> = steps.collect();
            if lines.is_empty() {
                lines.push("no worktree has work of its own".into());
            } else {
                lines.insert(0, format!("into {}:", short_ref(&order.base)));
            }
            lines.extend(unseen(&state, &order.blind));
            lines.join("\n")
        })
    }
}
