//! What the work of agents has cost, and how good it was. Only numbers: nothing that anybody has said is kept.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::agent::AgentKind;
use crate::evidence::{Ending, Evidence};
use crate::id::{AgentId, ProjectId, TaskId, WorkspaceId};
use crate::prices::cost_of;
use crate::project::Millis;
use crate::transcript::{Record, Spend, Tokens};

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
        let rest = || t!("{count} tokens", count = short(self.unpriced));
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
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Stint {
    pub task: TaskId,
    pub from: Millis,
    pub until: Option<Millis>,
}

/// What was used for one task, or for none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub task: Option<TaskId>,
    pub bill: Bill,
}

/// From one time to another, with both.
pub type Span = (Millis, Millis);

fn covers(spans: &[Span], at: Millis) -> bool {
    spans.iter().any(|(from, until)| (*from..=*until).contains(&at))
}

/// What one agent has used in one conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Talk {
    pub conversation: String,
    /// What is older belongs to somebody else.
    pub from: Millis,
    /// When the answers that count were given. No other agent has one of the same conversation in between.
    #[serde(default)]
    pub spans: Vec<Span>,
    /// The turns that count, by their hashes. Only of agents that write a copy of a conversation with other times.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<u64>,
    pub parts: Vec<Part>,
    /// Changes with everything that it was made from.
    pub seen: u64,
    /// When the answers were given that others have counted.
    #[serde(skip)]
    pub taken: Vec<Millis>,
}

/// The same in every version, because it is stored (FNV-1a).
fn hash_of(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

/// Which part of a conversation is an agent's own. Others may have had it before or meanwhile, and a copy of a conversation
/// begins with everything that was in the first one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Share {
    pub from: Millis,
    /// When the agent ended.
    pub until: Option<Millis>,
    /// When others have used the same conversation.
    pub theirs: Vec<Span>,
    /// Turns that others have counted already.
    pub taken: BTreeMap<u64, Claim>,
}

/// What another agent has counted of a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Claim {
    /// When that agent began, if it came later, or made its copy, which can take a while.
    pub since: Millis,
    /// It has a copy, with everything that was in the turn when the copy was made.
    pub is_copy: bool,
}

impl Claim {
    /// `begun` is when the turn began in this conversation. One that began before the other agent goes on here.
    fn covers(self, begun: Millis, at: Millis) -> bool {
        begun >= self.since || self.is_copy && at < self.since
    }
}

/// One request in one file. Each file counts its own.
type Request = (u32, u32);

struct Own {
    spend: Spend,
    request: Request,
}

/// Adds up what an agent has used in a conversation.
pub struct Meter {
    share: Share,
    /// How far each answer has come, whoever it belongs to. Some agents write down the sum of everything so far.
    reached: HashMap<String, Spend>,
    own: HashMap<String, Own>,
    unnamed: Vec<Own>,
    times: Vec<Millis>,
    turns: BTreeSet<u64>,
    /// When each turn began, whoever it belongs to.
    begun: HashMap<u64, Millis>,
    taken: Vec<Millis>,
    now: Request,
}

fn less(micros: Option<u64>, before: Option<u64>) -> Option<u64> {
    micros.map(|micros| micros.saturating_sub(before.unwrap_or_default()))
}

fn more(one: Option<u64>, other: Option<u64>) -> Option<u64> {
    one.zip(other).map(|(one, other)| one.saturating_add(other)).or(one).or(other)
}

impl Meter {
    pub fn new(share: Share) -> Self {
        Self {
            share,
            reached: HashMap::new(),
            own: HashMap::new(),
            unnamed: Vec::new(),
            times: Vec::new(),
            turns: BTreeSet::new(),
            begun: HashMap::new(),
            taken: Vec::new(),
            now: (0, 0),
        }
    }

    pub fn add(&mut self, record: Record) {
        match record {
            Record::Asked(_) => self.now.1 += 1,
            Record::Opened => self.now = (self.now.0 + 1, 0),
            Record::Said { .. } => {}
            Record::Spent(spend) => self.spent(spend),
        }
    }

    fn spent(&mut self, mut spend: Spend) {
        let turn = spend.turn.as_deref().map(hash_of);
        // Without a time it can only be taken for its own.
        let at = spend.at.unwrap_or(self.share.from);
        let begun = turn.map_or(at, |turn| *self.begun.entry(turn).or_insert(at));
        let claim = turn.and_then(|turn| self.share.taken.get(&turn));
        let is_taken = claim.is_some_and(|claim| claim.covers(begun, at))
            || spend.at.is_some_and(|at| covers(&self.share.theirs, at));
        if let Some(key) = &spend.key {
            let grown = spend.clone();
            match self.reached.get_mut(key) {
                Some(reached) => {
                    spend.tokens = spend.tokens.minus(reached.tokens);
                    spend.micros = less(spend.micros, reached.micros);
                    reached.tokens = reached.tokens.most(grown.tokens);
                    reached.micros = reached.micros.max(grown.micros);
                }
                None => {
                    self.reached.insert(key.clone(), grown);
                }
            }
        }
        if at < self.share.from || self.share.until.is_some_and(|until| at > until) {
            return;
        }
        if is_taken {
            self.taken.push(at);
            return;
        }
        // Two that claim the same turn would each leave it to the other one.
        self.turns.extend(turn.filter(|_| claim.is_none()));
        if spend.tokens.sum() == 0 && spend.micros.unwrap_or_default() == 0 {
            return;
        }
        self.times.push(at);
        let own = Own { spend, request: self.now };
        let Some(key) = own.spend.key.clone() else { return self.unnamed.push(own) };
        match self.own.get_mut(&key) {
            Some(known) => {
                known.spend.tokens = known.spend.tokens.plus(own.spend.tokens);
                known.spend.micros = more(known.spend.micros, own.spend.micros);
            }
            None => {
                self.own.insert(key, own);
            }
        }
    }

    fn spans(&self) -> Vec<Span> {
        let mut times = self.times.clone();
        times.sort_unstable();
        times.dedup();
        let mut spans: Vec<Span> = Vec::new();
        for at in times {
            let is_next = |last: &&mut Span| !self.share.theirs.iter().any(|(from, _)| (last.1..=at).contains(from));
            match spans.last_mut().filter(is_next) {
                Some(last) => last.1 = at,
                None => spans.push((at, at)),
            }
        }
        spans
    }

    pub fn talk(self, conversation: &str, stints: &[Stint], seen: u64) -> Talk {
        let spans = self.spans();
        let all: Vec<_> = self.own.into_values().chain(self.unnamed).collect();
        let is_in = |stint: &Stint, own: &Own| {
            own.spend.at.is_some_and(|at| at >= stint.from && stint.until.is_none_or(|until| at <= until))
        };
        // A worker reports in the middle of an answer, and the rest of that answer is still for its task. The same goes for
        // each of its subagents.
        let last_requests = |stint: &Stint| {
            // Without any request nobody can tell where an answer ends.
            let own = all.iter().filter(|own| own.request.1 > 0 && is_in(stint, own)).map(|own| own.request);
            // The last one of each file stays.
            own.collect::<BTreeSet<_>>().into_iter().collect::<BTreeMap<_, _>>()
        };
        let last_requests: Vec<_> = stints.iter().map(last_requests).collect();
        let mut bills: BTreeMap<Option<TaskId>, Bill> = BTreeMap::new();
        for own in &all {
            let is_rest = |stint: &Stint, last: &BTreeMap<u32, u32>| {
                last.get(&own.request.0) == Some(&own.request.1) && own.spend.at.is_some_and(|at| at >= stint.from)
            };
            let known = stints.iter().zip(&last_requests).rev();
            let found = known.clone().find(|(stint, _)| is_in(stint, own));
            let found = found.or_else(|| known.clone().find(|(stint, last)| is_rest(stint, last)));
            bills.entry(found.map(|(stint, _)| stint.task.clone())).or_default().add(&own.spend);
        }
        let parts = bills.into_iter().filter(|(_, bill)| !bill.is_empty()).map(|(task, bill)| Part { task, bill });
        Talk {
            conversation: conversation.to_owned(),
            from: self.share.from,
            spans,
            turns: self.turns.into_iter().collect(),
            parts: parts.collect(),
            seen,
            taken: self.taken,
        }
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
    /// The files as they were then, taken like those of a check.
    #[serde(default)]
    pub tree: Option<String>,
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
    /// The one it is in now is the last one.
    #[serde(default)]
    pub talks: Vec<Talk>,
    #[serde(default)]
    pub course: Course,
}

impl Talk {
    fn bill(&self) -> Bill {
        self.parts.iter().fold(Bill::default(), |sum, part| sum.plus(part.bill))
    }
}

impl Entry {
    pub fn bill(&self) -> Bill {
        self.talks.iter().fold(Bill::default(), |sum, talk| sum.plus(talk.bill()))
    }

    pub fn talk(&self, conversation: &str) -> Option<&Talk> {
        self.talks.iter().find(|talk| talk.conversation == conversation)
    }

    /// Takes the place of what was known about this conversation. What somebody has deleted meanwhile was used all the
    /// same.
    pub fn set_talk(&mut self, mut talk: Talk) {
        let known = self.talks.iter().position(|known| known.conversation == talk.conversation);
        let known = known.map(|at| self.talks.remove(at));
        if let Some(known) = known
            && known.from == talk.from
            && !talk.taken.iter().any(|at| covers(&known.spans, *at))
            && known.bill().tokens.sum() > talk.bill().tokens.sum()
        {
            talk = Talk { seen: talk.seen, ..known };
        }
        self.talks.push(Talk { taken: Vec::new(), ..talk });
    }
}

/// What is an agent's own in a conversation. It began at `began`, and is noticed a little after that. `others` are all
/// that are known, with itself.
pub fn share_of<'a>(
    others: impl IntoIterator<Item = &'a Entry>,
    agent: &AgentId,
    began: Millis,
    until: Option<Millis>,
    conversation: &str,
) -> Share {
    let mut share = Share { from: began.saturating_sub(NOTICED), until, theirs: Vec::new(), taken: BTreeMap::new() };
    for other in others {
        let is_own = other.agent == *agent;
        // One that came later can only have what is newer than itself, also when it was read before this one.
        let is_later = !is_own && (other.began, &other.agent) > (began, agent);
        let since = if is_later { other.began } else { 0 };
        for talk in &other.talks {
            let is_same = talk.conversation == conversation;
            if is_own && is_same {
                share.from = share.from.max(talk.from);
                continue;
            }
            // The records of a copy have the time at which it was made.
            let copied = talk.spans.first().filter(|_| !is_own && !is_same).map(|(from, _)| *from);
            for turn in &talk.turns {
                let claim = Claim { since: copied.unwrap_or(since), is_copy: !is_same };
                let merge = |known: &mut Claim| {
                    *known = Claim { since: claim.since.min(known.since), is_copy: known.is_copy || claim.is_copy };
                };
                share.taken.entry(*turn).and_modify(merge).or_insert(claim);
            }
            if is_same {
                share.theirs.extend(&talk.spans);
            }
            // This one may be a copy of the one it comes from.
            if is_own && other.talk(conversation).is_none() {
                let last = talk.spans.last().map_or(0, |(_, until)| until + 1);
                share.from = share.from.max(last);
            }
        }
    }
    share.theirs.sort_unstable();
    share
}

impl Course {
    /// `tree` is what git calls the content of the worktree after the turn, if that is known.
    pub fn turned(&mut self, lines: u32, tree: Option<String>, at: Millis) {
        if lines == 0 {
            return;
        }
        let sum = if self.reviewed.is_some() { &mut self.corrected } else { &mut self.written };
        *sum = sum.saturating_add(lines);
        self.rested = Some(at);
        self.tree = tree;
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
    // Somebody else may have changed something since then.
    let is_its = last.course.tree.as_ref() == Some(&evidence.mark.tree);
    let is_first = is_its && last.course.check.is_none() && last.course.rested <= Some(evidence.began);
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
            0 => t!("never checked").to_owned(),
            checked => {
                let share = percent(self.passed.into(), checked.into());
                t!("{passed} of {checked} passed ({share}%)", passed = self.passed, checked = checked, share = share)
            }
        }
    }

    /// Such as `12% changed again, 5 reviews`.
    pub fn review_label(&self) -> String {
        match self.reviewed {
            0 => t!("never reviewed").to_owned(),
            count => {
                let share = percent(self.corrected, self.written);
                tn!(
                    count,
                    "{share}% changed again, {count} review",
                    "{share}% changed again, {count} reviews",
                    share = share
                )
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
    for part in entries.into_iter().flat_map(|entry| &entry.talks).flat_map(|talk| &talk.parts) {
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
        Spend { key: key.map(str::to_owned), turn: None, at: Some(at), model, tokens, micros: None, mode: Mode::Usual }
    }

    /// What the task `None` and others have got.
    type Outputs = Vec<(Option<TaskId>, u64)>;

    /// A conversation of an agent that ran from 100 s to 200 s.
    fn metered(records: impl IntoIterator<Item = Record>, stints: &[Stint]) -> Outputs {
        let mut meter =
            Meter::new(Share { from: 95_000, until: Some(200_000), theirs: Vec::new(), taken: BTreeMap::new() });
        records.into_iter().for_each(|record| meter.add(record));
        meter.talk("talk", stints, 0).parts.into_iter().map(|part| (part.task, part.bill.tokens.output)).collect()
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
        let parts = metered(spends.map(Record::Spent), &[]);

        // Then
        assert_eq!(parts, [(None, 320)]);
    }

    #[test]
    fn given_agent_that_writes_down_sums_when_adding_up_then_what_was_there_before_is_taken_off() {
        // Given
        let sums = [spend(Some("all"), 50_000, 1000), spend(Some("all"), 150_000, 1500)];

        // When
        let parts = metered(sums.map(Record::Spent), &[]);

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
        let parts = metered(spends.map(|(at, output)| Record::Spent(spend(None, at, output))), &stints);

        // Then
        assert_eq!(parts, [(None, 301), (Some(TaskId::new("one")), 20), (Some(TaskId::new("two")), 4000)]);
    }

    #[test]
    fn given_worker_that_reports_in_the_middle_of_an_answer_when_adding_up_then_the_rest_of_it_is_for_the_task() {
        // Given
        let stints = [Stint { task: TaskId::new("one"), from: 100_000, until: Some(110_000) }];
        let own = |at, output| Record::Spent(spend(None, at, output));
        let asked = || Record::Asked("more".into());
        let records = [asked(), own(109_000, 1), own(111_000, 20), asked(), own(112_000, 300)];

        // When
        let parts = metered(records, &stints);

        // Then
        assert_eq!(parts, [(None, 300), (Some(TaskId::new("one")), 21)]);
    }

    #[test]
    fn given_worker_with_a_subagent_when_its_terminal_is_used_again_then_the_task_pays_for_neither() {
        // Given
        let stints = [Stint { task: TaskId::new("one"), from: 100_000, until: Some(110_000) }];
        let own = |at, output| Record::Spent(spend(None, at, output));
        let asked = || Record::Asked("more".into());
        let main = [asked(), own(105_000, 1), own(111_000, 20), asked(), own(120_000, 300)];
        let helpers = [
            [Record::Opened, asked(), own(109_000, 4000), own(112_000, 50_000)],
            [Record::Opened, asked(), own(121_000, 600_000), own(122_000, 7_000_000)],
        ];

        // When
        let parts = metered(main.into_iter().chain(helpers.into_iter().flatten()), &stints);

        // Then
        assert_eq!(parts, [(None, 7_600_300), (Some(TaskId::new("one")), 54_021)]);
    }

    /// Reads a conversation for an agent, as the daemon does, and tells what it has used by then.
    fn read(entries: &mut [Entry], at: usize, conversation: &str, records: &[Record]) -> u64 {
        let agent = entries[at].agent.clone();
        let share = share_of(&*entries, &agent, entries[at].began, None, conversation);
        let mut meter = Meter::new(share);
        records.iter().cloned().for_each(|record| meter.add(record));
        entries[at].set_talk(meter.talk(conversation, &[], 0));
        entries[at].bill().tokens.output
    }

    fn began(agent: &str, began: Millis) -> Entry {
        Entry { began, ..entry(agent, AgentKind::Claude, None) }
    }

    #[test]
    fn given_agent_that_goes_on_in_a_copy_of_its_conversation_when_adding_up_then_nothing_counts_twice() {
        // Given
        let mut entries = [began("a", 100_000)];
        let own = |key: &str, at| Record::Spent(spend(Some(key), at, 10));
        let first = [own("1", 110_000), own("2", 120_000)];
        let copy = [&first[..], &[own("3", 130_000)]].concat();
        let longer = [&first[..], &[own("4", 140_000)]].concat();

        // When
        let sums = [("first", &first[..]), ("copy", &copy), ("copy", &copy), ("first", &longer), ("copy", &copy)];
        let sums = sums.map(|(conversation, records)| read(&mut entries, 0, conversation, records));

        // Then
        assert_eq!(sums, [20, 30, 30, 40, 40]);
    }

    #[test]
    fn given_agent_that_continues_the_conversation_of_another_at_once_when_adding_up_then_nothing_counts_twice() {
        // Given
        let mut entries = [began("a", 100_000), began("b", 122_000)];
        let own = |key: &str, at| Record::Spent(spend(Some(key), at, 10));
        let records = [own("1", 110_000), own("2", 120_000), own("3", 125_000)];

        // When
        let early = read(&mut entries, 1, "talk", &records);
        let first = read(&mut entries, 0, "talk", &records[..2]);
        let second = read(&mut entries, 1, "talk", &records);

        // Then
        assert_eq!((early, first, second), (20, 10, 20));
    }

    #[test]
    fn given_two_agents_that_take_turns_in_a_conversation_when_adding_up_then_nothing_counts_twice() {
        // Given
        let mut entries = [began("older", 100_000), began("newer", 200_000)];
        let own = |key: &str, at| Record::Spent(spend(Some(key), at, 10));
        let records = [own("1", 110_000), own("2", 210_000), own("3", 220_000), own("4", 230_000), own("5", 240_000)];

        // When
        let turns = [(0, 1), (1, 3), (0, 4), (1, 5), (0, 5), (1, 5)];
        let sums = turns.map(|(agent, written)| read(&mut entries, agent, "talk", &records[..written]));

        // Then
        assert_eq!(sums, [10, 20, 20, 30, 20, 30]);
    }

    #[test]
    fn given_older_agent_that_goes_on_in_the_conversation_of_a_newer_one_when_adding_up_then_only_the_rest_is_its_own()
    {
        // Given
        let mut entries = [began("older", 100_000), began("newer", 200_000)];
        let own = |key: &str, at| Record::Spent(spend(Some(key), at, 10));
        let theirs = [own("1", 210_000), own("2", 220_000), own("3", 230_000)];

        // When
        let first = read(&mut entries, 0, "own", &[own("0", 110_000)]);
        let newer = read(&mut entries, 1, "theirs", &theirs[..2]);
        let both = read(&mut entries, 0, "theirs", &theirs);

        // Then
        assert_eq!((first, newer, both), (10, 20, 20));
    }

    #[test]
    fn given_sums_that_two_agents_have_raised_when_adding_up_then_each_pays_for_its_steps() {
        // Given
        let mut entries = [began("older", 100_000), began("newer", 200_000)];
        let sum = |at, output| Record::Spent(spend(Some("all"), at, output));
        let records = [sum(110_000, 10), sum(210_000, 15), sum(220_000, 115)];

        // When
        let turns = [(0, 1), (1, 2), (0, 3), (1, 3)];
        let sums = turns.map(|(agent, written)| read(&mut entries, agent, "talk", &records[..written]));

        // Then
        assert_eq!(sums, [10, 5, 110, 5]);
    }

    #[test]
    fn given_copy_that_has_other_times_when_adding_up_then_its_turns_tell_what_is_old() {
        // Given
        let mut entries = [began("a", 100_000), began("b", 200_000)];
        let own = |turn: &str, at| {
            Record::Spent(Spend { turn: Some(turn.into()), ..spend(Some(&format!("{turn} {at}")), at, 10) })
        };
        let copy = [own("1", 201_000), own("2", 201_000), own("3", 210_000)];

        // When
        let early = read(&mut entries, 1, "copy", &copy[..2]);
        let first = read(&mut entries, 0, "talk", &[own("1", 110_000), own("2", 120_000)]);
        let second = [&copy[..2], &copy].map(|records| read(&mut entries, 1, "copy", records));

        // Then
        assert_eq!((early, first, second), (20, 0, [20, 30]));
    }

    #[test]
    fn given_copy_that_was_made_in_the_middle_of_a_turn_when_adding_up_then_the_rest_of_it_counts_for_the_first_agent()
    {
        // Given
        let mut entries = [began("a", 100_000), began("b", 200_000)];
        let own = |turn: &str, at| {
            Record::Spent(Spend { turn: Some(turn.into()), ..spend(Some(&format!("{turn} {at}")), at, 10) })
        };
        let first = [own("1", 110_000), own("1", 210_000), own("1", 220_000)];
        let copy = [own("1", 201_000), own("2", 202_000)];

        // When
        let sums = [(1, &copy[..]), (0, &first[..]), (1, &copy[..]), (0, &first[..])];
        let sums = sums.map(|(agent, records)| read(&mut entries, agent, ["talk", "copy"][agent], records));

        // Then
        assert_eq!(sums, [20, 20, 20, 20]);
    }

    #[rstest]
    #[case::first_answer_before_the_copy(200_000, &[205_000, 220_000, 230_000], 1)]
    #[case::one_before_the_other_agent_and_one_before_the_copy(200_000, &[110_000, 205_000, 220_000], 2)]
    #[case::other_agent_that_waited_before_the_first_began(50_000, &[110_000, 220_000, 230_000], 1)]
    fn given_copy_that_was_made_a_while_after_its_agent_began_when_adding_up_then_each_answer_counts_once(
        #[case] other_began: Millis,
        #[case] first: &[Millis],
        #[case] copied: usize,
    ) {
        // Given
        let mut entries = [began("a", 100_000), began("b", other_began)];
        let own = |name: &str, at| {
            Record::Spent(Spend { turn: Some("1".into()), ..spend(Some(&format!("{name} {at}")), at, 10) })
        };
        let first: Vec<_> = first.iter().map(|at| own("first", *at)).collect();
        let copy: Vec<_> = (0..copied).map(|nth| own(&format!("copy {nth}"), 210_000)).collect();

        // When
        let later = read(&mut entries, 1, "copy", &copy);
        let sum = later + read(&mut entries, 0, "talk", &first);

        // Then
        assert_eq!(sum, 30);
    }

    #[test]
    fn given_answer_right_before_another_agent_is_noticed_when_adding_up_then_only_one_of_them_pays_for_it() {
        // Given
        let mut entries = [began("a", 100_000), began("b", 200_000)];
        let own = |key: &str, at| Record::Spent(spend(Some(key), at, 10));
        let records = [own("1", 110_000), own("2", 199_000), own("3", 205_000)];

        // When
        let later = read(&mut entries, 1, "talk", &records);
        let first = read(&mut entries, 0, "talk", &records);

        // Then
        assert_eq!((later, first), (20, 10));
    }

    #[test]
    fn given_conversation_that_has_got_shorter_when_reading_it_again_then_what_was_used_stays() {
        // Given
        let mut entries = [began("a", 100_000)];
        let records = [Record::Spent(spend(Some("1"), 110_000, 10)), Record::Spent(spend(Some("2"), 120_000, 5))];

        // When
        let sums = [&records[..], &records[1..], &[]].map(|records| read(&mut entries, 0, "talk", records));

        // Then
        assert_eq!(sums, [15, 15, 15]);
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
            talks: Vec::new(),
            course: Course { written: 10, rested, tree: Some("after".into()), ..Course::default() },
        }
    }

    fn evidence(began: Millis, ending: Ending) -> Evidence {
        Evidence {
            workspace: WorkspaceId::new("w"),
            session: Some(SessionId::new("s")),
            command: "test".into(),
            mark: Mark { head: String::new(), tree: "after".into() },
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
    #[case::changed_by_somebody_else(Evidence { mark: Mark { head: String::new(), tree: "edited".into() }, ..evidence(300, Ending::Failed(1)) }, None)]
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
        reviewed.course.turned(200, Some("after".into()), 2);
        reviewed.course.review(3);
        reviewed.course.turned(50, Some("later".into()), 4);
        reviewed.course.check = Some(true);
        let mut failed = entry("b", AgentKind::Claude, Some(5));
        failed.course.check = Some(false);
        let entries = [reviewed, failed, entry("c", AgentKind::Codex, Some(1)), entry("d", AgentKind::Codex, None)];

        // When
        let scores = scores(&entries);

        // Then
        let labels: Vec<_> = scores.iter().map(|s| (s.kind, s.works, s.check_label(), s.review_label())).collect();
        let claude = (AgentKind::Claude, 2, "1 of 2 passed (50%)".into(), "25% changed again, 1 review".into());
        let codex = (AgentKind::Codex, 1, t!("never checked").into(), t!("never reviewed").into());
        assert_eq!(labels, [claude, codex]);
    }

    #[test]
    fn given_two_agents_in_a_worktree_when_adding_up_then_the_worktree_costs_both() {
        // Given
        let talk = |name: &str, micros| Talk {
            conversation: name.into(),
            parts: vec![Part { task: Some(TaskId::new("x")), bill: Bill { micros, ..Bill::default() } }],
            ..Talk::default()
        };
        let mut entries = [entry("a", AgentKind::Codex, None), entry("b", AgentKind::Claude, None)];
        entries[0].set_talk(talk("t", 1));
        entries[1].set_talk(talk("t", 5));
        entries[1].set_talk(talk("u", 15));

        // When
        let (worktrees, tasks) = (worktree_costs(&entries), task_costs(&entries));

        // Then
        let agents: Vec<_> = worktrees[0].agents.iter().map(|(kind, bill)| (*kind, bill.micros)).collect();
        assert_eq!((worktrees.len(), worktrees[0].bill.micros), (1, 21));
        assert_eq!(agents, [(AgentKind::Claude, 20), (AgentKind::Codex, 1)]);
        assert_eq!((tasks.len(), tasks[0].bill.micros), (1, 21));
    }
}
