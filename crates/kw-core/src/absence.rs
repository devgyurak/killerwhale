//! What has happened while the user did not look, and when that was.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::agent::{Activity, Agent, AgentKind, Need, Outcome};
use crate::evidence::{Card, Ending};
use crate::id::{AgentId, DecisionId, WorkspaceId};
use crate::orchestration::{Decision, Overview, Worker};
use crate::project::{Millis, Workspace};
use crate::pull_request::{Checks, PullAnswer, PullRequest, PullState, Review};
use crate::radar::Findings;

/// How many things that were looked at are remembered. Only those that are still there can be told again.
const MOST_KNOWN: usize = 1000;

/// Without a key, a click, or scrolling for so long, nobody is there.
pub const AWAY: Millis = 10 * 60_000;

/// What the window learns about the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Input,
    /// The window is there, and in front.
    Front,
    /// Something else is in front.
    Back,
    Closed,
    /// The screen is locked, or shows its saver.
    Locked,
    Unlocked,
}

/// Whether the user is there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Presence {
    last_input: Option<Millis>,
    is_front: bool,
    is_locked: bool,
    /// The window was closed or the screen locked since the last input, however short.
    has_left: bool,
}

impl Presence {
    /// `last_input` is from before the window was started. It was closed since then. Tells the same as `note`.
    pub fn resume(&mut self, last_input: Option<Millis>, now: Millis) -> Option<Millis> {
        (self.last_input, self.has_left) = (last_input, true);
        self.note(if self.is_front { Sign::Front } else { Sign::Back }, now)
    }

    pub fn last_input(&self) -> Option<Millis> {
        self.last_input
    }

    /// Whether the window is in front.
    pub fn is_front(&self) -> bool {
        self.is_front
    }

    /// Would what happens now be seen?
    pub fn is_there(&self, now: Millis) -> bool {
        self.is_front && !self.is_gone(now)
    }

    fn is_gone(&self, now: Millis) -> bool {
        self.is_locked || self.has_left || self.last_input.is_some_and(|last| now.saturating_sub(last) >= AWAY)
    }

    /// The window is open now and has already accounted for the time it was closed. A locked screen has not
    /// returned yet.
    pub(crate) fn arrived(&mut self, now: Millis) {
        if self.is_locked {
            return;
        }
        (self.last_input, self.has_left) = (Some(now), false);
    }

    /// Since when the user was away, when this is how they come back.
    pub fn note(&mut self, sign: Sign, now: Millis) -> Option<Millis> {
        match sign {
            Sign::Front => self.is_front = true,
            Sign::Back => self.is_front = false,
            Sign::Closed => (self.is_front, self.has_left) = (false, true),
            Sign::Locked => (self.is_locked, self.has_left) = (true, true),
            Sign::Unlocked => self.is_locked = false,
            // A key also unlocks a screen whose end nobody has told about.
            Sign::Input => (self.is_front, self.is_locked) = (true, false),
        }
        let is_back = self.is_front && !self.is_locked && !matches!(sign, Sign::Back | Sign::Closed | Sign::Locked);
        let since = self.last_input.filter(|_| is_back && self.is_gone(now));
        if since.is_some() || sign == Sign::Input || (is_back && self.last_input.is_none()) {
            (self.last_input, self.has_left) = (Some(now), false);
        }
        since
    }
}

/// What it was that something has happened to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    Agent(AgentId),
    Decision(DecisionId),
    Check,
    /// With another worktree, or with the branch everything is merged into.
    Conflict(Option<WorkspaceId>),
    Pull(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullNews {
    Opened,
    Merged,
    Closed,
    /// It is a draft again, or no longer.
    Draft,
    Ready,
    Approved,
    ChangesRequested,
    ChecksFailed,
    ChecksPassed,
    /// GitHub knows no open one of the branch any more, and none that ended with the commits that are here.
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Permission(AgentKind),
    Question(AgentKind),
    Decision,
    Done(AgentKind),
    Failed(AgentKind),
    CheckPassed,
    CheckFailed,
    Conflict,
    Pull(PullNews),
}

/// The groups in which it is told, the most urgent one first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Waits,
    Failed,
    CheckFailed,
    Conflict,
    Pull,
    CheckPassed,
    Done,
}

impl What {
    pub fn group(self) -> Group {
        match self {
            Self::Permission(_) | Self::Question(_) | Self::Decision => Group::Waits,
            Self::Failed(_) => Group::Failed,
            Self::CheckFailed => Group::CheckFailed,
            Self::Conflict => Group::Conflict,
            Self::Pull(_) => Group::Pull,
            Self::CheckPassed => Group::CheckPassed,
            Self::Done(_) => Group::Done,
        }
    }

    pub fn text(self) -> String {
        match self {
            Self::Permission(kind) => t!("{agent} asks for permission", agent = kind.label()),
            Self::Question(kind) => t!("{agent} asks you something", agent = kind.label()),
            Self::Decision => t!("Your agents need a decision").into(),
            Self::Done(kind) => t!("{agent} is done", agent = kind.label()),
            Self::Failed(kind) => t!("{agent} has failed", agent = kind.label()),
            Self::CheckPassed => t!("The check has passed").into(),
            Self::CheckFailed => t!("The check has failed").into(),
            Self::Conflict => t!("New conflict").into(),
            Self::Pull(news) => match news {
                PullNews::Opened => t!("Pull request opened"),
                PullNews::Merged => t!("Pull request merged"),
                PullNews::Closed => t!("Pull request closed"),
                PullNews::Draft => t!("Pull request is a draft again"),
                PullNews::Ready => t!("Pull request is ready for review"),
                PullNews::Approved => t!("Pull request approved"),
                PullNews::ChangesRequested => t!("Changes requested in the pull request"),
                PullNews::ChecksFailed => t!("Checks of the pull request have failed"),
                PullNews::ChecksPassed => t!("Checks of the pull request have passed"),
                PullNews::Over => t!("Pull request is no longer open"),
            }
            .into(),
        }
    }
}

impl Group {
    pub fn count(self, count: usize) -> String {
        match self {
            Self::Waits => tn!(count, "{count} waits for you", "{count} wait for you"),
            Self::Failed => tn!(count, "{count} agent failed", "{count} agents failed"),
            Self::CheckFailed => tn!(count, "{count} check failed", "{count} checks failed"),
            Self::Conflict => tn!(count, "{count} new conflict", "{count} new conflicts"),
            Self::Pull => tn!(count, "{count} pull request changed", "{count} pull requests changed"),
            Self::CheckPassed => tn!(count, "{count} check passed", "{count} checks passed"),
            Self::Done => t!("{count} done", count = count),
        }
    }
}

/// One thing that has happened. Neither a prompt nor anything an agent has written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub workspace: WorkspaceId,
    pub subject: Subject,
    pub what: What,
    pub at: Millis,
}

impl Event {
    /// Whether two events are the same result. Agent and decision results can move to another worktree; checks,
    /// conflicts, and pull requests belong to theirs.
    pub fn same_result(&self, other: &Self) -> bool {
        let is_anywhere = matches!(self.subject, Subject::Agent(_) | Subject::Decision(_));
        self.subject == other.subject
            && self.what == other.what
            && self.at == other.at
            && (is_anywhere || self.workspace == other.workspace)
    }

    /// One that is later than now is from before the clock was set back, and says nothing about what happens since then.
    fn counts_for(&self, other: &Self, now: Millis) -> bool {
        self.at <= now || other.at > now
    }

    /// Is it about the same thing? The newer one says how that is now. An agent stays the same in another worktree.
    fn is_like(&self, other: &Self) -> bool {
        let is_anywhere = matches!(self.subject, Subject::Agent(_) | Subject::Decision(_));
        self.subject == other.subject && (is_anywhere || self.workspace == other.workspace)
    }

    /// Does something that has waited still do so?
    fn still_waits(&self, agents: &[Agent], decisions: &[Decision]) -> bool {
        match &self.subject {
            Subject::Agent(id) => agents.iter().any(|agent| agent.id == *id && still_asks(agent)),
            Subject::Decision(id) => decisions.iter().any(|decision| decision.id == *id),
            _ => true,
        }
    }
}

/// What the user has looked at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LookedAt {
    /// They have opened a worktree. What came later stays.
    Worktree { workspace: WorkspaceId, until: Millis },
    /// Only these, and nothing that they have not been told. Their times are those of the daemon, also from before its clock
    /// was set back.
    These(Vec<Event>),
}

/// Of an agent that the end of the daemon has cut off, nobody has taken the question.
fn still_asks(agent: &Agent) -> bool {
    (matches!(agent.status.activity, Activity::NeedsYou(_)) && agent.is_alive()) || agent.cut_off
}

/// What counts of a pull request. Checks that run now are no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct PullMark {
    number: u64,
    state: PullState,
    review: Option<Review>,
    checks: Option<bool>,
}

impl PullMark {
    fn of(pull: &PullRequest) -> Self {
        let checks = match pull.checks {
            Checks::Failed => Some(false),
            Checks::Passed => Some(true),
            Checks::None | Checks::Cancelled | Checks::Pending | Checks::Neutral => None,
        };
        Self { number: pull.number, state: pull.state, review: pull.review, checks }
    }

    fn is_open(self) -> bool {
        matches!(self.state, PullState::Open | PullState::Draft)
    }

    fn news(self, before: Option<Self>) -> Option<PullNews> {
        let Some(before) = before.filter(|before| before.number == self.number) else {
            return match self.state {
                PullState::Merged => Some(PullNews::Merged),
                PullState::Closed => Some(PullNews::Closed),
                PullState::Open | PullState::Draft => Some(PullNews::Opened),
            };
        };
        if self.state != before.state {
            return Some(match self.state {
                PullState::Merged => PullNews::Merged,
                PullState::Closed => PullNews::Closed,
                PullState::Draft => PullNews::Draft,
                PullState::Open if before.state == PullState::Draft => PullNews::Ready,
                PullState::Open => PullNews::Opened,
            });
        }
        if self.checks != before.checks && self.checks == Some(false) {
            return Some(PullNews::ChecksFailed);
        }
        match self.review {
            Some(Review::ChangesRequested) if self.review != before.review => Some(PullNews::ChangesRequested),
            Some(Review::Approved) if self.review != before.review => Some(PullNews::Approved),
            _ if self.checks != before.checks && self.checks == Some(true) => Some(PullNews::ChecksPassed),
            _ => None,
        }
    }
}

/// What is known about the branches of one worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Branches {
    /// The one that GitHub was asked about the last time.
    current: String,
    /// When that was.
    #[serde(default)]
    asked: Millis,
    /// None when there was no pull request.
    pulls: BTreeMap<String, Option<PullMark>>,
}

/// What the daemon knows right now.
#[derive(Debug, Clone, Copy)]
pub struct Now<'a> {
    pub at: Millis,
    pub workspaces: &'a [Workspace],
    pub agents: &'a [Agent],
    pub teams: &'a Overview,
    pub cards: &'a [Card],
    pub findings: &'a [Findings],
}

impl Now<'_> {
    fn worker_of(&self, agent: &Agent) -> Option<&Worker> {
        self.teams.workers.iter().find(|worker| Some(&worker.session) == agent.session.as_ref())
    }

    /// Workers report to their coordinator, which tells the user when all of it is done.
    fn is_for_another(&self, event: &Event) -> bool {
        let Subject::Agent(id) = &event.subject else { return false };
        let is_worker = || self.agents.iter().any(|agent| agent.id == *id && self.worker_of(agent).is_some());
        matches!(event.what, What::Done(_)) && is_worker()
    }

    fn agents(&self) -> impl Iterator<Item = Event> {
        self.agents.iter().filter_map(|agent| {
            // Nobody can go to one in another application from here.
            agent.session.as_ref()?;
            let what = match agent.status.activity {
                Activity::NeedsYou(_) if !still_asks(agent) => return None,
                Activity::NeedsYou(Need::Permission) => What::Permission(agent.kind),
                Activity::NeedsYou(_) => What::Question(agent.kind),
                Activity::Done(Outcome::Failed) => What::Failed(agent.kind),
                // Also when it has ended since then: nobody may have been there to see it.
                Activity::Done(Outcome::Completed) if !agent.is_alive() || !agent.status.might_have_background() => {
                    What::Done(agent.kind)
                }
                _ => return None,
            };
            // Not that of its terminal, which can be the worktree around the folder the agent works in.
            let workspace = agent.workspace.clone()?;
            Some(Event { workspace, subject: Subject::Agent(agent.id.clone()), what, at: agent.status.since })
        })
    }

    fn decisions(&self) -> impl Iterator<Item = Event> {
        self.teams.decisions.iter().filter_map(|decision| {
            let worker = self.teams.workers.iter().rfind(|worker| worker.task == decision.task);
            let of_run = || self.teams.runs.iter().find(|run| run.id == decision.run)?.workspace.clone();
            let workspace = worker.and_then(|worker| worker.workspace.clone()).or_else(of_run)?;
            let subject = Subject::Decision(decision.id.clone());
            Some(Event { workspace, subject, what: What::Decision, at: decision.asked_at })
        })
    }

    fn checks(&self) -> impl Iterator<Item = Event> {
        self.cards.iter().filter_map(|card| {
            let evidence = card.evidence.as_ref()?;
            let what = match evidence.ending {
                Ending::Passed => What::CheckPassed,
                Ending::Failed(_) | Ending::TimedOut => What::CheckFailed,
                // That is no result.
                Ending::CutOff => return None,
            };
            let at = evidence.began.saturating_add(evidence.took);
            Some(Event { workspace: card.workspace.clone(), subject: Subject::Check, what, at })
        })
    }
}

type Pair = (WorkspaceId, Option<WorkspaceId>);

/// What the user has not looked at, by worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chronicle {
    /// What was before is no news.
    began: Millis,
    seen: BTreeMap<WorkspaceId, Millis>,
    events: Vec<Event>,
    /// Those that are known. When they began is not known any more after a restart of the daemon.
    #[serde(with = "pairs")]
    conflicts: BTreeSet<Pair>,
    pulls: BTreeMap<WorkspaceId, Branches>,
    /// What was looked at, the last one at the end.
    known: Vec<Event>,
}

/// JSON has no keys of several parts.
mod pairs {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{BTreeSet, Pair};

    pub fn serialize<S: Serializer>(pairs: &BTreeSet<Pair>, to: S) -> Result<S::Ok, S::Error> {
        pairs.iter().collect::<Vec<_>>().serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<BTreeSet<Pair>, D::Error> {
        Ok(Vec::deserialize(from)?.into_iter().collect())
    }
}

impl Chronicle {
    pub fn begin(now: Millis) -> Self {
        Self { began: now, ..Self::default() }
    }

    /// What needs the user first, and then the newest.
    pub fn events(&self) -> Vec<Event> {
        let mut events = self.events.clone();
        events.sort_by_key(|event| (event.what.group(), Reverse(event.at)));
        events
    }

    /// Worktrees whose pull request can still change.
    pub fn open_pulls(&self) -> Vec<WorkspaceId> {
        let is_open =
            |id: &WorkspaceId, branches: &Branches| self.pull(id, &branches.current).is_some_and(PullMark::is_open);
        self.pulls.iter().filter(|(id, branches)| is_open(id, branches)).map(|(id, _)| id.clone()).collect()
    }

    fn pull(&self, workspace: &WorkspaceId, branch: &str) -> Option<PullMark> {
        *self.pulls.get(workspace)?.pulls.get(branch)?
    }

    /// Was there one the last time?
    pub fn knows_pull(&self, workspace: &WorkspaceId, branch: &str) -> bool {
        self.pull(workspace, branch).is_some()
    }

    fn put(&mut self, event: Event, now: Millis) {
        // Two threads may have looked at almost the same time.
        let is_told = |old: &Event| {
            let is_older = event.at < old.at && old.counts_for(&event, now);
            old.is_like(&event) && (is_older || (event.at, event.what) == (old.at, old.what))
        };
        let is_known = |old: &Event| old.is_like(&event) && event.at <= old.at && old.counts_for(&event, now);
        if event.at <= self.began || self.events.iter().any(is_told) || self.known.iter().any(is_known) {
            return;
        }
        if self.seen.get(&event.workspace).is_some_and(|seen| event.at <= *seen) {
            // An agent can go to another worktree later, which has not been opened.
            return self.know(event, now);
        }
        match self.events.iter_mut().find(|old| old.is_like(&event)) {
            Some(old) => *old = event,
            None => self.events.push(event),
        }
    }

    fn know(&mut self, event: Event, now: Millis) {
        let is_known = |known: &Event| known.is_like(&event) && event.at <= known.at && known.counts_for(&event, now);
        if self.known.iter().any(is_known) {
            return;
        }
        self.known.retain(|known| !known.is_like(&event));
        self.known.push(event);
        self.known.drain(..self.known.len().saturating_sub(MOST_KNOWN));
    }

    pub fn follow(&mut self, now: &Now<'_>) {
        // From before the clock was set back. All that happens until it is that late again would be no news.
        self.began = self.began.min(now.at);
        // What was looked at until then is among what is known.
        self.seen.retain(|_, seen| *seen <= now.at);
        let is_known = |id: &WorkspaceId| now.workspaces.iter().any(|workspace| workspace.id == *id);
        self.seen.retain(|id, _| is_known(id));
        self.pulls.retain(|id, _| is_known(id));
        // An agent can go to another worktree, and one that has ended gets another when its own is removed.
        for event in &mut self.events {
            let Subject::Agent(id) = &event.subject else { continue };
            let place = now.agents.iter().find(|agent| agent.id == *id).and_then(|agent| agent.workspace.clone());
            event.workspace = place.unwrap_or_else(|| event.workspace.clone());
        }
        self.events.retain(|event| {
            is_known(&event.workspace)
                && (event.what.group() != Group::Waits || event.still_waits(now.agents, &now.teams.decisions))
        });
        let events: Vec<_> = now.agents().chain(now.decisions()).chain(now.checks()).collect();
        for event in events.into_iter().filter(|event| is_known(&event.workspace)) {
            // Also when its run is forgotten, after which nobody knows that it was a worker.
            if now.is_for_another(&event) { self.know(event, now.at) } else { self.put(event, now.at) }
        }
        self.follow_conflicts(now);
    }

    fn follow_conflicts(&mut self, now: &Now<'_>) {
        let project =
            |id: &WorkspaceId| now.workspaces.iter().find(|w| w.id == *id).map(|workspace| &workspace.project);
        // One that nobody could look at now may still be there, and so may all in a project that nobody has looked at yet.
        let is_over = |(one, other): &Pair| {
            let Some(project) = project(one) else { return true };
            let Some(found) = now.findings.iter().find(|found| found.project == *project) else { return false };
            let is_blind = found.blind_to(one).or_else(|| found.blind_to(other.as_ref()?)).is_some();
            !is_blind && found.between(one, other.as_ref()).is_none()
        };
        self.conflicts.retain(|pair| !is_over(pair));
        let conflicts = &self.conflicts;
        self.events.retain(|event| match &event.subject {
            Subject::Conflict(None) => conflicts.contains(&(event.workspace.clone(), None)),
            Subject::Conflict(Some(other)) => {
                let (one, other) = (event.workspace.clone(), other.clone());
                conflicts.contains(&(one.clone(), Some(other.clone()))) || conflicts.contains(&(other, Some(one)))
            }
            _ => true,
        });
        for clash in now.findings.iter().flat_map(|found| &found.clashes) {
            let turned = clash.other.clone().map(|other| (other, Some(clash.one.clone())));
            let pair = (clash.one.clone(), clash.other.clone());
            if turned.is_some_and(|turned| self.conflicts.contains(&turned)) || !self.conflicts.insert(pair) {
                continue;
            }
            // Told once, for the first of the two.
            let subject = Subject::Conflict(clash.other.clone());
            self.put(Event { workspace: clash.one.clone(), subject, what: What::Conflict, at: clash.since }, now.at);
        }
    }

    /// GitHub has answered about a branch. An answer to an older question than the last one counts no more: two windows can
    /// ask at the same time.
    pub fn hear(&mut self, workspace: &WorkspaceId, branch: &str, answer: &PullAnswer, asked: Millis, now: Millis) {
        let mark = match answer {
            PullAnswer::Found(pull) => Some(PullMark::of(pull)),
            PullAnswer::None | PullAnswer::Unpublished => None,
            PullAnswer::Elsewhere => return,
        };
        let branches = self.pulls.entry(workspace.clone()).or_default();
        // One from the future is from before the clock was set back.
        if asked < branches.asked && branches.asked <= now {
            return;
        }
        branches.asked = asked;
        branch.clone_into(&mut branches.current);
        if *answer == PullAnswer::Unpublished {
            // GitHub was not asked, so what is known stays.
            branches.pulls.entry(branch.to_owned()).or_default();
            return;
        }
        // While checks run, the last result stays what the next one is compared with.
        let before = branches.pulls.get(branch).copied();
        let kept = mark.map(|mark| {
            let old = before.flatten().filter(|old| old.number == mark.number && mark.checks.is_none());
            PullMark { checks: mark.checks.or_else(|| old?.checks), ..mark }
        });
        branches.pulls.insert(branch.to_owned(), kept);
        // The first answer about a branch tells nothing about what has changed.
        let Some(before) = before else { return };
        let news = match (kept, before) {
            (Some(mark), before) => mark.news(before).map(|news| (mark.number, news)),
            (None, Some(before)) if before.is_open() => Some((before.number, PullNews::Over)),
            (None, _) => None,
        };
        if let Some((number, news)) = news {
            let (subject, what) = (Subject::Pull(number), What::Pull(news));
            self.put(Event { workspace: workspace.clone(), subject, what, at: now }, now);
        }
    }

    pub fn see(&mut self, seen: LookedAt, now: Millis) {
        let events = match seen {
            LookedAt::Worktree { workspace, until } => {
                // Nobody has looked at what comes later.
                let until = until.min(now);
                // From before the clock was set back. It is not later than what they have looked at.
                let is_ahead = |event: &Event| event.at > now;
                let (over, rest) = self
                    .events
                    .drain(..)
                    .partition(|event| event.workspace == workspace && (event.at <= until || is_ahead(event)));
                self.events = rest;
                let seen = self.seen.entry(workspace).or_default();
                *seen = if *seen > now { until } else { until.max(*seen) };
                over
            }
            LookedAt::These(events) => {
                let is_told =
                    |one: &Event, event: &Event| one.is_like(event) && event.at <= one.at && one.counts_for(event, now);
                let is_among = |event: &Event| events.iter().any(|one| is_told(one, event));
                let (over, rest): (Vec<_>, _) = self.events.drain(..).partition(is_among);
                self.events = rest;
                events.into_iter().chain(over).collect()
            }
        };
        events.into_iter().for_each(|event| self.know(event, now));
    }
}

/// `42 minutes`, `3 hours`, or `2 days`.
pub fn time_away(time: Millis) -> String {
    match time / 60_000 {
        0 => t!("less than a minute").into(),
        minutes if minutes < 100 => tn!(minutes, "{count} minute", "{count} minutes"),
        minutes if minutes < 48 * 60 => tn!(minutes / 60, "{count} hour", "{count} hours"),
        minutes => tn!(minutes / (24 * 60), "{count} day", "{count} days"),
    }
}

/// `Away for 42 minutes · 1 waits for you · 1 check failed · 3 done`. None when there is nothing to tell.
pub fn summary(time: Millis, events: &[Event], unknown_pulls: usize) -> Option<String> {
    let mut counts: BTreeMap<Group, usize> = BTreeMap::new();
    events.iter().for_each(|event| *counts.entry(event.what.group()).or_default() += 1);
    let mut parts: Vec<_> = counts.into_iter().map(|(group, count)| group.count(count)).collect();
    parts.extend(match unknown_pulls {
        0 => None,
        count => Some(tn!(count, "{count} pull request not known", "{count} pull requests not known")),
    });
    (!parts.is_empty()).then(|| {
        let away = t!("Away for {time}", time = time_away(time));
        format!("{away} \u{b7} {}", parts.join(" \u{b7} "))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "helpers of tests")]
mod tests {
    use rstest::rstest;
    use serde_json::{Value, json};

    use super::*;

    const MINUTE: Millis = 60_000;

    /// What the user does, one after the other, and the times away that it ends.
    fn returns(presence: &mut Presence, signs: &[(Sign, Millis)]) -> Vec<Millis> {
        signs.iter().filter_map(|(sign, minute)| presence.note(*sign, minute * MINUTE)).map(|at| at / MINUTE).collect()
    }

    #[rstest]
    #[case::other_window_for_long(&[(Sign::Back, 101), (Sign::Front, 111)], &[100])]
    #[case::other_window_for_a_moment(&[(Sign::Back, 101), (Sign::Front, 109), (Sign::Input, 109)], &[])]
    #[case::short_look_without_a_key(&[(Sign::Back, 101), (Sign::Front, 105), (Sign::Back, 106), (Sign::Front, 111)], &[100])]
    #[case::nobody_at_the_desk(&[(Sign::Input, 110)], &[100])]
    #[case::works_all_the_time(&[(Sign::Input, 109), (Sign::Input, 118)], &[])]
    #[case::closed_for_a_moment(&[(Sign::Closed, 101), (Sign::Front, 102)], &[100])]
    #[case::locked_for_a_moment(&[(Sign::Locked, 101), (Sign::Unlocked, 102)], &[100])]
    #[case::unlocked_with_something_else_in_front(
        &[(Sign::Back, 100), (Sign::Locked, 101), (Sign::Unlocked, 102), (Sign::Front, 103)], &[100]
    )]
    #[case::key_without_word_about_the_end(&[(Sign::Locked, 101), (Sign::Input, 102)], &[100])]
    #[case::front_while_locked(&[(Sign::Locked, 101), (Sign::Front, 102)], &[])]
    #[case::twice(&[(Sign::Back, 101), (Sign::Front, 111), (Sign::Locked, 112), (Sign::Unlocked, 113)], &[100, 111])]
    fn given_window_in_use_when_something_happens_then_being_away_ends_only_after_it_has_begun(
        #[case] signs: &[(Sign, Millis)],
        #[case] expected: &[Millis],
    ) {
        // Given
        let mut presence = Presence::default();
        presence.note(Sign::Input, 100 * MINUTE);

        // When
        let returns = returns(&mut presence, signs);

        // Then
        assert_eq!(returns, expected);
    }

    #[rstest]
    #[case::used_before(Some(5), &[5])]
    #[case::first_time(None, &[])]
    fn given_new_window_when_it_opens_then_the_time_before_counts(
        #[case] last: Option<Millis>,
        #[case] expected: &[Millis],
    ) {
        // Given
        let mut presence = Presence::default();
        presence.resume(last.map(|minute| minute * MINUTE), 7 * MINUTE);

        // When
        let returns = returns(&mut presence, &[(Sign::Front, 7), (Sign::Input, 8)]);

        // Then
        assert_eq!(returns, expected);
    }

    #[rstest]
    #[case::uses_it(&[], 1, true)]
    #[case::left_the_desk(&[], 10, false)]
    #[case::locked(&[(Sign::Locked, 0)], 1, false)]
    #[case::other_window(&[(Sign::Back, 0)], 1, false)]
    fn given_window_when_asking_whether_somebody_sees_it_then_that_is_known(
        #[case] signs: &[(Sign, Millis)],
        #[case] minute: Millis,
        #[case] expected: bool,
    ) {
        // Given
        let mut presence = Presence::default();
        presence.note(Sign::Input, 0);
        returns(&mut presence, signs);

        // When
        let is_there = presence.is_there(minute * MINUTE);

        // Then
        assert_eq!(is_there, expected);
    }

    #[derive(Default)]
    struct Scene {
        workspaces: Vec<Workspace>,
        agents: Vec<Agent>,
        teams: Overview,
        cards: Vec<Card>,
        findings: Vec<Findings>,
        /// None is later than all that happens.
        at: Option<Millis>,
    }

    fn scene() -> Scene {
        let workspaces = ["ws_1", "ws_2", "ws_3"].map(|id| {
            let mut one = json!({
                "id": id, "project": "prj_1", "name": id, "path": format!("/w/{id}"), "branch": id, "head": null,
                "is_main": false, "locked": false, "present": true, "created_by_us": true, "base_ref": null,
                "port_base": null, "pinned": false, "note": "", "created_at": 0,
            });
            serde_json::from_value(one.take()).unwrap()
        });
        Scene { workspaces: workspaces.into(), ..Scene::default() }
    }

    fn agent(id: &str, workspace: &str, activity: Activity, since: Millis) -> Agent {
        let mut status = crate::agent::Status::found(since);
        status.activity = activity;
        let value = json!({
            "id": id, "kind": "claude", "session": format!("ses_{id}"), "workspace": workspace, "cwd": "/w",
            "conversation": null, "pid": null, "status": status, "started_at": 0, "ended_at": null,
        });
        serde_json::from_value(value).unwrap()
    }

    fn card(workspace: &str, ending: &Value, at: Millis) -> Card {
        let value = json!({
            "workspace": workspace, "standing": "fresh", "stage": null,
            "evidence": {
                "workspace": workspace, "session": null, "command": "cargo test", "mark": {"head": "a", "tree": "b"},
                "was_disturbed": false, "ending": ending, "began": at - 1, "took": 1, "swap": null, "tests": [],
            },
        });
        serde_json::from_value(value).unwrap()
    }

    fn findings(pairs: &[(&str, Option<&str>)], blind: &[&str], since: Millis) -> Findings {
        let clashes: Vec<_> = pairs
            .iter()
            .map(|(one, other)| json!({"one": one, "other": other, "conflict": {"files": [], "count": 1}, "since": since}))
            .collect();
        let blind: Vec<_> = blind.iter().map(|one| json!({"workspace": one, "why": "git failed"})).collect();
        let value = json!({
            "project": "prj_1", "base": "refs/heads/main", "looked_at": [], "clashes": clashes, "blind": blind,
        });
        serde_json::from_value(value).unwrap()
    }

    fn pull(state: PullState, review: Option<Review>, checks: Checks) -> PullAnswer {
        let (title, url, base, head) = ("t".into(), "https://x".into(), "main".into(), "a".into());
        PullAnswer::Found(PullRequest {
            number: 7,
            title,
            url,
            state,
            base,
            head,
            checks,
            has_conflicts: false,
            review,
        })
    }

    impl Scene {
        fn now(&self) -> Now<'_> {
            Now {
                at: self.at.unwrap_or(Millis::MAX),
                workspaces: &self.workspaces,
                agents: &self.agents,
                teams: &self.teams,
                cards: &self.cards,
                findings: &self.findings,
            }
        }
    }

    fn told(chronicle: &Chronicle) -> Vec<(String, String)> {
        chronicle.events().iter().map(|event| (event.workspace.to_string(), event.what.text())).collect()
    }

    fn texts(chronicle: &Chronicle) -> Vec<String> {
        told(chronicle).into_iter().map(|(_, text)| text).collect()
    }

    fn done_at(at: Millis) -> Event {
        let subject = Subject::Agent(crate::id::AgentId::new("a"));
        Event { workspace: WorkspaceId::new("ws_1"), subject, what: What::Done(AgentKind::Claude), at }
    }

    fn opened(workspace: &str, until: Millis) -> LookedAt {
        LookedAt::Worktree { workspace: WorkspaceId::new(workspace), until }
    }

    const DONE: Activity = Activity::Done(Outcome::Completed);
    const ASKS: Activity = Activity::NeedsYou(Need::Question);

    #[rstest]
    #[case::works(Activity::Working, &[])]
    #[case::interrupted_by_the_user(Activity::Done(Outcome::Interrupted), &[])]
    #[case::done(DONE, &["Claude Code is done"])]
    #[case::failed(Activity::Done(Outcome::Failed), &["Claude Code has failed"])]
    #[case::asks(ASKS, &["Claude Code asks you something"])]
    #[case::needs_permission(Activity::NeedsYou(Need::Permission), &["Claude Code asks for permission"])]
    fn given_agent_when_following_it_then_only_what_matters_is_told(
        #[case] activity: Activity,
        #[case] expected: &[&str],
    ) {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let scene = Scene { agents: vec![agent("a", "ws_1", activity, 20)], ..scene() };

        // When
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(texts(&chronicle), expected);
    }

    #[test]
    fn given_several_things_when_listing_them_then_what_needs_the_user_comes_first() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let agents = vec![agent("a", "ws_1", DONE, 40), agent("b", "ws_2", ASKS, 20), agent("c", "ws_3", DONE, 60)];
        let cards = vec![card("ws_1", &json!({"failed": 1}), 30), card("ws_2", &json!("cut_off"), 30)];

        // When
        chronicle.follow(&Scene { agents, cards, ..scene() }.now());

        // Then
        let expected = [
            ("ws_2", "Claude Code asks you something"),
            ("ws_1", "The check has failed"),
            ("ws_3", "Claude Code is done"),
            ("ws_1", "Claude Code is done"),
        ];
        assert_eq!(told(&chronicle), expected.map(|(one, other)| (one.to_owned(), other.to_owned())));
        let events = chronicle.events();
        assert_eq!(
            summary(42 * MINUTE, &events, 0).unwrap(),
            "Away for 42 minutes \u{b7} 1 waits for you \u{b7} 1 check failed \u{b7} 2 done"
        );
    }

    #[test]
    fn given_worktree_that_was_looked_at_when_going_on_then_only_the_others_and_what_comes_later_are_told() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let mut scene = Scene { agents: vec![agent("a", "ws_1", DONE, 20), agent("b", "ws_2", DONE, 20)], ..scene() };
        chronicle.follow(&scene.now());

        // When
        chronicle.see(opened("ws_1", 30), Millis::MAX);
        chronicle.follow(&scene.now());
        let after_a_look = told(&chronicle);
        scene.agents[0] = agent("a", "ws_1", ASKS, 40);
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(after_a_look, [("ws_2".to_owned(), "Claude Code is done".to_owned())]);
        assert_eq!(texts(&chronicle), ["Claude Code asks you something", "Claude Code is done"]);
    }

    #[test]
    fn given_agent_that_goes_to_another_worktree_when_following_then_it_is_told_once_and_there() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        chronicle.follow(&Scene { agents: vec![agent("a", "ws_1", DONE, 20)], ..scene() }.now());

        // When
        chronicle.follow(&Scene { agents: vec![agent("a", "ws_2", DONE, 20)], ..scene() }.now());

        // Then
        assert_eq!(told(&chronicle), [("ws_2".to_owned(), "Claude Code is done".to_owned())]);
    }

    #[test]
    fn given_open_worktree_when_an_older_look_comes_later_then_nothing_comes_back() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let scene = Scene { agents: vec![agent("a", "ws_1", DONE, 20)], ..scene() };
        chronicle.see(opened("ws_1", 30), Millis::MAX);

        // When
        chronicle.see(opened("ws_1", 15), Millis::MAX);
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(texts(&chronicle), [""; 0]);
    }

    #[test]
    fn given_news_when_the_user_has_seen_only_what_they_were_told_then_the_rest_stays() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let cards = vec![card("ws_1", &json!("passed"), 25)];
        let mut scene = Scene { agents: vec![agent("a", "ws_1", DONE, 20)], cards, ..scene() };
        chronicle.follow(&scene.now());
        let listed = chronicle.events();
        // Not in their list yet, although it is older than what is there.
        scene.cards.push(card("ws_2", &json!({"failed": 1}), 22));
        chronicle.follow(&scene.now());

        // When
        chronicle.see(LookedAt::These(listed), Millis::MAX);
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(told(&chronicle), [("ws_2".to_owned(), "The check has failed".to_owned())]);
    }

    #[rstest]
    #[case::before_it_was_told(false)]
    #[case::after_it_was_told(true)]
    fn given_result_that_was_seen_when_its_agent_gets_another_worktree_then_it_is_told_no_more(#[case] was_told: bool) {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let mut scene = Scene { agents: vec![agent("a", "ws_1", DONE, 20)], ..scene() };
        let rounds = [scene.now()];
        rounds.iter().take(usize::from(was_told)).for_each(|now| chronicle.follow(now));
        chronicle.see(opened("ws_1", 30), Millis::MAX);
        chronicle.follow(&scene.now());

        // When
        scene.workspaces.remove(0);
        scene.agents[0].workspace = Some(WorkspaceId::new("ws_2"));
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(texts(&chronicle), [""; 0]);
    }

    #[test]
    fn given_worker_that_is_done_when_its_run_is_forgotten_then_it_is_no_news() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let worker = json!({
            "id": "wo_1", "run": "ru_1", "task": "ta_1", "kind": "claude", "session": "ses_a", "workspace": "ws_1",
            "own_terminal": true, "depth": 1, "state": "succeeded", "note": null, "outcome": null, "started_at": 1,
            "ended_at": 20,
        });
        let mut scene = Scene { agents: vec![agent("a", "ws_1", DONE, 20)], ..scene() };
        scene.teams.workers.push(serde_json::from_value(worker).unwrap());
        chronicle.follow(&scene.now());

        // When
        scene.teams.workers.clear();
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(texts(&chronicle), [""; 0]);
    }

    #[test]
    fn given_news_when_somebody_who_has_looked_earlier_tells_later_then_the_newer_stays() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let earlier = Scene { agents: vec![agent("a", "ws_1", DONE, 20)], ..scene() };
        let later = Scene { agents: vec![agent("a", "ws_1", ASKS, 30)], ..scene() };

        // When
        chronicle.follow(&later.now());
        chronicle.put(earlier.now().agents().next().unwrap(), 40);

        // Then
        assert_eq!(texts(&chronicle), ["Claude Code asks you something"]);
    }

    #[test]
    fn given_clock_that_is_set_back_when_an_agent_is_done_again_then_it_is_told_and_what_was_seen_is_not() {
        // Given
        let mut chronicle = Chronicle::begin(500);
        let at = |since: Millis, now: Millis| Scene {
            agents: vec![agent("a", "ws_1", DONE, since)],
            at: Some(now),
            ..scene()
        };
        chronicle.follow(&at(600, 600).now());
        chronicle.see(opened("ws_1", 700), 700);
        chronicle.follow(&at(600, 100).now());
        let seen_before = texts(&chronicle);

        // When
        chronicle.follow(&at(110, 120).now());

        // Then
        assert_eq!((seen_before, texts(&chronicle).len()), (vec![], 1));
    }

    #[rstest]
    #[case::worktree(opened("ws_1", 120))]
    #[case::one_by_one(LookedAt::These(vec![done_at(700)]))]
    fn given_news_from_before_the_clock_was_set_back_when_the_user_looks_at_it_then_it_is_gone(#[case] seen: LookedAt) {
        // Given
        let mut chronicle = Chronicle::begin(50);
        let at = |now: Millis| Scene { agents: vec![agent("a", "ws_1", DONE, 700)], at: Some(now), ..scene() };
        chronicle.follow(&at(700).now());
        let before = chronicle.events();

        // When
        chronicle.see(seen, 120);
        chronicle.follow(&at(121).now());

        // Then
        assert_eq!((before, chronicle.events()), (vec![done_at(700)], vec![]));
    }

    #[test]
    fn given_newer_news_and_a_clock_that_is_set_back_when_the_older_one_is_looked_at_then_the_newer_one_stays() {
        // Given
        let mut chronicle = Chronicle::begin(50);
        let at = |now: Millis| Scene { agents: vec![agent("a", "ws_1", DONE, 200)], at: Some(now), ..scene() };
        chronicle.follow(&at(200).now());

        // When
        chronicle.see(LookedAt::These(vec![done_at(100)]), 150);

        // Then
        assert_eq!(chronicle.events(), [done_at(200)]);
    }

    #[test]
    fn given_news_from_before_the_clock_was_set_back_when_only_those_were_looked_at_then_newer_ones_stay() {
        // Given
        let mut chronicle = Chronicle::begin(50);
        let at = |now, done| Scene { agents: vec![agent("a", "ws_1", DONE, done)], at: Some(now), ..scene() };
        chronicle.follow(&at(700, 700).now());
        chronicle.follow(&at(140, 130).now());

        // When
        chronicle.see(LookedAt::These(vec![done_at(700)]), 140);
        chronicle.follow(&at(141, 130).now());

        // Then
        assert_eq!(chronicle.events(), [done_at(130)]);
    }

    #[test]
    fn given_worktree_opened_before_and_after_the_clock_was_set_back_when_a_result_from_before_comes_late_then_it_is_known()
     {
        // Given
        let mut chronicle = Chronicle::begin(50);
        chronicle.see(opened("ws_1", 700), 700);
        chronicle.see(opened("ws_1", 120), 120);
        let scene = Scene { agents: vec![agent("a", "ws_1", DONE, 115)], at: Some(121), ..scene() };

        // When
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(chronicle.events(), []);
    }

    #[test]
    fn given_worktree_that_was_opened_when_the_clock_is_set_back_and_an_agent_is_done_before_the_next_look_then_it_is_told()
     {
        // Given
        let mut chronicle = Chronicle::begin(50);
        chronicle.see(opened("ws_1", 700), 700);
        let scene = Scene { agents: vec![agent("a", "ws_1", DONE, 110)], at: Some(120), ..scene() };

        // When
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(texts(&chronicle), ["Claude Code is done"]);
    }

    #[rstest]
    #[case::done(DONE, |agent: &mut Agent| agent.ended_at = Some(21), 1)]
    #[case::failed(Activity::Done(Outcome::Failed), |agent: &mut Agent| agent.ended_at = Some(21), 1)]
    #[case::asked(ASKS, |agent: &mut Agent| agent.ended_at = Some(21), 0)]
    #[case::asked_until_the_daemon_ended(ASKS, |agent: &mut Agent| (agent.ended_at, agent.cut_off) = (Some(21), true), 1)]
    #[case::in_a_folder_of_no_worktree(DONE, |agent: &mut Agent| agent.workspace = None, 0)]
    fn given_agent_that_nobody_has_followed_before_it_ended_when_following_then_its_result_is_told(
        #[case] activity: Activity,
        #[case] change: fn(&mut Agent),
        #[case] expected: usize,
    ) {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let mut scene = Scene { agents: vec![agent("a", "ws_1", activity, 20)], ..scene() };
        change(&mut scene.agents[0]);

        // When
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(chronicle.events().len(), expected);
    }

    #[rstest]
    #[case::answered_by_somebody_else(|agent: &mut Agent| agent.status.activity = Activity::Working, 0)]
    #[case::ended(|agent: &mut Agent| agent.ended_at = Some(30), 0)]
    #[case::cut_off_with_the_daemon(|agent: &mut Agent| (agent.ended_at, agent.cut_off) = (Some(30), true), 1)]
    fn given_agent_that_has_asked_when_it_goes_on_then_it_waits_only_as_long_as_nobody_has_answered(
        #[case] change: fn(&mut Agent),
        #[case] expected: usize,
    ) {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let mut scene = Scene { agents: vec![agent("a", "ws_1", ASKS, 20)], ..scene() };
        chronicle.follow(&scene.now());

        // When
        change(&mut scene.agents[0]);
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(chronicle.events().len(), expected);
    }

    #[test]
    fn given_chronicle_when_the_daemon_starts_again_then_the_same_is_told() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let findings = vec![findings(&[("ws_1", Some("ws_2"))], &[], 20)];
        let before = Scene { agents: vec![agent("a", "ws_3", DONE, 20)], findings, ..scene() };
        chronicle.follow(&before.now());
        chronicle.hear(&WorkspaceId::new("ws_2"), "fix", &pull(PullState::Open, None, Checks::None), 30, 30);

        // When
        let mut again: Chronicle = serde_json::from_str(&serde_json::to_string(&chronicle).unwrap()).unwrap();
        // Nothing is known yet about agents and conflicts.
        again.follow(&scene().now());

        // Then
        assert_eq!(again, chronicle);
        assert_eq!(texts(&again), ["New conflict", "Claude Code is done"]);
    }

    #[rstest]
    #[case::still_there(&[("ws_2", Some("ws_1"))], 0)]
    #[case::another_one(&[("ws_1", Some("ws_2")), ("ws_3", None)], 1)]
    fn given_conflict_that_was_seen_when_it_is_found_anew_then_only_another_one_is_news(
        #[case] found: &[(&str, Option<&str>)],
        #[case] expected: usize,
    ) {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let mut scene = Scene { findings: vec![findings(&[("ws_1", Some("ws_2"))], &[], 20)], ..scene() };
        chronicle.follow(&scene.now());
        chronicle.see(LookedAt::These(chronicle.events()), Millis::MAX);

        // When
        scene.findings = vec![findings(found, &[], 50)];
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(chronicle.events().len(), expected);
    }

    #[rstest]
    #[case::solved(&[], 0)]
    #[case::not_known(&["ws_2"], 1)]
    fn given_new_conflict_when_it_is_not_found_any_more_then_it_is_told_until_that_is_certain(
        #[case] blind: &[&str],
        #[case] expected: usize,
    ) {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let mut scene = Scene { findings: vec![findings(&[("ws_1", Some("ws_2"))], &[], 20)], ..scene() };
        chronicle.follow(&scene.now());

        // When
        scene.findings = vec![findings(&[], blind, 50)];
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(chronicle.events().len(), expected);
    }

    #[rstest]
    #[case::merged(&[pull(PullState::Merged, None, Checks::Passed)], &["Pull request merged"])]
    #[case::same(&[pull(PullState::Open, None, Checks::Passed)], &[])]
    #[case::checks_run_again(&[pull(PullState::Open, None, Checks::Pending), pull(PullState::Open, None, Checks::Passed)], &[])]
    #[case::checks_fail(
        &[pull(PullState::Open, None, Checks::Pending), pull(PullState::Open, None, Checks::Failed)],
        &["Checks of the pull request have failed"]
    )]
    #[case::review(&[pull(PullState::Open, Some(Review::Approved), Checks::Passed)], &["Pull request approved"])]
    #[case::gone(&[PullAnswer::None, PullAnswer::None], &["Pull request is no longer open"])]
    #[case::github_was_not_asked(&[PullAnswer::Unpublished, pull(PullState::Open, None, Checks::Passed)], &[])]
    #[case::opened_again(&[PullAnswer::None, pull(PullState::Open, None, Checks::None)], &["Pull request opened"])]
    fn given_pull_request_when_github_answers_again_then_only_a_change_is_told(
        #[case] answers: &[PullAnswer],
        #[case] expected: &[&str],
    ) {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let own = WorkspaceId::new("ws_1");
        chronicle.hear(&own, "fix", &pull(PullState::Open, None, Checks::Passed), 20, 20);

        // When
        answers.iter().for_each(|answer| chronicle.hear(&own, "fix", answer, 30, 30));

        // Then
        assert_eq!(texts(&chronicle), expected);
    }

    #[test]
    fn given_two_questions_at_the_same_time_when_the_older_answer_comes_last_then_it_changes_nothing() {
        // Given
        let (mut chronicle, own) = (Chronicle::begin(0), WorkspaceId::new("ws_1"));
        let [open, merged] = [PullState::Open, PullState::Merged].map(|state| pull(state, None, Checks::None));
        chronicle.hear(&own, "fix", &open, 10, 10);
        chronicle.hear(&own, "fix", &merged, 21, 22);

        // When
        chronicle.hear(&own, "fix", &open, 20, 23);

        // Then
        assert_eq!(texts(&chronicle), ["Pull request merged"]);
        assert_eq!(chronicle.open_pulls(), []);
    }

    #[test]
    fn given_pull_request_when_the_worktree_goes_to_another_branch_and_back_then_only_what_has_changed_is_told() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let own = WorkspaceId::new("ws_1");
        chronicle.hear(&own, "fix", &pull(PullState::Open, None, Checks::None), 20, 20);

        // When
        chronicle.hear(&own, "next", &PullAnswer::Unpublished, 30, 30);
        let on_the_other = (texts(&chronicle), chronicle.open_pulls());
        chronicle.hear(&own, "fix", &pull(PullState::Open, None, Checks::None), 40, 40);
        let back = (texts(&chronicle), chronicle.open_pulls());
        chronicle.hear(&own, "next", &PullAnswer::None, 50, 50);
        chronicle.hear(&own, "fix", &pull(PullState::Merged, None, Checks::None), 60, 60);

        // Then
        assert_eq!(on_the_other, (vec![], vec![]));
        assert_eq!(back, (vec![], vec![own]));
        assert_eq!(texts(&chronicle), ["Pull request merged"]);
    }

    #[test]
    fn given_worktree_that_is_gone_when_following_then_nothing_is_told_about_it() {
        // Given
        let mut chronicle = Chronicle::begin(10);
        let mut scene = Scene { agents: vec![agent("a", "ws_1", DONE, 20)], ..scene() };
        chronicle.follow(&scene.now());

        // When
        scene.workspaces.remove(0);
        chronicle.follow(&scene.now());

        // Then
        assert_eq!(texts(&chronicle), [""; 0]);
    }

    #[rstest]
    #[case::moment(30_000, "less than a minute")]
    #[case::one(MINUTE, "1 minute")]
    #[case::long(99 * MINUTE, "99 minutes")]
    #[case::hours(150 * MINUTE, "2 hours")]
    #[case::days(49 * 60 * MINUTE, "2 days")]
    fn given_time_when_writing_it_then_it_is_short(#[case] time: Millis, #[case] expected: &str) {
        // Given
        let events: [Event; 0] = [];

        // When
        let (written, nothing) = (time_away(time), summary(time, &events, 0));

        // Then
        assert_eq!((written.as_str(), nothing), (expected, None));
    }
}
