//! What the work of agents has cost, and how good it was. Only numbers: nothing that anybody has said is kept.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::agent::AgentKind;
use crate::evidence::{Ending, Evidence};
use crate::id::{AgentId, ProjectId, TaskId, WorkspaceId};
use crate::prices::cost_of;
use crate::project::Millis;
use crate::transcript::{Spend, Tokens};

/// Older work goes when there is more.
pub const MOST: usize = 2000;
/// An agent is noticed a little after it has started.
const NOTICED: Millis = 5000;
/// With fewer than this, a share says nothing.
pub const FEW: u32 = 10;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bill {
    pub tokens: Tokens,
    /// Millionths of a dollar.
    pub micros: u64,
    /// Tokens of models whose price nobody knows. They are not in the sum.
    pub unpriced: u64,
}

impl Bill {
    fn add(&mut self, spend: &Spend) {
        self.tokens = self.tokens.plus(spend.tokens);
        match cost_of(spend) {
            Some(micros) => self.micros = self.micros.saturating_add(micros),
            None => self.unpriced = self.unpriced.saturating_add(spend.tokens.sum()),
        }
    }

    #[must_use]
    pub fn plus(self, other: Self) -> Self {
        Self {
            tokens: self.tokens.plus(other.tokens),
            micros: self.micros.saturating_add(other.micros),
            unpriced: self.unpriced.saturating_add(other.unpriced),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Such as `$1.24`, `$0.40 + 12k tokens`, or `12k tokens` when no price is known.
    pub fn label(&self) -> String {
        let rest = || format!("{} tokens", short(self.unpriced));
        match (self.micros, self.unpriced) {
            (0, 1..) => rest(),
            (micros, 0) => dollars(micros),
            (micros, _) => format!("{} + {}", dollars(micros), rest()),
        }
    }
}

pub fn dollars(micros: u64) -> String {
    match micros {
        1..10_000 => "<$0.01".to_owned(),
        _ => format!("${}.{:02}", micros / 1_000_000, micros % 1_000_000 / 10_000),
    }
}

/// `950`, `12k`, `3.4M`.
pub fn short(count: u64) -> String {
    match count {
        0..1000 => count.to_string(),
        1000..1_000_000 => format!("{}k", count / 1000),
        _ => format!("{}.{}M", count / 1_000_000, count % 1_000_000 / 100_000),
    }
}

/// When an agent has worked on a task of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stint {
    pub task: TaskId,
    pub from: Millis,
    pub until: Option<Millis>,
}

/// What was used in one conversation, by one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub conversation: String,
    pub task: Option<TaskId>,
    pub bill: Bill,
}

/// Adds up what an agent has used in a conversation while it ran. Others may have had the same conversation before, and a
/// copy of a conversation begins with everything that was in the first one.
pub struct Meter {
    from: Millis,
    until: Option<Millis>,
    before: HashMap<String, Spend>,
    own: HashMap<String, Spend>,
    unnamed: Vec<Spend>,
}

fn grown(known: &mut HashMap<String, Spend>, key: &str, spend: Spend) {
    match known.get_mut(key) {
        Some(known) => {
            known.tokens = known.tokens.most(spend.tokens);
            known.micros = known.micros.max(spend.micros);
        }
        None => {
            known.insert(key.to_owned(), spend);
        }
    }
}

impl Meter {
    pub fn new(from: Millis, until: Option<Millis>) -> Self {
        let from = from.saturating_sub(NOTICED);
        Self { from, until, before: HashMap::new(), own: HashMap::new(), unnamed: Vec::new() }
    }

    pub fn add(&mut self, spend: Spend) {
        // Without a time it can only be taken for its own.
        let at = spend.at.unwrap_or(self.from);
        if self.until.is_some_and(|until| at > until) {
            return;
        }
        match spend.key.clone() {
            Some(key) if at < self.from => grown(&mut self.before, &key, spend),
            Some(key) => grown(&mut self.own, &key, spend),
            None if at >= self.from => self.unnamed.push(spend),
            None => {}
        }
    }

    pub fn parts(self, conversation: &str, stints: &[Stint]) -> Vec<Part> {
        let Self { before, own, unnamed, .. } = self;
        let mut bills: BTreeMap<Option<TaskId>, Bill> = BTreeMap::new();
        let named = own.into_iter().map(|(key, mut spend)| {
            // Some agents write down the sum of everything so far.
            if let Some(before) = before.get(&key) {
                spend.tokens = spend.tokens.minus(before.tokens);
                spend.micros = spend.micros.map(|micros| micros.saturating_sub(before.micros.unwrap_or_default()));
            }
            spend
        });
        for spend in named.chain(unnamed) {
            let is_in = |stint: &&Stint| {
                spend.at.is_some_and(|at| at >= stint.from && stint.until.is_none_or(|until| at <= until))
            };
            let task = stints.iter().rev().find(is_in).map(|stint| stint.task.clone());
            bills.entry(task).or_default().add(&spend);
        }
        let part = |(task, bill)| Part { conversation: conversation.to_owned(), task, bill };
        bills.into_iter().filter(|(_, bill)| !bill.is_empty()).map(part).collect()
    }
}

/// How the work of an agent went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Course {
    /// Lines it has added or deleted, until somebody reviewed it.
    pub written: u32,
    /// When it got the first remarks about its changes.
    pub reviewed: Option<Millis>,
    /// Lines it has added or deleted after that.
    pub corrected: u32,
    /// Whether the first check after its work has passed.
    pub check: Option<bool>,
    /// When its last turn with changes was over.
    pub rested: Option<Millis>,
}

/// The work of one agent in a worktree, from its start to its end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub agent: AgentId,
    pub kind: AgentKind,
    pub project: ProjectId,
    pub workspace: WorkspaceId,
    /// Of the worktree, which may be gone by now.
    pub name: String,
    pub began: Millis,
    /// Until when its conversations were read.
    #[serde(default)]
    pub read: Millis,
    #[serde(default)]
    pub parts: Vec<Part>,
    #[serde(default)]
    pub course: Course,
}

impl Entry {
    pub fn bill(&self) -> Bill {
        self.parts.iter().fold(Bill::default(), |sum, part| sum.plus(part.bill))
    }

    /// Takes the place of what was known about this conversation.
    pub fn set_parts(&mut self, conversation: &str, parts: Vec<Part>) {
        self.parts.retain(|part| part.conversation != conversation);
        self.parts.extend(parts);
    }
}

impl Course {
    pub fn turned(&mut self, lines: u32, at: Millis) {
        if lines == 0 {
            return;
        }
        let sum = if self.reviewed.is_some() { &mut self.corrected } else { &mut self.written };
        *sum = sum.saturating_add(lines);
        self.rested = Some(at);
    }

    /// Remarks about nothing it has done are only a prompt.
    pub fn review(&mut self, at: Millis) {
        if self.written > 0 && self.reviewed.is_none() {
            self.reviewed = Some(at);
        }
    }
}

/// Whose work a finished check is about, and whether it passed. None when it says nothing about anybody's first try.
pub fn first_try<'a>(entries: impl Iterator<Item = &'a Entry>, evidence: &Evidence) -> Option<(AgentId, bool)> {
    let passed = match evidence.ending {
        Ending::Passed => true,
        Ending::Failed { .. } => false,
        _ => return None,
    };
    if evidence.was_disturbed {
        return None;
    }
    let own = entries.filter(|entry| entry.workspace == evidence.workspace);
    let last = own.filter(|entry| entry.course.rested.is_some()).max_by_key(|entry| entry.course.rested)?;
    let is_first = last.course.check.is_none() && last.course.rested <= Some(evidence.began);
    is_first.then(|| (last.agent.clone(), passed))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeCost {
    pub workspace: WorkspaceId,
    pub project: ProjectId,
    pub name: String,
    pub bill: Bill,
    /// By agent, the most expensive one first.
    pub agents: Vec<(AgentKind, Bill)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCost {
    pub task: TaskId,
    pub bill: Bill,
}

/// How the agents of one kind did in a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Score {
    pub project: ProjectId,
    pub kind: AgentKind,
    /// Agents that have changed something.
    pub works: u32,
    pub checked: u32,
    pub passed: u32,
    pub reviewed: u32,
    /// Lines of the work that was reviewed, before that and after it.
    pub written: u64,
    pub corrected: u64,
    pub bill: Bill,
}

fn percent(part: u64, whole: u64) -> u64 {
    (part * 100 + whole / 2) / whole.max(1)
}

impl Score {
    /// Such as `7 of 9 passed (78%)`.
    pub fn check_label(&self) -> String {
        match self.checked {
            0 => "never checked".to_owned(),
            checked => {
                let share = percent(self.passed.into(), checked.into());
                format!("{} of {checked} passed ({share}%)", self.passed)
            }
        }
    }

    /// Such as `12% changed again, 5 reviews`.
    pub fn review_label(&self) -> String {
        match self.reviewed {
            0 => "never reviewed".to_owned(),
            count => {
                let share = percent(self.corrected, self.written);
                format!("{share}% changed again, {count} review{}", if count == 1 { "" } else { "s" })
            }
        }
    }

    pub fn is_thin(&self) -> bool {
        self.checked < FEW
    }
}

pub fn worktree_costs<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Vec<WorktreeCost> {
    let mut entries: Vec<_> = entries.into_iter().filter(|entry| !entry.bill().is_empty()).collect();
    entries.sort_by_key(|entry| entry.began);
    let mut costs: BTreeMap<&WorkspaceId, WorktreeCost> = BTreeMap::new();
    for entry in entries {
        let cost = costs.entry(&entry.workspace).or_insert_with(|| WorktreeCost {
            workspace: entry.workspace.clone(),
            project: entry.project.clone(),
            name: String::new(),
            bill: Bill::default(),
            agents: Vec::new(),
        });
        let bill = entry.bill();
        // The last name it had.
        cost.name.clone_from(&entry.name);
        cost.bill = cost.bill.plus(bill);
        match cost.agents.iter_mut().find(|(kind, _)| *kind == entry.kind) {
            Some((_, sum)) => *sum = sum.plus(bill),
            None => cost.agents.push((entry.kind, bill)),
        }
    }
    let dearest = |bill: &Bill| std::cmp::Reverse((bill.micros, bill.unpriced));
    let mut costs: Vec<_> = costs.into_values().collect();
    costs.iter_mut().for_each(|cost| cost.agents.sort_by_key(|(_, bill)| dearest(bill)));
    costs.sort_by_key(|cost| dearest(&cost.bill));
    costs
}

pub fn task_costs<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Vec<TaskCost> {
    let mut all: BTreeMap<&TaskId, Bill> = BTreeMap::new();
    for part in entries.into_iter().flat_map(|entry| &entry.parts) {
        if let Some(task) = &part.task {
            let sum = all.entry(task).or_default();
            *sum = sum.plus(part.bill);
        }
    }
    all.into_iter().map(|(task, bill)| TaskCost { task: task.clone(), bill }).collect()
}

/// By project, the one with the most first checks first.
pub fn scores<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Vec<Score> {
    let mut all: BTreeMap<(&ProjectId, &str), Score> = BTreeMap::new();
    for entry in entries.into_iter().filter(|entry| entry.course.rested.is_some()) {
        let score = all.entry((&entry.project, entry.kind.label())).or_insert_with(|| Score {
            project: entry.project.clone(),
            kind: entry.kind,
            works: 0,
            checked: 0,
            passed: 0,
            reviewed: 0,
            written: 0,
            corrected: 0,
            bill: Bill::default(),
        });
        let course = &entry.course;
        score.works += 1;
        score.checked += u32::from(course.check.is_some());
        score.passed += u32::from(course.check == Some(true));
        score.bill = score.bill.plus(entry.bill());
        if course.reviewed.is_some() {
            score.reviewed += 1;
            score.written += u64::from(course.written);
            score.corrected += u64::from(course.corrected);
        }
    }
    let mut scores: Vec<_> = all.into_values().collect();
    scores.sort_by(|a, b| (&a.project, b.checked, b.works).cmp(&(&b.project, a.checked, a.works)));
    scores
}

/// What the daemon tells about all this.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub worktrees: Vec<WorktreeCost>,
    pub tasks: Vec<TaskCost>,
    pub scores: Vec<Score>,
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::evidence::Mark;
    use crate::id::SessionId;
    use crate::transcript::Mode;

    fn spend(key: Option<&str>, at: Millis, output: u64) -> Spend {
        let tokens = Tokens { output, ..Tokens::default() };
        let model = Some("claude-opus-5-6".to_owned());
        Spend { key: key.map(str::to_owned), at: Some(at), model, tokens, micros: None, mode: Mode::Usual }
    }

    /// The conversations of an agent that ran from 100 s to 200 s.
    fn metered(spends: impl IntoIterator<Item = Spend>, stints: &[Stint]) -> Vec<(Option<TaskId>, u64)> {
        let mut meter = Meter::new(100_000, Some(200_000));
        spends.into_iter().for_each(|spend| meter.add(spend));
        meter.parts("talk", stints).into_iter().map(|part| (part.task, part.bill.tokens.output)).collect()
    }

    #[test]
    fn given_copy_of_a_conversation_when_adding_up_then_only_what_this_agent_used_counts_and_only_once() {
        // Given
        let spends = [
            spend(Some("before"), 50_000, 1000),
            spend(Some("own"), 110_000, 1),
            spend(Some("own"), 111_000, 20),
            spend(None, 120_000, 300),
            spend(None, 50_000, 5000),
            spend(Some("after"), 201_000, 40_000),
        ];

        // When
        let parts = metered(spends, &[]);

        // Then
        assert_eq!(parts, [(None, 320)]);
    }

    #[test]
    fn given_agent_that_writes_down_sums_when_adding_up_then_what_was_there_before_is_taken_off() {
        // Given
        let sums = [spend(Some("all"), 50_000, 1000), spend(Some("all"), 150_000, 1500)];

        // When
        let parts = metered(sums, &[]);

        // Then
        assert_eq!(parts, [(None, 500)]);
    }

    #[test]
    fn given_agent_with_two_tasks_when_adding_up_then_each_pays_for_its_time() {
        // Given
        let stint = |task: &str, from, until| Stint { task: TaskId::new(task), from, until };
        let stints = [stint("one", 110_000, Some(120_000)), stint("two", 130_000, None)];
        let spends = [105_000, 115_000, 125_000, 135_000].into_iter().zip([1, 20, 300, 4000]);

        // When
        let parts = metered(spends.map(|(at, output)| spend(None, at, output)), &stints);

        // Then
        assert_eq!(parts, [(None, 301), (Some(TaskId::new("one")), 20), (Some(TaskId::new("two")), 4000)]);
    }

    #[rstest]
    #[case::nothing(0, 0, "$0.00")]
    #[case::little(9999, 0, "<$0.01")]
    #[case::usual(1_249_999, 0, "$1.24")]
    #[case::partly_unknown(400_000, 12_900, "$0.40 + 12k tokens")]
    #[case::unknown(0, 3_450_000, "3.4M tokens")]
    fn given_bill_when_showing_then_unknown_prices_are_not_hidden(
        #[case] micros: u64,
        #[case] unpriced: u64,
        #[case] expected: &str,
    ) {
        // Given
        let bill = Bill { micros, unpriced, ..Bill::default() };

        // When
        let label = bill.label();

        // Then
        assert_eq!(label, expected);
    }

    fn entry(agent: &str, kind: AgentKind, rested: Option<Millis>) -> Entry {
        Entry {
            agent: AgentId::new(agent),
            kind,
            project: ProjectId::new("p"),
            workspace: WorkspaceId::new("w"),
            name: "fix".into(),
            began: 0,
            read: 0,
            parts: Vec::new(),
            course: Course { written: 10, rested, ..Course::default() },
        }
    }

    fn evidence(began: Millis, ending: Ending) -> Evidence {
        Evidence {
            workspace: WorkspaceId::new("w"),
            session: Some(SessionId::new("s")),
            command: "test".into(),
            mark: Mark { head: String::new(), tree: String::new() },
            was_disturbed: false,
            ending,
            began,
            took: 1,
            swap: None,
            tests: Vec::new(),
            more_tests: 0,
        }
    }

    #[rstest]
    #[case::passed(evidence(300, Ending::Passed), Some(("late", true)))]
    #[case::failed(evidence(300, Ending::Failed(1)), Some(("late", false)))]
    #[case::stopped(evidence(300, Ending::CutOff), None)]
    #[case::before_the_work_was_done(evidence(150, Ending::Failed(1)), None)]
    #[case::changed_meanwhile(Evidence { was_disturbed: true, ..evidence(300, Ending::Failed(1)) }, None)]
    #[case::elsewhere(Evidence { workspace: WorkspaceId::new("x"), ..evidence(300, Ending::Passed) }, None)]
    fn given_two_agents_in_a_worktree_when_it_is_checked_then_it_is_about_the_last_one_with_changes(
        #[case] evidence: Evidence,
        #[case] expected: Option<(&str, bool)>,
    ) {
        // Given
        let entries = [
            entry("early", AgentKind::Codex, Some(100)),
            entry("late", AgentKind::Claude, Some(200)),
            entry("reader", AgentKind::Claude, None),
        ];

        // When
        let found = first_try(entries.iter(), &evidence);

        // Then
        assert_eq!(found, expected.map(|(agent, passed)| (AgentId::new(agent), passed)));
    }

    #[test]
    fn given_work_that_was_checked_before_when_checking_again_then_the_first_try_stays() {
        // Given
        let mut entry = entry("a", AgentKind::Claude, Some(100));
        entry.course.check = Some(false);

        // When
        let found = first_try([&entry].into_iter(), &evidence(300, Ending::Passed));

        // Then
        assert_eq!(found, None);
    }

    #[test]
    fn given_works_of_two_kinds_when_scoring_then_only_reviewed_ones_count_for_what_was_changed_again() {
        // Given
        let mut reviewed = entry("a", AgentKind::Claude, None);
        reviewed.course = Course::default();
        reviewed.course.review(1);
        reviewed.course.turned(200, 2);
        reviewed.course.review(3);
        reviewed.course.turned(50, 4);
        reviewed.course.check = Some(true);
        let mut failed = entry("b", AgentKind::Claude, Some(5));
        failed.course.check = Some(false);
        let entries = [reviewed, failed, entry("c", AgentKind::Codex, Some(1)), entry("d", AgentKind::Codex, None)];

        // When
        let scores = scores(&entries);

        // Then
        let labels: Vec<_> = scores.iter().map(|s| (s.kind, s.works, s.check_label(), s.review_label())).collect();
        let claude = (AgentKind::Claude, 2, "1 of 2 passed (50%)".into(), "25% changed again, 1 review".into());
        let codex = (AgentKind::Codex, 1, "never checked".into(), "never reviewed".into());
        assert_eq!(labels, [claude, codex]);
    }

    #[test]
    fn given_two_agents_in_a_worktree_when_adding_up_then_the_worktree_costs_both() {
        // Given
        let part = |micros| Part {
            conversation: "t".into(),
            task: Some(TaskId::new("x")),
            bill: Bill { micros, ..Bill::default() },
        };
        let mut entries = [entry("a", AgentKind::Codex, None), entry("b", AgentKind::Claude, None)];
        entries[0].set_parts("t", vec![part(5)]);
        entries[0].set_parts("t", vec![part(1)]);
        entries[1].set_parts("t", vec![part(20)]);

        // When
        let (worktrees, tasks) = (worktree_costs(&entries), task_costs(&entries));

        // Then
        let agents: Vec<_> = worktrees[0].agents.iter().map(|(kind, bill)| (*kind, bill.micros)).collect();
        assert_eq!((worktrees.len(), worktrees[0].bill.micros), (1, 21));
        assert_eq!(agents, [(AgentKind::Claude, 20), (AgentKind::Codex, 1)]);
        assert_eq!((tasks.len(), tasks[0].bill.micros), (1, 21));
    }
}
