//! What the worktrees in the sidebar have come to: how much they changed, and what became of their pull requests.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, Context, Entity, Global, Hsla, Subscription, Task};
use kw_app::api::{Look, Reply, Request};
use kw_app::ports::PullError;
use kw_core::agent::Activity;
use kw_core::forge::Forge;
use kw_core::id::WorkspaceId;
use kw_core::project::{Millis, Project, ProjectKind, Workspace};
use kw_core::pull_request::{Checks, PullAnswer, PullRequest, PullState, Review};
use kw_core::source_control::{Digest, short_ref};

use crate::store::{Connection, Store, now};
use crate::theme::Palette;
use crate::trees::pause;

/// Between two worktrees nobody has asked about yet.
/// While no worktree can be read, something may still happen that is worth a look.
const LOOK_AGAIN: Duration = Duration::from_secs(5);
const FIRST_PAUSE: Duration = Duration::from_millis(100);
/// GitHub is asked for one pull request at a time, with a rest after each.
const GAP: Duration = Duration::from_secs(10);
const FIRST_GAP: Duration = Duration::from_secs(2);
/// Nothing was sent to GitHub.
const LOCAL_GAP: Duration = Duration::from_millis(200);
const SELECTED: Duration = Duration::from_secs(60);
const OTHERS: Duration = Duration::from_secs(120);
/// For those that rarely change, and the longest rest after failures.
const RARELY: Duration = Duration::from_secs(15 * 60);

type PullEvents = (Vec<kw_core::absence::Event>, u64);
type PullReply = (PullAnswer, Option<u64>, Option<PullEvents>);

struct Pull {
    /// None when it could not be read yet.
    answer: Option<PullAnswer>,
    asked: Instant,
    /// Why GitHub did not answer about it the last time.
    refused: Option<String>,
}

/// A worktree whose numbers could not be read.
struct Unread {
    times: u32,
    /// Nobody looks at it by himself before.
    until: Instant,
}

enum Next {
    Ask(WorkspaceId),
    Wait(Duration),
    /// Nobody is there to ask about.
    End,
}

pub struct Outcomes {
    store: Entity<Store>,
    digests: HashMap<WorkspaceId, Digest>,
    unread: HashMap<WorkspaceId, Unread>,
    /// These are looked at before the others.
    soon: VecDeque<WorkspaceId>,
    /// The one that was looked at last.
    last: Option<WorkspaceId>,
    /// Commit, and how many agents work. Something may have changed when these have.
    marks: HashMap<WorkspaceId, (Option<String>, usize)>,
    pulls: HashMap<WorkspaceId, Pull>,
    /// Why GitHub could not be asked the last time, and how often in a row that was.
    trouble: Option<String>,
    fails: u32,
    /// Nobody is asked before.
    rests_until: Option<Instant>,
    /// The user waits for this one.
    urgent: Option<WorkspaceId>,
    selected: Option<WorkspaceId>,
    /// There are some that only a user who was away wants to know of.
    has_unheard: bool,
    /// When the user came back the last time, and which of those were asked about since then.
    back: Option<Millis>,
    asked_since: HashSet<WorkspaceId>,
    /// Those with an open pull request at that time. A late answer from before may say that it is not open any more.
    awaited: Vec<WorkspaceId>,
    is_window_active: bool,
    is_live: bool,
    looking: Option<Task<()>>,
    asking: Option<Task<()>>,
    /// The daemon has been asked and has not answered yet. That is waited for whatever happens, or it would be asked twice.
    is_looking: bool,
    is_asking: bool,
    _store: Subscription,
}

fn is_over(pull: &PullRequest) -> bool {
    !pull.is_open()
}

/// How long an answer is good enough.
fn keeps(answer: Option<&PullAnswer>, is_selected: bool) -> Duration {
    match answer {
        _ if is_selected => SELECTED,
        Some(PullAnswer::Found(pull)) if is_over(pull) => RARELY,
        Some(PullAnswer::None | PullAnswer::Elsewhere) => RARELY,
        _ => OTHERS,
    }
}

fn rest_after(fails: u32) -> Duration {
    (SELECTED * 2_u32.saturating_pow(fails.saturating_sub(1).min(8))).min(RARELY)
}

impl Outcomes {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&store, |outcomes, _, cx| outcomes.follow(cx));
        Self {
            store,
            digests: HashMap::new(),
            unread: HashMap::new(),
            soon: VecDeque::new(),
            last: None,
            marks: HashMap::new(),
            pulls: HashMap::new(),
            trouble: None,
            fails: 0,
            rests_until: None,
            urgent: None,
            selected: None,
            has_unheard: false,
            back: None,
            asked_since: HashSet::new(),
            awaited: Vec::new(),
            is_window_active: true,
            is_live: false,
            looking: None,
            asking: None,
            is_looking: false,
            is_asking: false,
            _store: subscription,
        }
    }

    pub fn digest(&self, workspace: &WorkspaceId) -> Option<&Digest> {
        self.digests.get(workspace)
    }

    pub fn pull(&self, workspace: &WorkspaceId) -> Option<&PullAnswer> {
        self.pulls.get(workspace)?.answer.as_ref()
    }

    /// Why nobody knows about pull requests.
    pub fn trouble(&self) -> Option<&str> {
        self.trouble.as_deref()
    }

    /// Why nobody knows about this one. What was wrong with another one may have nothing to do with it.
    pub fn trouble_with(&self, workspace: &WorkspaceId) -> Option<String> {
        if let Some(pull) = self.pulls.get(workspace) {
            if let Some(why) = &pull.refused {
                return Some(why.clone());
            }
            if pull.answer.is_some() && self.asked_since.contains(workspace) {
                return None;
            }
        }
        Some(t!("not asked yet, because another question failed: {why}", why = self.trouble()?))
    }

    pub fn set_active(&mut self, is_window_active: bool, cx: &mut Context<Self>) {
        if self.is_window_active != is_window_active {
            self.is_window_active = is_window_active;
            self.soon.extend(self.selected.clone());
            self.look_on(cx);
            self.ask_on(cx);
        }
    }

    /// Something was done with this one, so that what is known about it is old.
    pub fn renew(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        self.soon.push_front(workspace.clone());
        self.urgent = Some(workspace.clone());
        self.look_on(cx);
        self.ask_on(cx);
    }

    /// Those in the sidebar that somebody can see.
    fn shown(&self, cx: &Context<Self>) -> Vec<(Workspace, Project)> {
        let store = self.store.read(cx);
        let shelves = store.shelves().into_iter().filter(|shelf| shelf.is_open);
        let projects = shelves.flat_map(|shelf| shelf.projects);
        let is_open =
            |project: &&Project| project.kind == ProjectKind::Git && !store.ui.collapsed.contains(&project.id);
        let own = |project: &'_ Project| {
            let own = store.workspaces_of(&project.id).filter(|workspace| workspace.present);
            own.map(|workspace| (workspace.clone(), project.clone())).collect::<Vec<_>>()
        };
        projects.filter(is_open).flat_map(own).collect()
    }

    /// Also those of which the daemon has heard, but with an answer from before the user came back.
    pub(crate) fn pulls_to_hear_of(&self, store: &Store) -> Vec<WorkspaceId> {
        let open = &store.state.news.open_pulls;
        open.iter().chain(self.awaited.iter().filter(|id| !open.contains(id))).cloned().collect()
    }

    /// Those with a pull request about which nobody knows yet what has happened while the user was away.
    fn unheard(&self, shown: &[(Workspace, Project)], cx: &Context<Self>) -> Vec<(Workspace, Project)> {
        let store = self.store.read(cx);
        let pulls = self.pulls_to_hear_of(store);
        let unheard = store.attendance.unheard(&pulls).into_iter();
        let hidden = unheard.filter(|id| !shown.iter().any(|(workspace, _)| workspace.id == **id));
        let whole = |id: &WorkspaceId| {
            let workspace = store.state.workspaces.iter().find(|workspace| workspace.id == *id && workspace.present)?;
            let project = store.state.projects.iter().find(|project| project.id == workspace.project)?;
            Some((workspace.clone(), project.clone()))
        };
        hidden.filter_map(whole).collect()
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown(cx);
        let store = self.store.read(cx);
        let (is_live, selected) = (store.connection == Connection::Live, store.ui.selected.clone());
        let mark = |workspace: &Workspace| {
            let at_work = store
                .agents_in(&workspace.id)
                .filter(|agent| matches!(agent.status.activity, Activity::Working | Activity::Background));
            (workspace.head.clone(), at_work.count())
        };
        let marks: HashMap<_, _> = shown.iter().map(|(workspace, _)| (workspace.id.clone(), mark(workspace))).collect();
        let is_gone = |id: &WorkspaceId| !store.state.workspaces.iter().any(|workspace| workspace.id == *id);
        self.digests.retain(|id, _| !is_gone(id));
        self.pulls.retain(|id, _| !is_gone(id));
        self.unread.retain(|id, _| !is_gone(id));
        self.awaited.retain(|id| !is_gone(id));
        for (id, mark) in &marks {
            if self.marks.get(id).is_some_and(|before| before != mark) && !self.soon.contains(id) {
                self.soon.push_back(id.clone());
            }
        }
        let is_new = marks.keys().any(|id| !self.marks.contains_key(id));
        self.marks = marks;
        let has_changed = is_new || self.is_live != is_live;
        if is_live && !self.is_live {
            // Nothing that failed before says anything about the daemon that is there now.
            self.unread.clear();
            (self.fails, self.trouble, self.rests_until) = (0, None, None);
            self.pulls.values_mut().for_each(|pull| pull.refused = None);
        }
        let has_unheard = !self.unheard(&shown, cx).is_empty();
        let back = self.store.read(cx).attendance.back();
        let is_return = back.is_some() && back != self.back;
        if is_return {
            self.asked_since.clear();
            self.awaited.clone_from(&self.store.read(cx).state.news.open_pulls);
            if self.fails > 0 {
                // The network may be back as well. The next failure is a first one again.
                (self.fails, self.rests_until) = (0, None);
            }
        }
        self.back = back;
        let is_other = self.selected != selected || is_return || (has_unheard && !self.has_unheard);
        self.has_unheard = has_unheard;
        (self.is_live, self.selected) = (is_live, selected);
        if has_changed {
            self.look_on(cx);
        }
        if has_changed || is_other {
            self.ask_on(cx);
        }
    }

    fn is_at_work(&self) -> bool {
        self.is_live && self.is_window_active
    }

    /// Looks at worktrees from now on, without the pause that is under way.
    fn look_on(&mut self, cx: &mut Context<Self>) {
        if self.is_looking {
            return;
        }
        self.looking = Some(cx.spawn(async move |outcomes, cx| {
            loop {
                let Ok(next) = outcomes.update(cx, |outcomes, cx| outcomes.next_look(cx)) else { return };
                let workspace = match next {
                    Next::Ask(workspace) => workspace,
                    Next::Wait(time) => {
                        cx.background_executor().timer(time).await;
                        continue;
                    }
                    Next::End => return,
                };
                let started = Instant::now();
                let request = Request::Look { workspace: workspace.clone(), look: Look::Digest };
                let Ok(reply) = outcomes.update(cx, |outcomes, cx| {
                    outcomes.is_looking = true;
                    outcomes.store.read(cx).request(request, cx)
                }) else {
                    return;
                };
                let reply = reply.await;
                let took = started.elapsed();
                let Ok(rest) = outcomes.update(cx, |outcomes, cx| {
                    outcomes.is_looking = false;
                    outcomes.keep(workspace, reply.ok(), cx);
                    let is_known =
                        |id: &WorkspaceId| outcomes.digests.contains_key(id) || outcomes.unread.contains_key(id);
                    if outcomes.marks.keys().all(is_known) { pause(took, true) } else { took.max(FIRST_PAUSE) }
                }) else {
                    return;
                };
                cx.background_executor().timer(rest).await;
            }
        }));
    }

    /// What cannot be read now is shown as it was. The changes panel says why.
    fn keep(&mut self, workspace: WorkspaceId, reply: Option<Reply>, cx: &mut Context<Self>) {
        self.last = Some(workspace.clone());
        let Some(Reply::Digest(digest)) = reply else {
            let times = self.unread.get(&workspace).map_or(1, |unread| unread.times.saturating_add(1));
            let until = cx.background_executor().now() + rest_after(times);
            self.unread.insert(workspace, Unread { times, until });
            return;
        };
        self.unread.remove(&workspace);
        if self.digests.get(&workspace) != Some(&digest) {
            self.digests.insert(workspace, digest);
            cx.notify();
        }
    }

    /// Asks GitHub from now on, without the pause that is under way. The rests of GitHub stay.
    fn ask_on(&mut self, cx: &mut Context<Self>) {
        if self.is_asking {
            return;
        }
        self.asking = Some(cx.spawn(async move |outcomes, cx| {
            loop {
                let Ok(next) = outcomes.update(cx, |outcomes, cx| outcomes.next_question(cx)) else { return };
                let workspace = match next {
                    Next::Ask(workspace) => workspace,
                    Next::Wait(time) => {
                        cx.background_executor().timer(time).await;
                        continue;
                    }
                    Next::End => return,
                };
                let request = Request::Look { workspace: workspace.clone(), look: Look::PullRequest };
                let Ok((reply, back, epoch)) = outcomes.update(cx, |outcomes, cx| {
                    outcomes.is_asking = true;
                    let store = outcomes.store.read(cx);
                    (store.request(request, cx), outcomes.back, store.connection_epoch)
                }) else {
                    return;
                };
                let answer = match reply.await {
                    Ok(Reply::PullRequest(answer)) => {
                        let fresh =
                            outcomes.update(cx, |outcomes, cx| outcomes.store.read(cx).request(Request::State, cx));
                        let fresh = match fresh {
                            Ok(request) => match request.await {
                                Ok(Reply::State(state)) => Some((state.news.events.clone(), state.revision)),
                                _ => None,
                            },
                            Err(_) => None,
                        };
                        Ok((answer, None, fresh))
                    }
                    Ok(Reply::PullRequestAt { answer, revision }) => Ok((answer, Some(revision), None)),
                    Ok(_) => Err(t!("the daemon gave an unexpected answer").to_owned()),
                    Err(failure) => Err(failure.message),
                };
                let is_heard = outcomes.update(cx, |outcomes, cx| {
                    outcomes.is_asking = false;
                    outcomes.receive(workspace, answer, back, epoch, cx);
                });
                if is_heard.is_err() {
                    return;
                }
            }
        }));
    }

    fn next_look(&mut self, cx: &Context<Self>) -> Next {
        if !self.is_at_work() {
            return Next::End;
        }
        let shown: Vec<_> = self.shown(cx).into_iter().map(|(workspace, _)| workspace.id).collect();
        while let Some(next) = self.soon.pop_front() {
            if shown.contains(&next) {
                return Next::Ask(next);
            }
        }
        let now = cx.background_executor().now();
        let wait = |id: &WorkspaceId| {
            self.unread.get(id).map_or(Duration::ZERO, |unread| unread.until.saturating_duration_since(now))
        };
        let is_due = |id: &&WorkspaceId| wait(id).is_zero();
        let unknown = shown.iter().filter(is_due).find(|id| !self.digests.contains_key(*id));
        let after = shown.iter().position(|id| self.last.as_ref() == Some(id)).map_or(0, |at| at + 1);
        let next = unknown.or_else(|| shown.iter().skip(after).chain(&shown).find(is_due));
        match next {
            Some(next) => Next::Ask(next.clone()),
            None => shown.iter().map(wait).min().map_or(Next::End, |wait| Next::Wait(wait.min(LOOK_AGAIN))),
        }
    }

    fn next_question(&mut self, cx: &Context<Self>) -> Next {
        if !self.is_at_work() {
            return Next::End;
        }
        let now = cx.background_executor().now();
        let shown = self.shown(cx);
        // Also those that nobody can see, as long as the user is told what has become of them.
        let hidden = self.unheard(&shown, cx);
        let mut own: Vec<WorkspaceId> = shown
            .iter()
            .chain(&hidden)
            .filter(|(workspace, project)| {
                workspace.branch.is_some() && project.forge.as_ref().is_some_and(Forge::is_github)
            })
            .map(|(workspace, _)| workspace.id.clone())
            .collect();
        // Saved unknown pull requests are asked at the usual rests even when their project is folded.
        for id in self.store.read(cx).attendance.put_off_unknown() {
            if own.contains(id) {
                continue;
            }
            let works_in_github = self.store.read(cx).state.workspaces.iter().any(|workspace| {
                workspace.id == *id
                    && workspace.present
                    && workspace.branch.is_some()
                    && self.store.read(cx).state.projects.iter().any(|project| {
                        project.id == workspace.project && project.forge.as_ref().is_some_and(Forge::is_github)
                    })
            });
            if works_in_github {
                own.push(id.clone());
            }
        }
        if let Some(urgent) = self.urgent.take().filter(|urgent| own.contains(urgent)) {
            return Next::Ask(urgent);
        }
        let rest = self.rests_until.map_or(Duration::ZERO, |until| until.saturating_duration_since(now));
        if !rest.is_zero() {
            return Next::Wait(rest);
        }
        let store = self.store.read(cx);
        let pulls = self.pulls_to_hear_of(store);
        let unheard = store.attendance.unheard(&pulls);
        // An answer from before the user went away does not say what has happened meanwhile.
        let is_awaited = |id: &WorkspaceId| unheard.contains(&id) && !self.asked_since.contains(id);
        let wait = |id: &WorkspaceId| {
            let Some(pull) = self.pulls.get(id).filter(|_| !is_awaited(id)) else { return Duration::ZERO };
            let is_selected = self.selected.as_ref() == Some(id);
            keeps(pull.answer.as_ref(), is_selected).saturating_sub(now.saturating_duration_since(pull.asked))
        };
        // When several are due, first those that the user is told about, and then the one they look at.
        let next = own
            .iter()
            .map(|id| (wait(id), (!is_awaited(id), self.selected.as_ref() != Some(id)), id))
            .min_by_key(|(wait, turn, _)| (*wait, *turn));
        match next {
            Some((Duration::ZERO, _, id)) => Next::Ask(id.clone()),
            Some((wait, ..)) => Next::Wait(wait),
            None => Next::End,
        }
    }

    /// `back` is the return after which it was asked.
    fn receive(
        &mut self,
        workspace: WorkspaceId,
        answer: Result<PullReply, String>,
        back: Option<Millis>,
        epoch: u64,
        cx: &mut Context<Self>,
    ) {
        // An answer from a daemon that is already gone says nothing about the one that is there now.
        if self.store.read(cx).connection_epoch != epoch {
            return;
        }
        // Somebody who does not want to be told is still there.
        let is_since = self.store.read(cx).attendance.back().is_none_or(|now| Some(now) == back);
        let asked = cx.background_executor().now();
        let before = (self.pull(&workspace).cloned(), self.trouble.clone());
        let is_first = !self.pulls.contains_key(&workspace);
        // While GitHub takes no more questions, nobody has asked it.
        let is_limited = answer.as_ref().is_err_and(|why| *why == PullError::RateLimited.to_string());
        if is_since && !is_limited {
            self.asked_since.insert(workspace.clone());
        }
        let known = self.pulls.entry(workspace.clone()).or_insert(Pull { answer: None, asked, refused: None });
        known.asked = asked;
        let had = std::mem::replace(&mut known.refused, answer.as_ref().err().cloned());
        let has_changed = had != known.refused;
        let rest = match answer {
            Ok((answer, revision, fresh)) => {
                if is_since {
                    let events = self.store.read(cx).state.news.events.clone();
                    self.store.update(cx, |store, cx| {
                        let seen = store.state.revision;
                        let (mut changed, resolve) = match (revision, fresh) {
                            (Some(revision), _) => {
                                (store.attendance.hear_pull(&workspace, Some(revision), now()), Some((events, seen)))
                            }
                            // An old daemon does not give a revision, so ask for a state built after its answer.
                            (None, Some((fresh_events, fresh_revision))) => (
                                store.attendance.hear_pull(&workspace, Some(fresh_revision), now()),
                                Some((fresh_events, fresh_revision)),
                            ),
                            (None, None) => (store.attendance.hear_pull(&workspace, None, now()), None),
                        };
                        if let Some((events, revision)) = resolve {
                            let agents = &store.state.agents;
                            let decisions = &store.state.teams.decisions;
                            changed |=
                                store.attendance.resolve_answered_pulls_with(&events, revision, agents, decisions);
                        }
                        if changed {
                            store.save(cx);
                        }
                    });
                }
                let was_asked = matches!(answer, PullAnswer::None | PullAnswer::Found(_));
                known.answer = Some(answer);
                if was_asked {
                    (self.fails, self.trouble) = (0, None);
                }
                match (was_asked, is_first) {
                    (false, _) => LOCAL_GAP,
                    (true, true) => FIRST_GAP,
                    (true, false) => GAP,
                }
            }
            // The network may be back since then, as the user is.
            Err(_) if !is_since => FIRST_GAP,
            Err(why) => {
                self.fails += 1;
                self.trouble = Some(why);
                let is_unheard = {
                    let store = self.store.read(cx);
                    let pulls = self.pulls_to_hear_of(store);
                    store.attendance.unheard(&pulls).iter().any(|id| **id == workspace)
                };
                if is_unheard {
                    self.store.update(cx, |store, cx| {
                        if store.attendance.keep_walk_unknown(&workspace) {
                            store.save(cx);
                        }
                    });
                }
                rest_after(self.fails)
            }
        };
        self.rests_until = Some(asked + rest);
        if has_changed || before != (self.pull(&workspace).cloned(), self.trouble.clone()) {
            cx.notify();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Added,
    Removed,
    Danger,
}

pub fn tone_of(tone: Tone, palette: &Palette) -> Hsla {
    match tone {
        Tone::Plain => palette.dim,
        Tone::Added => palette.added,
        Tone::Removed => palette.removed,
        Tone::Danger => palette.danger,
    }
}

/// Where the link of a pull request is opened. Without one, the browser of the system is asked.
pub struct Opener(pub Arc<dyn Fn(&str) + Send + Sync>);

impl Global for Opener {}

/// Shows it in the browser. The address comes from another program, which could name anything.
pub fn open_pull(url: &str, cx: &App) {
    if url.starts_with("https://") {
        match cx.try_global::<Opener>() {
            Some(opener) => (opener.0)(url),
            None => cx.open_url(url),
        }
    }
}

/// A part of the small line below a worktree.
pub type Part = (String, Tone);

fn short(count: u32) -> String {
    if count < 10_000 { count.to_string() } else { format!("{}k", count / 1000) }
}

fn some(count: u32, text: impl FnOnce(u32) -> String) -> Option<String> {
    (count > 0).then(|| text(count))
}

/// Commits that nobody but this computer has.
fn unpushed(digest: &Digest) -> u32 {
    match digest.upstream {
        Some(_) => digest.ahead,
        None => digest.distance.as_ref().map_or(0, |distance| distance.ahead),
    }
}

/// Empty when there is nothing to say.
pub fn parts(digest: &Digest) -> Vec<Part> {
    let lines = digest.distance.as_ref().map(|distance| distance.lines).unwrap_or_default();
    let line = |count: u32, sign: &str, tone| (count > 0).then(|| (format!("{sign}{}", short(count)), tone));
    let state = match (digest.conflicts, digest.operation) {
        (0, Some(operation)) => Some((operation.label().to_owned(), Tone::Danger)),
        (0, None) => {
            (digest.uncommitted > 0).then(|| (t!("{count} uncommitted", count = digest.uncommitted), Tone::Plain))
        }
        (conflicts, _) => some(conflicts, |count| tn!(count, "{count} conflict", "{count} conflicts"))
            .map(|text| (text, Tone::Danger)),
    };
    let parts = [
        line(lines.added, "+", Tone::Added),
        line(lines.removed, "\u{2212}", Tone::Removed),
        state,
        line(unpushed(digest), "\u{2191}", Tone::Plain),
        line(digest.behind, "\u{2193}", Tone::Plain),
    ];
    parts.into_iter().flatten().collect()
}

/// Number of a pull request, and what became of it.
pub fn pull_part(pull: &PullRequest) -> Part {
    let number = pull.number;
    match (pull.state, pull.checks) {
        (PullState::Merged, _) => (t!("#{number} merged", number = number), Tone::Plain),
        (PullState::Closed, _) => (t!("#{number} closed", number = number), Tone::Plain),
        _ if pull.has_conflicts => (t!("#{number} conflicts", number = number), Tone::Danger),
        (_, Checks::Failed) => (format!("#{number} \u{2717}"), Tone::Danger),
        (_, Checks::Passed) => (format!("#{number} \u{2713}"), Tone::Added),
        (_, Checks::Pending) => (format!("#{number} \u{2026}"), Tone::Plain),
        (_, Checks::None | Checks::Cancelled | Checks::Neutral) => (format!("#{number}"), Tone::Plain),
    }
}

/// The same in words.
pub fn describe(digest: Option<&Digest>, pull: Option<&PullRequest>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(digest) = digest {
        if let Some(distance) = &digest.distance {
            let base = short_ref(&distance.base);
            if distance.lines.added + distance.lines.removed > 0 {
                let lines_changed = distance.lines;
                lines.push(t!(
                    "{added} lines added, {removed} removed since {base}",
                    added = lines_changed.added,
                    removed = lines_changed.removed,
                    base = base
                ));
            }
            lines.extend(some(distance.behind, |count| {
                tn!(count, "{count} new commit in {base}", "{count} new commits in {base}", base = base)
            }));
        }
        lines.extend(some(digest.uncommitted, |count| {
            tn!(count, "{count} file not committed", "{count} files not committed")
        }));
        lines.extend(some(digest.conflicts, |count| {
            tn!(count, "{count} file with conflicts", "{count} files with conflicts")
        }));
        lines.extend(digest.operation.map(|operation| t!("{operation} in progress", operation = operation.label())));
        lines.extend(some(unpushed(digest), |count| {
            tn!(count, "{count} commit not pushed", "{count} commits not pushed")
        }));
        lines.extend(some(digest.behind, |count| tn!(count, "{count} commit to pull", "{count} commits to pull")));
    }
    if let Some(pull) = pull {
        let state = match pull.state {
            PullState::Open => t!("open|pull request"),
            PullState::Draft => t!("a draft"),
            PullState::Merged => t!("merged|pull request"),
            PullState::Closed => t!("closed|pull request"),
        };
        lines.push(t!(
            "Pull request #{number} is {state}: {title}",
            number = pull.number,
            state = state,
            title = pull.title
        ));
        if pull.is_open() {
            let checks = match pull.checks {
                Checks::None => None,
                Checks::Failed => Some(t!("Its checks have failed")),
                Checks::Cancelled => Some(t!("Its checks were cancelled")),
                Checks::Pending => Some(t!("Its checks run")),
                Checks::Passed => Some(t!("Its checks have passed")),
                Checks::Neutral => Some(t!("Its checks have ended")),
            };
            let review = pull.review.map(|review| match review {
                Review::Approved => t!("It is approved"),
                Review::ChangesRequested => t!("A reviewer asks for changes"),
                Review::Required => t!("It waits for a review"),
            });
            let conflicts = pull.has_conflicts.then_some(t!("It has conflicts with its base"));
            lines.extend([checks, review, conflicts].into_iter().flatten().map(str::to_owned));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use kw_core::source_control::{Distance, LineCount, Operation};
    use rstest::rstest;

    use super::*;

    fn digest(more: impl FnOnce(&mut Digest)) -> Digest {
        let distance = Distance { base: "refs/remotes/origin/main".into(), ..Distance::default() };
        let mut digest = Digest { distance: Some(distance), ..Digest::default() };
        more(&mut digest);
        digest
    }

    fn pull(state: PullState, checks: Checks) -> PullRequest {
        let (title, url) = ("Fix it".into(), "https://github.com/acme/shop/pull/7".into());
        let (base, head) = ("main".into(), "c1".into());
        PullRequest { number: 7, title, url, state, base, head, checks, has_conflicts: false, review: None }
    }

    #[rstest]
    #[case::nothing(digest(|_| {}), "")]
    #[case::work(digest(|it| {
        it.distance.as_mut().unwrap().lines = LineCount { added: 12_345, removed: 30 };
        it.uncommitted = 3;
    }), "+12k \u{2212}30 3 uncommitted")]
    #[case::conflicts_before_everything_else(digest(|it| {
        (it.uncommitted, it.conflicts, it.operation) = (3, 1, Some(Operation::Merge));
    }), "1 conflict")]
    #[case::operation(digest(|it| (it.uncommitted, it.operation) = (3, Some(Operation::Rebase))), "rebase")]
    #[case::pushed(digest(|it| {
        it.distance.as_mut().unwrap().ahead = 9;
        (it.upstream, it.ahead, it.behind) = (Some("origin/fix".into()), 2, 1);
    }), "\u{2191}2 \u{2193}1")]
    #[case::never_pushed(digest(|it| it.distance.as_mut().unwrap().ahead = 9), "\u{2191}9")]
    fn given_digest_when_writing_it_small_then_only_what_matters_is_there(
        #[case] digest: Digest,
        #[case] expected: &str,
    ) {
        // Given
        let digest = &digest;

        // When
        let parts = parts(digest);

        // Then
        let texts: Vec<_> = parts.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(texts.join(" "), expected);
    }

    #[rstest]
    #[case::failed(pull(PullState::Open, Checks::Failed), "#7 \u{2717}", Tone::Danger)]
    #[case::passed(pull(PullState::Draft, Checks::Passed), "#7 \u{2713}", Tone::Added)]
    #[case::merged_after_a_failure(pull(PullState::Merged, Checks::Failed), "#7 merged", Tone::Plain)]
    #[case::conflicts(PullRequest { has_conflicts: true, ..pull(PullState::Open, Checks::Passed) }, "#7 conflicts", Tone::Danger)]
    fn given_pull_request_when_writing_it_small_then_the_worst_is_told(
        #[case] pull: PullRequest,
        #[case] text: &str,
        #[case] tone: Tone,
    ) {
        // Given
        let pull = &pull;

        // When
        let part = pull_part(pull);

        // Then
        assert_eq!(part, (text.to_owned(), tone));
    }

    #[rstest]
    #[case::selected(None, true, 60)]
    #[case::open(Some(PullAnswer::Found(pull(PullState::Open, Checks::Pending))), false, 120)]
    #[case::merged(Some(PullAnswer::Found(pull(PullState::Merged, Checks::None))), false, 900)]
    #[case::without_one(Some(PullAnswer::None), false, 900)]
    fn given_answer_of_github_when_asking_again_then_it_takes_as_long_as_it_may(
        #[case] answer: Option<PullAnswer>,
        #[case] is_selected: bool,
        #[case] seconds: u64,
    ) {
        // Given
        let answer = answer.as_ref();

        // When
        let time = keeps(answer, is_selected);

        // Then
        assert_eq!(time, Duration::from_secs(seconds));
    }

    #[test]
    fn given_failures_in_a_row_when_resting_then_the_rests_grow_up_to_a_limit() {
        // Given
        let fails = [1, 2, 3, 40];

        // When
        let rests = fails.map(rest_after);

        // Then
        assert_eq!(rests.map(|rest| rest.as_secs()), [60, 120, 240, 900]);
    }
}
