//! What clients show all the time, without long texts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::board::{Board, line};
use super::{Address, Decision, Run, Task, Worker};

/// Enough for a line on the screen. The whole text is fetched when somebody opens it.
const SHOWN: usize = 200;

/// Mail that waits in a mailbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unread {
    pub to: Address,
    pub count: usize,
}

/// The open runs and what belongs to them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overview {
    pub runs: Vec<Run>,
    pub tasks: Vec<Task>,
    pub workers: Vec<Worker>,
    /// Questions the user has not answered.
    pub decisions: Vec<Decision>,
    pub unread: Vec<Unread>,
}

fn short(text: &str) -> String {
    line(text, SHOWN)
}

/// Copied field by field, because the long texts would be copied otherwise only to be thrown away.
fn shown(task: &Task) -> Task {
    Task {
        id: task.id.clone(),
        run: task.run.clone(),
        parent: task.parent.clone(),
        title: task.title.clone(),
        spec: short(&task.spec),
        after: task.after.clone(),
        state: task.state,
        result: task.result.as_deref().map(short),
        losses: task.losses,
        created_at: task.created_at,
        updated_at: task.updated_at,
    }
}

impl Board {
    pub fn overview(&self) -> Overview {
        let is_open = |id| self.run(id).is_ok_and(Run::is_open);
        let mut runs: Vec<_> = self.runs().filter(|run| run.is_open()).cloned().collect();
        let mut tasks: Vec<_> = self.tasks().filter(|task| is_open(&task.run)).map(shown).collect();
        let mut workers: Vec<_> = self.workers().filter(|worker| is_open(&worker.run)).cloned().collect();
        let open = self.decisions().filter(|decision| decision.answer.is_none() && is_open(&decision.run));
        let mut decisions: Vec<_> = open.cloned().collect();
        for decision in &mut decisions {
            decision.question = short(&decision.question);
        }
        for run in &mut runs {
            run.objective = short(&run.objective);
        }
        for worker in &mut workers {
            worker.outcome = worker.outcome.as_deref().map(short);
        }
        // Records come in the order of their random ids.
        runs.sort_by_key(|run| run.created_at);
        tasks.sort_by_key(|task| task.created_at);
        workers.sort_by_key(|worker| worker.started_at);
        decisions.sort_by_key(|decision| decision.asked_at);
        let mut unread: BTreeMap<_, usize> = BTreeMap::new();
        for mail in self.mail.values().filter(|mail| mail.read_at.is_none() && is_open(&mail.run)) {
            *unread.entry(mail.to.clone()).or_default() += 1;
        }
        let unread = unread.into_iter().map(|(to, count)| Unread { to, count }).collect();
        Overview { runs, tasks, workers, decisions, unread }
    }
}
