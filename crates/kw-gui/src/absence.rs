//! What has happened while the user was away: the card, the line above the terminals, the list, and the count in the
//! sidebar.

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Context, DispatchPhase, InteractiveElement, IntoElement,
    MouseDownEvent, ParentElement, Pixels, ScrollEvent, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, canvas, div, ease_out_quint, px, relative,
};
use kw_app::api::{Look, Reply, Request};
use kw_core::absence::{Event, Group, LookedAt, Sign, Subject, What, summary, time_away};
use kw_core::agent::{Activity, Need, Outcome};
use kw_core::attendance::{Entry, Going, Stage};
use kw_core::evidence::Ending;
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, WorkspaceId};
use kw_core::layout::Content;
use kw_core::path::one_line;
use kw_core::project::{Millis, ProjectKind};
use kw_core::source_control::Scope;

use crate::dialogs::Modal;
use crate::news::place;
use crate::shell::Shell;
use crate::store::{Store, now};
use crate::theme::{self, Palette, dp};

/// How exact the time of the last input is after a crash.
const EXACT: Millis = 60_000;
/// How many entries the card names. The others are counted.
const ON_CARD: usize = 3;

/// A line of the list. The list changes by itself while the user reads it.
type RowId = (Option<WorkspaceId>, Option<(Subject, What, Millis)>);

/// For tests: groups with their title, and each entry with task, what happened, and button.
pub type NewsGrouped = Vec<(String, Vec<(String, String, String)>)>;

#[derive(Default)]
pub(crate) struct NewsList {
    chosen: Option<RowId>,
    scroll: ScrollHandle,
}

#[derive(Clone)]
enum Row {
    Event(Event),
    /// Nobody knows what has become of the pull request of this worktree.
    Unknown(WorkspaceId),
}

impl Row {
    fn id(&self) -> RowId {
        match self {
            Self::Event(event) => {
                let workspace = match event.subject {
                    Subject::Agent(_) | Subject::Decision(_) => None,
                    _ => Some(event.workspace.clone()),
                };
                (workspace, Some((event.subject.clone(), event.what, event.at)))
            }
            Self::Unknown(workspace) => (Some(workspace.clone()), None),
        }
    }

    fn workspace(&self) -> &WorkspaceId {
        match self {
            Self::Event(event) => &event.workspace,
            Self::Unknown(workspace) => workspace,
        }
    }

    fn entry(&self) -> Entry {
        match self {
            Self::Event(event) => Entry::Event(event.clone()),
            Self::Unknown(workspace) => Entry::Unknown(workspace.clone()),
        }
    }

    fn from_entry(entry: &Entry) -> Self {
        match entry {
            Entry::Event(event) => Self::Event(event.clone()),
            Entry::Unknown(workspace) => Self::Unknown(workspace.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum NewsGroup {
    Answer,
    Look,
    Done,
}

impl NewsGroup {
    fn of(group: Group) -> Self {
        match group {
            Group::Waits => Self::Answer,
            Group::Failed | Group::CheckFailed | Group::Conflict | Group::Pull => Self::Look,
            Group::CheckPassed | Group::Done => Self::Done,
        }
    }

    fn of_row(row: &Row) -> Self {
        match row {
            Row::Event(event) => Self::of(event.what.group()),
            Row::Unknown(_) => Self::Look,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Answer => t!("Needs an answer"),
            Self::Look => t!("Needs a look"),
            Self::Done => t!("Done"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NewsAction {
    Answer,
    Output,
    MergeOrder,
    Review(Scope),
    /// Checks the changes first, because the cached view can be stale.
    Finish,
}

impl NewsAction {
    fn label(&self) -> &'static str {
        match self {
            Self::Answer => t!("Answer"),
            Self::Output => t!("Show output"),
            Self::MergeOrder => t!("Show merge order"),
            Self::Review(_) | Self::Finish => t!("Review changes"),
        }
    }
}

struct Listed {
    group: NewsGroup,
    row: Row,
    task: String,
    what: String,
    place: String,
    state: NodeState,
    since: Option<Millis>,
    action: NewsAction,
}

impl Listed {
    fn id(&self) -> RowId {
        self.row.id()
    }
}

fn state_of(group: Group) -> NodeState {
    match group {
        Group::Waits => NodeState::NeedsYou,
        Group::Failed | Group::CheckFailed | Group::Conflict => NodeState::Failed,
        Group::Pull => NodeState::Idle,
        Group::CheckPassed | Group::Done => NodeState::Done,
    }
}

fn row_waits(row: &Row) -> bool {
    matches!(row, Row::Event(event) if event.what.group() == Group::Waits)
}

/// Whether the agent still shows this exact event as its current start of that activity.
fn agent_matches_event(agent: &kw_core::agent::Agent, event: &Event) -> bool {
    if agent.status.since != event.at {
        return false;
    }
    if matches!(event.what, What::Permission(_) | What::Question(_)) && !(agent.is_alive() || agent.cut_off) {
        return false;
    }
    match event.what {
        What::Done(_) => matches!(agent.status.activity, Activity::Done(Outcome::Completed)),
        What::Failed(_) => matches!(agent.status.activity, Activity::Done(Outcome::Failed)),
        What::Permission(_) => matches!(agent.status.activity, Activity::NeedsYou(Need::Permission)),
        What::Question(_) => {
            matches!(agent.status.activity, Activity::NeedsYou(_))
                && !matches!(agent.status.activity, Activity::NeedsYou(Need::Permission))
        }
        _ => false,
    }
}

/// The painted child of the scroll container for the nth entry, counting the group headers before it.
fn child_index(entries: &[Listed], at: usize) -> usize {
    let mut headers = 0;
    let mut last: Option<NewsGroup> = None;
    for entry in entries.iter().take(at.saturating_add(1)) {
        if last != Some(entry.group) {
            headers += 1;
            last = Some(entry.group);
        }
    }
    at + headers
}

/// The store stays while the window is closed.
impl Store {
    /// The window has learned something about the user.
    pub fn note(&mut self, sign: Sign, now: Millis, cx: &mut Context<Self>) {
        self.note_with(sign, now, true, cx);
    }

    /// The same, where only typing folds the card into the line, and clicks or scrolling do not.
    pub fn note_with(&mut self, sign: Sign, now: Millis, is_typing: bool, cx: &mut Context<Self>) {
        // Before the last look is there, nobody knows when the user was here the last time.
        let before = self.attendance.reminder().clone();
        let saved_closed = (sign == Sign::Closed).then(|| before.clone()).filter(|reminder| {
            reminder.stage == Stage::PutOff || reminder.stage == Stage::Line && reminder.going.is_some()
        });
        let was_front = self.attendance.is_front();
        let preserve_background = self.awaiting_front && (sign == Sign::Front || sign == Sign::Input && !was_front);
        let had_closed = self.closed_reminder.is_some();
        let returned = self.attendance.note(sign, now);
        if returned && !had_closed {
            self.closed_idle_return = false;
        }
        let mut restored_closed = false;
        if sign == Sign::Closed {
            self.closed_reminder = saved_closed;
            self.closed_idle_return = false;
        } else if returned && self.closed_reminder.take().is_some() {
            restored_closed = true;
            if before.stage == Stage::Idle {
                let shown = self.attendance.show_return_card(&self.state.news.events, &self.state.news.open_pulls, now);
                if !shown {
                    self.closed_idle_return = true;
                    self.save(cx);
                }
            } else {
                let dropped = self.restore_reminder(before.clone(), now, cx);
                if self.settle_missing_put_off() || dropped {
                    self.save(cx);
                }
            }
        }
        let keeps_saved = before.stage == Stage::PutOff || before.stage == Stage::Line && before.going.is_some();
        if returned && preserve_background && keeps_saved && !restored_closed {
            // A window opened in the background keeps its put-off list or saved walk until the first front sign, then
            // shows a card only for put-off news that came meanwhile; without news it stays as it was.
            let dropped = self.restore_reminder(before.clone(), now, cx);
            if self.settle_missing_put_off() || dropped {
                self.save(cx);
            }
        }
        if returned {
            let changed = {
                let events = &self.state.news.events;
                let agents = &self.state.agents;
                let decisions = &self.state.teams.decisions;
                self.attendance.drop_answered_questions_with(events, agents, decisions)
            };
            if changed {
                self.save(cx);
            }
        }
        if sign == Sign::Front || (sign == Sign::Input && !was_front) {
            self.awaiting_front = false;
        }
        if returned || matches!(sign, Sign::Back | Sign::Closed | Sign::Locked) {
            self.view_turn = self.view_turn.wrapping_add(1);
        }
        let folded = sign == Sign::Input && is_typing && self.attendance.touch(now);
        if returned || folded {
            cx.notify();
        }
        if folded {
            self.save(cx);
        }
        if !self.is_ready() {
            return;
        }
        let can_look = self.attendance.going().is_none()
            || is_typing && self.attendance.going().is_some_and(|going| going.is_finished());
        if sign == Sign::Input
            && can_look
            && let Some(selected) = self.ui.selected.clone()
            && let Some(seen) = self.attendance.look(&selected, &self.state.news.events, now)
        {
            self.tell_seen(seen, cx);
        }
        let (last, saved) = (self.attendance.last_input(), self.ui.last_input);
        let is_old = last.is_some_and(|last| last.saturating_sub(saved.unwrap_or(0)) >= EXACT);
        if is_old || (sign == Sign::Closed && last != saved) {
            self.ui.last_input = last;
            self.save(cx);
        }
    }

    /// The user has opened a worktree. What happens there later is told again.
    pub(crate) fn open_news(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        let now = now();
        let agents = self.agent_workspaces();
        self.attendance.open_with(workspace, &self.state.news.events, &agents, now);
        let seen = LookedAt::Worktree { workspace: workspace.clone(), until: now };
        // The daemon may drop the other news of this worktree, so save a walk that still has steps there first.
        let has_steps = self.attendance.going().is_some_and(|going| {
            going
                .entries()
                .iter()
                .any(|entry| self.attendance.entry_workspace(entry, &self.state.news.events, &agents) == *workspace)
        });
        if has_steps {
            self.save_then_tell(workspace.clone(), seen, cx);
            return;
        }
        // Also without any news here: some may be on their way, and the window may be closed before they arrive.
        self.tell_seen(seen, cx);
    }

    /// The daemon still has something that has happened before the user has looked there.
    pub(crate) fn tell_late_news(&mut self, cx: &mut Context<Self>) {
        let late = self.attendance.late(&self.state.news.events, now());
        for seen in late {
            let is_pending = match &seen {
                LookedAt::Worktree { workspace, .. } => self.has_pending_seen(workspace),
                LookedAt::These(events) => events.iter().any(|event| self.has_pending_seen(&event.workspace)),
            };
            if !is_pending {
                self.tell_seen(seen, cx);
            }
        }
    }

    /// When the daemon does not hear of it, it tells these again. That is no trouble for anybody who opens a worktree.
    fn tell_seen(&mut self, seen: LookedAt, cx: &mut Context<Self>) {
        match seen {
            LookedAt::These(events) => self.queue_seen_events(events, cx),
            other => self.request(Request::SeeNews { seen: other }, cx).detach(),
        }
    }

    /// The user has gone to what this is about.
    pub fn look_at_news(&mut self, subject: &Subject, cx: &mut Context<Self>) {
        let before = self.attendance.reminder().clone();
        if let Some(seen) = self.attendance.look_at(subject, &self.state.news.events) {
            self.tell_seen(seen, cx);
        }
        if self.attendance.reminder() != &before {
            self.save(cx);
        }
    }

    /// The user has opened one exact entry.
    pub(crate) fn look_at_event(&mut self, event: &Event, cx: &mut Context<Self>) {
        if let Some(seen) = self.attendance.look_at_event(event, &self.state.news.events) {
            self.tell_seen(seen, cx);
        }
    }

    pub fn see_all_news(&mut self, cx: &mut Context<Self>) {
        self.view_turn = self.view_turn.wrapping_add(1);
        if let Some(seen) = self.attendance.see_all(&self.state.news.events) {
            self.ask(Request::SeeNews { seen }, cx);
        }
        self.save(cx);
        cx.notify();
    }

    /// Later: the card and the line go away, and what they told stays at the top of the sidebar.
    pub fn put_off_news(&mut self, cx: &mut Context<Self>) {
        self.put_off_news_with(&[], cx);
    }

    /// The same, also keeping pull requests that were told as not known yet.
    pub fn put_off_news_with(&mut self, unknown: &[WorkspaceId], cx: &mut Context<Self>) {
        let events = self.state.news.events.clone();
        self.attendance.put_off(&events, unknown);
        self.save(cx);
        cx.notify();
    }

    fn unseen_news(&self) -> Vec<Event> {
        self.attendance.news(&self.state.news.events)
    }
}

impl Shell {
    pub(crate) fn listen_to_keys(window: &Window, cx: &mut Context<Self>) -> Subscription {
        let (shell, own) = (cx.weak_entity(), window.window_handle());
        cx.intercept_keystrokes(move |_, window, cx| {
            if window.window_handle() == own {
                // It is gone when the window is being closed.
                let _ = shell.update(cx, |shell, cx| shell.hear_input(window, true, cx));
            }
        })
    }

    /// Clicks and scrolling anywhere in the window. The mouse also moves when somebody bumps into the desk.
    pub(crate) fn listen_to_input(cx: &Context<Self>) -> impl IntoElement + use<> {
        let shell = cx.weak_entity();
        let hear = move |phase: DispatchPhase, window: &mut Window, cx: &mut App| {
            if phase == DispatchPhase::Capture {
                // It is gone when the window is being closed.
                let _ = shell.update(cx, |shell, cx| shell.hear_input(window, false, cx));
            }
        };
        let paint = move |_, (), window: &mut Window, _: &mut App| {
            let own = hear.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if event.click_count <= 1 {
                    own(phase, window, cx);
                }
            });
            window.on_mouse_event(move |_: &ScrollEvent, phase, window, cx| hear(phase, window, cx));
        };
        canvas(|_, _, _| (), paint).absolute().size_0()
    }

    fn hear_input(&mut self, window: &mut Window, is_typing: bool, cx: &mut Context<Self>) {
        self.news_travel = self.news_travel.wrapping_add(1);
        let now = now();
        let was_there = self.store.read(cx).attendance.is_there(now);
        self.store.update(cx, |store, cx| store.note_with(Sign::Input, now, is_typing, cx));
        if !was_there {
            self.notice(window, cx);
        }
    }

    /// What the state and the daemon still hold as unread, without entries only the walk snapshot remembers.
    fn rows_now(&self, cx: &App) -> Vec<Row> {
        let store = self.store.read(cx);
        let outcomes = self.outcomes.read(cx);
        let stage = store.attendance.stage();
        let saved = store.attendance.put_off_unknown().to_vec();
        let mut unknown: Vec<WorkspaceId> = if stage == Stage::PutOff {
            saved.clone()
        } else {
            let pulls = outcomes.pulls_to_hear_of(store);
            store.attendance.unheard(&pulls).into_iter().cloned().collect()
        };
        for id in &saved {
            if !unknown.contains(id) {
                unknown.push(id.clone());
            }
        }
        let unknown = unknown.into_iter().filter(|id| {
            let is_there = store.state.workspaces.iter().any(|workspace| workspace.id == *id);
            if stage == Stage::PutOff {
                is_there
            } else {
                let waiting = saved.contains(id) && outcomes.pull(id).is_none();
                is_there && (outcomes.trouble_with(id).is_some() || waiting)
            }
        });
        let done: Vec<Entry> =
            store.attendance.going().map(|going| going.handled().cloned().collect()).unwrap_or_default();
        let is_done = |entry: &Entry| done.iter().any(|own| own.same(entry));
        let mut events: Vec<Event> = Vec::new();
        let raw: Vec<_> = if store.attendance.going().is_some() {
            store.attendance.unread(&store.state.news.events)
        } else {
            store.unseen_news()
        };
        for event in raw {
            let Entry::Event(event) = self.live_entry(&Entry::Event(event), cx) else { continue };
            let entry = Entry::Event(event.clone());
            if !is_done(&entry) && !events.iter().any(|own| own.same_result(&event)) {
                events.push(event);
            }
        }
        let events: Vec<_> = events
            .into_iter()
            .filter(|event| store.state.workspaces.iter().any(|workspace| workspace.id == event.workspace))
            .collect();
        let unknown = unknown.filter(|id| !is_done(&Entry::Unknown(id.clone())));
        let mut rows: Vec<_> = events.into_iter().map(Row::Event).chain(unknown.map(Row::Unknown)).collect();
        rows.sort_by_key(NewsGroup::of_row);
        rows
    }

    fn news_rows(&self, cx: &App) -> Vec<Row> {
        let mut rows = self.rows_now(cx);
        let store = self.store.read(cx);
        if let Some(going) = store.attendance.going() {
            for entry in going.left().chain(going.skipped()) {
                let row = Row::from_entry(&self.live_entry(entry, cx));
                let is_there = store.state.workspaces.iter().any(|own| own.id == *row.workspace());
                if is_there && !rows.iter().any(|own| own.entry().same(&row.entry())) {
                    rows.push(row);
                }
            }
        }
        // The groups of the list, in their order.
        rows.sort_by_key(NewsGroup::of_row);
        rows
    }

    fn extended_going(&self, going: &Going, cx: &App) -> Going {
        let mut shown = going.clone();
        let extra = self
            .news_rows(cx)
            .into_iter()
            .map(|row| row.entry())
            .filter(|entry| !going.entries().iter().any(|own| own.same(entry)));
        shown.extend(extra);
        shown
    }

    /// The line, and what is the most urgent in it.
    fn news_told(&self, cx: &App) -> Option<(String, NodeState)> {
        let time = self.store.read(cx).attendance.time_away()?;
        let rows = self.news_rows(cx);
        let events = rows.iter().filter_map(|row| if let Row::Event(event) = row { Some(event.clone()) } else { None });
        let events: Vec<_> = events.collect();
        let text = summary(time, &events, rows.len() - events.len())?;
        Some((text, events.first().map_or(NodeState::Unknown, |event| state_of(event.what.group()))))
    }

    /// A saved step, rewritten to the live result, or to the agent's current worktree when the daemon dropped it,
    /// so its current worktree is shown and opened.
    fn live_entry(&self, entry: &Entry, cx: &App) -> Entry {
        let Entry::Event(event) = entry else { return entry.clone() };
        let state = &self.store.read(cx).state;
        if let Some(live) = state.news.events.iter().find(|live| live.same_result(event)) {
            return Entry::Event(live.clone());
        }
        if let Subject::Agent(id) = &event.subject
            && let Some(agent) = state.agents.iter().find(|agent| agent.id == *id)
        {
            let workspace = agent.workspace.clone().or_else(|| {
                agent
                    .session
                    .as_ref()
                    .and_then(|session| state.sessions.iter().find(|own| own.id == *session))
                    .and_then(|session| session.workspace.clone())
            });
            if let Some(workspace) = workspace
                && workspace != event.workspace
            {
                return Entry::Event(Event { workspace, ..event.clone() });
            }
        }
        entry.clone()
    }

    fn resolved_entry(&self, entry: &Entry, cx: &App) -> Entry {
        self.live_entry(entry, cx)
    }

    fn entry_words(&self, entry: &Entry, cx: &App) -> (NodeState, String, bool) {
        let row = Row::from_entry(entry);
        let (state, what, _) = self.told(&row, cx);
        (state, what, row_waits(&row))
    }

    fn going_words(&self, going: &Going, cx: &App) -> String {
        if going.is_finished() {
            let skipped = going.skipped_count();
            if skipped > 0 {
                return tn!(skipped, "{count} step left to look at again", "{count} steps left to look at again")
                    .to_owned();
            }
            return t!("You have looked at everything").to_owned();
        }
        let Some(current) = going.current() else { return String::new() };
        let current = self.resolved_entry(current, cx);
        let position = going.position().unwrap_or(1);
        let total = going.len();
        let where_ = self.worktree_name(current.workspace(), cx);
        let what = self.entry_words(&current, cx).1;
        if going.is_over() {
            t!(
                "{position} of {total} · {what} · {where} · no longer there",
                position = position,
                total = total,
                what = what,
                where = where_
            )
        } else {
            t!(
                "{position} of {total} · {what} · {where}",
                position = position,
                total = total,
                what = what,
                where = where_
            )
        }
    }

    /// The form in which the return is shown now.
    pub fn news_stage(&self, cx: &App) -> Stage {
        self.store.read(cx).attendance.stage()
    }

    /// What the return tells, in the card or the line.
    pub fn news_words(&self, cx: &App) -> Option<String> {
        let store = self.store.read(cx);
        let stage = store.attendance.stage();
        if let Some(going) = store.attendance.going()
            && stage != Stage::Card
        {
            let shown = self.extended_going(going, cx);
            return Some(self.going_words(&shown, cx));
        }
        if stage == Stage::PutOff {
            return None;
        }
        self.news_told(cx).map(|(text, _)| text)
    }

    /// What the list says, from the top, and where that is.
    pub fn news_listed(&self, cx: &App) -> Vec<(String, String)> {
        self.listed(cx).into_iter().map(|entry| (entry.what, entry.place)).collect()
    }

    /// The list in its groups, with the name of each task and what its button does, for tests.
    pub fn news_grouped(&self, cx: &App) -> NewsGrouped {
        let mut groups: NewsGrouped = Vec::new();
        for entry in self.listed(cx) {
            let title = entry.group.title().to_owned();
            let row = (entry.task, entry.what, entry.action.label().to_owned());
            match groups.last_mut().filter(|(known, _)| *known == title) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((title, vec![row])),
            }
        }
        groups
    }

    /// What the user put off and has not looked at yet.
    pub fn news_left(&self, cx: &App) -> Option<usize> {
        if self.store.read(cx).attendance.stage() != Stage::PutOff {
            return None;
        }
        let count = self.news_rows(cx).len();
        (count > 0).then_some(count)
    }

    /// The count on the sidebar button while the sidebar is hidden.
    pub fn news_badge(&self, window: &Window, cx: &App) -> Option<usize> {
        let count = self.news_left(cx)?;
        (!self.sidebar_shown(window, cx)).then_some(count)
    }

    pub fn news_waits(&self, cx: &App) -> bool {
        self.news_rows(cx).iter().any(row_waits)
    }

    fn task_of(&self, row: &Row, cx: &App) -> String {
        match row {
            Row::Event(event) => match &event.subject {
                Subject::Agent(id) => {
                    let store = self.store.read(cx);
                    let label = store.state.agents.iter().find(|agent| agent.id == *id).map(|agent| store.label(agent));
                    label.unwrap_or_else(|| match event.what {
                        What::Permission(kind) | What::Question(kind) | What::Done(kind) | What::Failed(kind) => {
                            kind.label().to_owned()
                        }
                        _ => self.worktree_name(&event.workspace, cx),
                    })
                }
                _ => self.worktree_name(&event.workspace, cx),
            },
            Row::Unknown(workspace) => self.worktree_name(workspace, cx),
        }
    }

    fn action_of(&self, row: &Row) -> NewsAction {
        match row {
            Row::Unknown(_) => NewsAction::Review(Scope::Since(None)),
            Row::Event(event) => match &event.subject {
                Subject::Decision(_) => NewsAction::Answer,
                Subject::Check => NewsAction::Output,
                Subject::Conflict(_) => NewsAction::MergeOrder,
                Subject::Pull(_) => NewsAction::Review(Scope::Since(None)),
                Subject::Agent(_) => match event.what {
                    What::Permission(_) | What::Question(_) => NewsAction::Answer,
                    What::Done(_) | What::Failed(_) => NewsAction::Finish,
                    _ => NewsAction::Answer,
                },
            },
        }
    }

    fn listed(&self, cx: &App) -> Vec<Listed> {
        let state = &self.store.read(cx).state;
        self.news_rows(cx)
            .into_iter()
            .map(|row| {
                let (state_of_row, what, since) = self.told(&row, cx);
                let place = place(state, Some(row.workspace()));
                let task = self.task_of(&row, cx);
                let action = self.action_of(&row);
                let group = NewsGroup::of_row(&row);
                Listed { group, row, task, what, place, state: state_of_row, since, action }
            })
            .collect()
    }

    /// Later: keeps the events and the unknown pull requests that were told on return.
    pub fn put_off_news(&mut self, cx: &mut Context<Self>) {
        self.news_travel = self.news_travel.wrapping_add(1);
        self.news_failed = None;
        let unknown: Vec<_> = self
            .news_rows(cx)
            .into_iter()
            .filter_map(|row| match row {
                Row::Unknown(workspace) => Some(workspace),
                Row::Event(_) => None,
            })
            .collect();
        self.store.update(cx, |store, cx| store.put_off_news_with(&unknown, cx));
    }

    fn dismiss_reminder(&mut self, cx: &mut Context<Self>) {
        self.put_off_news(cx);
    }

    fn start_going(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.news_failed = None;
        let rows = self.news_rows(cx);
        if rows.is_empty() {
            return;
        }
        let entries: Vec<_> = rows.iter().map(Row::entry).collect();
        self.store.update(cx, |store, cx| {
            store.attendance.begin_going(entries);
            store.save(cx);
        });
        self.next_news(window, cx);
    }

    /// Goes on to the next entry, or starts going through them.
    pub(crate) fn next_news(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.news_travel = self.news_travel.wrapping_add(1);
        let before_walk = self.store.read(cx).attendance.going().cloned();
        let retries_skipped =
            before_walk.as_ref().is_some_and(|going| going.is_finished() && going.skipped_count() > 0);
        if before_walk.is_none() || retries_skipped {
            self.news_failed = None;
            let rows = self.news_rows(cx);
            if rows.is_empty() {
                return;
            }
            let entries: Vec<_> = rows.iter().map(Row::entry).collect();
            self.store.update(cx, |store, cx| {
                store.attendance.begin_going(entries);
                store.save(cx);
            });
        }
        let Some(mut going) = self.store.read(cx).attendance.going().cloned() else { return };
        if let Some(current) = going.current().cloned() {
            let current = self.live_entry(&current, cx);
            let failed = self.news_failed.as_ref().map(|failed| self.live_entry(failed, cx));
            if failed.as_ref().is_some_and(|failed| failed.same(&current)) {
                self.news_failed = None;
                self.store.update(cx, |store, cx| {
                    if let Some(going) = store.attendance.going_mut() {
                        going.skip();
                    }
                    store.save(cx);
                });
                going = self.store.read(cx).attendance.going().cloned().unwrap_or_default();
            } else if failed.is_some() {
                self.news_failed = None;
            }
        }
        let extra: Vec<_> = self
            .rows_now(cx)
            .into_iter()
            .map(|row| row.entry())
            .filter(|entry| !going.entries().iter().any(|own| own.same(entry)))
            .collect();
        if !extra.is_empty() {
            going.extend(extra.clone());
            self.store.update(cx, |store, cx| {
                if let Some(going) = store.attendance.going_mut() {
                    going.extend(extra);
                }
                store.save(cx);
            });
        }
        if going.is_finished() {
            return;
        }
        let rows = self.rows_now(cx);
        if going.is_over() {
            let over = going.current().cloned().map(|entry| self.live_entry(&entry, cx));
            self.store.update(cx, |store, cx| {
                if let Some(Entry::Event(event)) = &over {
                    store.attendance.note_over(event);
                }
                if let Some(going) = store.attendance.going_mut() {
                    going.advance();
                }
                store.save(cx);
            });
            cx.notify();
            return;
        }
        let Some(stored) = going.current().cloned() else { return };
        let stored = self.live_entry(&stored, cx);
        let current = rows.iter().find(|row| row.entry().same(&stored)).cloned();
        let entry = current.as_ref().map_or_else(|| stored.clone(), Row::entry);
        if !self.entry_live(&entry, cx) {
            let missing_folder = self.entry_folder_missing(&entry, cx);
            self.store.update(cx, |store, cx| {
                if missing_folder {
                    if let Some(going) = store.attendance.going_mut() {
                        going.skip();
                    }
                } else {
                    if let Some(going) = store.attendance.going_mut() {
                        going.mark_over();
                    }
                    if let Entry::Event(event) = &entry {
                        store.attendance.note_over(event);
                    }
                }
                store.save(cx);
            });
            cx.notify();
            return;
        }
        let row = current.unwrap_or_else(|| Row::from_entry(&entry));
        let opened = self.visit_row(&row, window, cx);
        if opened {
            self.news_failed = None;
            self.store.update(cx, |store, cx| {
                let is_current =
                    store.attendance.going().and_then(Going::current).is_some_and(|current| current.same(&entry));
                if is_current && let Some(going) = store.attendance.going_mut() {
                    going.advance();
                }
                store.save(cx);
            });
            cx.notify();
        }
    }

    /// Whether this entry still has something to open. An agent that is gone is over even while its event is still
    /// in the daemon's list, a check from a put-off snapshot must still match the current evidence, and an unknown pull
    /// request can be opened whenever its worktree is still there.
    fn entry_live(&self, entry: &Entry, cx: &App) -> bool {
        let resolved = self.live_entry(entry, cx);
        let entry = &resolved;
        let store = self.store.read(cx);
        if let Entry::Event(event) = entry {
            if let Subject::Agent(id) = &event.subject {
                let Some(agent) = store.state.agents.iter().find(|agent| agent.id == *id) else {
                    return matches!(event.what, What::Done(_) | What::Failed(_))
                        && store.state.workspaces.iter().any(|own| own.id == event.workspace && own.present);
                };
                let has_terminal = self.has_terminal(id, cx);
                let is_present = |workspace: &WorkspaceId| {
                    store.state.workspaces.iter().any(|own| own.id == *workspace && own.present)
                };
                let agent_there = agent.workspace.as_ref().is_some_and(&is_present);
                let event_there = is_present(&event.workspace);
                if (agent.workspace.is_none() && !has_terminal) || (!event_there && !agent_there && !has_terminal) {
                    return false;
                }
            } else if !store.state.workspaces.iter().any(|workspace| workspace.id == event.workspace) {
                return false;
            }
            if matches!(event.subject, Subject::Check | Subject::Conflict(_)) {
                return self.entry_is_live(entry, cx);
            }
            if matches!(event.subject, Subject::Decision(_)) && !store.state.news.events.contains(event) {
                return self.entry_is_live(entry, cx);
            }
            if matches!(event.subject, Subject::Agent(_)) && !store.state.news.events.contains(event) {
                return self.entry_is_live(entry, cx);
            }
        }
        self.rows_now(cx).iter().any(|row| row.entry().same(entry)) || self.entry_is_live(entry, cx)
    }

    /// A finished agent in a registered git worktree whose folder is not there now may come back with its disk.
    fn entry_folder_missing(&self, entry: &Entry, cx: &App) -> bool {
        let Entry::Event(event) = self.live_entry(entry, cx) else { return false };
        if !matches!(&event.subject, Subject::Agent(_)) || !matches!(event.what, What::Done(_) | What::Failed(_)) {
            return false;
        }
        let store = self.store.read(cx);
        let Some(workspace) =
            store.state.workspaces.iter().find(|workspace| workspace.id == event.workspace && !workspace.present)
        else {
            return false;
        };
        store
            .state
            .projects
            .iter()
            .find(|project| project.id == workspace.project)
            .is_some_and(|project| project.kind == ProjectKind::Git)
    }

    fn entry_is_live(&self, entry: &Entry, cx: &App) -> bool {
        let store = self.store.read(cx);
        match entry {
            Entry::Unknown(workspace) => store.state.workspaces.iter().any(|own| own.id == *workspace),
            Entry::Event(event) => match &event.subject {
                Subject::Agent(id) => {
                    let agent = store.state.agents.iter().find(|agent| agent.id == *id);
                    if matches!(event.what, What::Done(_) | What::Failed(_)) {
                        // A finished turn can still be reviewed while the agent works on its next one.
                        let superseded = store.state.news.events.iter().any(|live| {
                            live.subject == event.subject && live.at >= event.at && !live.same_result(event)
                        });
                        let has_destination = agent.is_some()
                            || store.state.workspaces.iter().any(|own| own.id == event.workspace && own.present);
                        return has_destination && !superseded;
                    }
                    agent.is_some_and(|agent| agent_matches_event(agent, event))
                }
                Subject::Decision(id) => store.state.teams.decisions.iter().any(|decision| decision.id == *id),
                Subject::Check => {
                    let matches = |card: &kw_core::evidence::Card| {
                        let Some(evidence) = &card.evidence else { return false };
                        let is_ending = match event.what {
                            What::CheckPassed => matches!(evidence.ending, Ending::Passed),
                            What::CheckFailed => matches!(evidence.ending, Ending::Failed(_) | Ending::TimedOut),
                            _ => false,
                        };
                        is_ending && evidence.began.saturating_add(evidence.took) == event.at
                    };
                    store.state.checks.iter().any(|card| card.workspace == event.workspace && matches(card))
                }
                Subject::Conflict(other) => {
                    let is_there = store.state.news.events.contains(event);
                    let findings =
                        store.state.workspaces.iter().find(|workspace| workspace.id == event.workspace).and_then(
                            |workspace| {
                                store.state.conflicts.iter().find(|findings| findings.project == workspace.project)
                            },
                        );
                    is_there
                        || match findings {
                            None => true,
                            Some(findings) => {
                                let is_blind =
                                    |id: &WorkspaceId| findings.blind.iter().any(|blind| blind.workspace == *id);
                                is_blind(&event.workspace)
                                    || other.as_ref().is_some_and(is_blind)
                                    || findings.between(&event.workspace, other.as_ref()).is_some()
                            }
                        }
                }
                Subject::Pull(_) => {
                    let replaced = store.state.news.events.iter().any(|live| {
                        live.subject == event.subject
                            && live.workspace == event.workspace
                            && live.at >= event.at
                            && !live.same_result(event)
                    });
                    !replaced && store.state.workspaces.iter().any(|own| own.id == event.workspace)
                }
            },
        }
    }

    fn open_from_list(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        self.news_failed = None;
        let rows = self.news_rows(cx);
        let entry = row.entry();
        if !self.entry_live(&entry, cx) {
            let missing_folder = self.entry_folder_missing(&entry, cx);
            self.dismiss(window, cx);
            let entries: Vec<_> = rows.iter().map(Row::entry).collect();
            self.store.update(cx, |store, cx| {
                store.attendance.opened_entry(entries, &entry);
                if missing_folder {
                    if let Some(going) = store.attendance.going_mut() {
                        going.skip_entry(&entry);
                    }
                } else if let Row::Event(event) = &row {
                    store.attendance.note_over(event);
                }
                store.save(cx);
            });
            self.trouble = Some(t!("That entry is no longer there").into());
            cx.notify();
            return;
        }
        if let Row::Event(event) = &row
            && matches!(event.subject, Subject::Check)
            && self.check_output_reused(&event.workspace, cx)
        {
            if self.store.read(cx).attendance.going().is_some() {
                self.news_failed = Some(entry.clone());
            }
            self.dismiss(window, cx);
            self.trouble = Some(t!("The check is not finished yet").into());
            cx.notify();
            return;
        }
        self.dismiss(window, cx);
        let entries: Vec<_> = rows.iter().map(Row::entry).collect();
        let is_finish = matches!(self.action_of(&row), NewsAction::Finish);
        self.store.update(cx, |store, cx| {
            if is_finish {
                if store.attendance.going().is_some_and(|going| !going.is_finished()) {
                    if let Some(going) = store.attendance.going_mut() {
                        going.extend(entries);
                    }
                } else {
                    store.attendance.begin_going(entries);
                }
            } else {
                store.attendance.opened_entry(entries, &entry);
            }
            store.save(cx);
        });
        let opened = self.visit_row(&row, window, cx);
        if opened && is_finish {
            self.store.update(cx, |store, cx| {
                if let Some(going) = store.attendance.going_mut() {
                    going.went_to(&entry);
                }
                store.save(cx);
            });
            cx.notify();
        }
    }

    /// Opens one entry. Returns whether it opened now, or false when git still has to be asked.
    fn visit_row(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.news_travel = self.news_travel.wrapping_add(1);
        match self.action_of(row) {
            NewsAction::Review(scope) => {
                self.go_to_review(row, scope, window, cx);
                true
            }
            NewsAction::Finish => self.finish_agent(row, window, cx),
            NewsAction::Answer | NewsAction::Output | NewsAction::MergeOrder => self.go_to_news(row, window, cx),
        }
    }

    fn select_row_workspace(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = row.workspace().clone();
        self.store.update(cx, |store, cx| store.select(&workspace, cx));
        self.is_sidebar_over = false;
        self.focus_tab(window, cx);
    }

    fn go_to_review(&mut self, row: &Row, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = row.workspace().clone();
        if let Row::Event(Event { subject: Subject::Agent(id), .. }) = row {
            let agent = self.store.read(cx).state.agents.iter().find(|agent| agent.id == *id).cloned();
            if let Some(agent) = agent {
                self.see(&agent, cx);
            }
            self.store.update(cx, |store, cx| store.look_at_news(&Subject::Agent(id.clone()), cx));
        }
        self.store.update(cx, |store, cx| store.select(&workspace, cx));
        self.is_sidebar_over = false;
        self.review(scope, None, window, cx);
    }

    fn open_after_agent(
        &mut self,
        workspace: Option<&WorkspaceId>,
        id: &AgentId,
        event: &Event,
        scope: Option<Scope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (agent, session_workspace) = {
            let state = &self.store.read(cx).state;
            let agent = state.agents.iter().find(|agent| agent.id == *id).cloned();
            let session = agent.as_ref().and_then(|agent| agent.session.as_ref());
            let owner = session
                .and_then(|session| state.sessions.iter().find(|own| own.id == *session))
                .and_then(|session| session.workspace.clone());
            (agent, owner)
        };
        let is_there = |workspace: &WorkspaceId, cx: &App| {
            self.store.read(cx).state.workspaces.iter().any(|own| own.id == *workspace)
        };
        // Acknowledge only the exact entry and only when its destination opens, without opening the whole worktree's news.
        let opened = match scope {
            Some(scope) => match workspace.filter(|own| is_there(own, cx)) {
                Some(workspace) => {
                    self.store.update(cx, |store, cx| store.select_quiet(workspace, cx));
                    self.is_sidebar_over = false;
                    self.review(scope, None, window, cx);
                    true
                }
                None => false,
            },
            None => match session_workspace.filter(|own| self.has_terminal(id, cx) && is_there(own, cx)) {
                Some(own) => {
                    let Some(session) = agent.as_ref().and_then(|agent| agent.session.clone()) else { return false };
                    self.store.update(cx, |store, cx| store.select_quiet(&own, cx));
                    self.is_sidebar_over = false;
                    self.open_tab(Content::Terminal(session), window, cx);
                    true
                }
                None => false,
            },
        };
        if !opened {
            return false;
        }
        if let Some(agent) = &agent
            && agent_matches_event(agent, event)
        {
            self.see(agent, cx);
        }
        self.store.update(cx, |store, cx| store.look_at_event(event, cx));
        true
    }

    /// A finished agent without a destination is shown as over instead of being marked looked at.
    fn mark_entry_over(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        let (handled, was_current) = self.store.update(cx, |store, cx| {
            if let Entry::Event(event) = entry {
                store.attendance.note_over(event);
            }
            let was_current =
                store.attendance.going().and_then(Going::current).is_some_and(|current| current.same(entry));
            let handled = store.attendance.going_mut().is_some_and(|going| going.mark_over_entry(entry));
            store.save(cx);
            (handled, was_current)
        });
        if !handled || !was_current {
            self.trouble = Some(t!("That entry is no longer there").into());
        }
        cx.notify();
    }

    fn finish_agent(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Row::Event(event) = row else { return false };
        let Subject::Agent(id) = &event.subject else { return false };
        let (workspace, goes_to_terminal) = {
            let state = &self.store.read(cx).state;
            let agent = state.agents.iter().find(|agent| agent.id == *id);
            let workspace = match agent {
                Some(agent) => agent.workspace.clone(),
                None => state
                    .workspaces
                    .iter()
                    .any(|own| own.id == event.workspace && own.present)
                    .then(|| event.workspace.clone()),
            };
            let is_present = workspace
                .as_ref()
                .and_then(|workspace| state.workspaces.iter().find(|own| own.id == *workspace))
                .is_some_and(|own| own.present);
            let is_folder = workspace
                .as_ref()
                .and_then(|workspace| state.workspaces.iter().find(|own| own.id == *workspace))
                .and_then(|own| state.projects.iter().find(|project| project.id == own.project))
                .is_some_and(|project| project.kind == ProjectKind::Folder);
            // A plain folder or a folder that is gone has no git answer to wait for; try its terminal instead.
            (workspace, is_folder || !is_present)
        };
        let id = id.clone();
        let event = event.clone();
        let entry = row.entry();
        let had_agent = self.store.read(cx).state.agents.iter().any(|agent| agent.id == id);
        let token = self.news_travel;
        let view = self.store.read(cx).view_turn;
        let workspace = match workspace {
            Some(workspace) if !goes_to_terminal => workspace,
            Some(workspace) => {
                let opened = self.open_after_agent(Some(&workspace), &id, &event, None, window, cx);
                if !opened {
                    self.mark_entry_over(&entry, cx);
                }
                return opened;
            }
            None => {
                let opened = self.open_after_agent(None, &id, &event, None, window, cx);
                if !opened {
                    self.mark_entry_over(&entry, cx);
                }
                return opened;
            }
        };
        let reply = self.store.read(cx).request(Request::Look { workspace: workspace.clone(), look: Look::Digest }, cx);
        cx.spawn_in(window, async move |shell, cx| {
            let reply = reply.await;
            let answer = match reply {
                Ok(Reply::Digest(digest)) => {
                    let scope = digest.review_scope();
                    let unknown_base = scope.is_none() && digest.has_unknown_base();
                    let failed_base = scope.is_none() && digest.has_failed_base();
                    Ok((scope, unknown_base, failed_base))
                }
                Err(failure) => Err(failure.message),
                Ok(_) => Err(t!("the daemon gave an unexpected answer").to_owned()),
            };
            // The user may have gone elsewhere while git was asked, and the window may be gone.
            let _ = shell.update_in(cx, |shell, window, cx| {
                if shell.news_travel != token
                    || shell.modal.is_some()
                    || shell.store.read(cx).view_turn != view
                    || !shell.store.read(cx).attendance.is_there(now())
                {
                    return;
                }
                let store = shell.store.read(cx);
                let still_there = match store.state.agents.iter().find(|agent| agent.id == id) {
                    Some(agent) => agent.workspace.as_ref() == Some(&workspace),
                    None => !had_agent && store.state.workspaces.iter().any(|own| own.id == workspace && own.present),
                };
                if !still_there {
                    return;
                }
                let Some((scope, unknown_base, failed_base)) = (match answer {
                    Ok(outcome) => Some(outcome),
                    Err(why) => {
                        shell.news_failed = Some(entry.clone());
                        shell.trouble = Some(why.into());
                        cx.notify();
                        None
                    }
                }) else {
                    return;
                };
                if failed_base {
                    shell.news_failed = Some(entry.clone());
                    shell.trouble = Some(t!("Its branch could not be compared with its base").into());
                    cx.notify();
                    return;
                }
                if unknown_base {
                    shell.trouble = Some(t!("Its branch has no base to compare its commits with").into());
                    cx.notify();
                }
                if !shell.open_after_agent(Some(&workspace), &id, &event, scope, window, cx) {
                    if unknown_base {
                        shell.news_failed = Some(entry.clone());
                    } else {
                        shell.news_failed = None;
                        shell.mark_entry_over(&entry, cx);
                    }
                    return;
                }
                shell.news_failed = None;
                shell.store.update(cx, |store, cx| {
                    if let Some(going) = store.attendance.going_mut() {
                        going.went_to(&entry);
                    }
                    store.save(cx);
                });
                if unknown_base {
                    cx.notify();
                }
            });
        })
        .detach();
        false
    }

    fn go_to_news(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Row::Event(event) = row else {
            self.select_row_workspace(row, window, cx);
            return true;
        };
        let (workspace, subject) = (&event.workspace, &event.subject);
        if let Subject::Agent(id) = subject
            && self.has_terminal(id, cx)
        {
            // It can be in another worktree than the one this is about, of which the user then sees nothing else.
            self.show_agent(id, window, cx);
            return true;
        }
        if matches!(subject, Subject::Check) && self.check_output_reused(workspace, cx) {
            self.news_failed = Some(Entry::Event(event.clone()));
            self.trouble = Some(t!("The check is not finished yet").into());
            cx.notify();
            return false;
        }
        self.select_row_workspace(row, window, cx);
        match subject {
            Subject::Decision(id) => self.ask_decision(id, window, cx),
            Subject::Conflict(_) => self.open_tab(Content::Merges, window, cx),
            Subject::Check => {
                let output = self.output_of_check(workspace, cx).map(Content::Terminal);
                self.open_tab(output.unwrap_or(Content::Merges), window, cx);
            }
            Subject::Agent(_) => {
                self.store.update(cx, |store, cx| store.look_at_news(subject, cx));
            }
            Subject::Pull(_) => {}
        }
        true
    }

    /// Whether the terminal of a check has been restarted for a later run than the result that is about to open.
    fn check_output_reused(&self, workspace: &WorkspaceId, cx: &App) -> bool {
        let store = self.store.read(cx);
        let Some(card) = store.state.checks.iter().find(|card| card.workspace == *workspace) else {
            return false;
        };
        if card.stage.is_none() {
            return false;
        }
        let Some(evidence) = &card.evidence else { return false };
        let Some(result_session) = &evidence.session else { return false };
        let Some(open) = store.state.sessions.iter().find(|session| session.id == *result_session) else {
            return false;
        };
        open.started_at > evidence.began.saturating_add(evidence.took)
    }

    pub(crate) fn show_news(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.news_rows(cx).first().map(Row::id);
        self.ask_plain(Modal::News(NewsList { chosen, ..NewsList::default() }), window, cx);
    }

    pub(crate) fn step_news(&mut self, step: isize, cx: &mut Context<Self>) {
        let news = self.listed(cx);
        let ids: Vec<_> = news.iter().map(Listed::id).collect();
        let Some(Modal::News(list)) = &mut self.modal else { return };
        let at = ids.iter().position(|id| list.chosen.as_ref() == Some(id));
        let next = at.map_or(0, |at| at.saturating_add_signed(step).min(ids.len().saturating_sub(1)));
        list.chosen = ids.get(next).cloned();
        list.scroll.scroll_to_item(child_index(&news, next));
        cx.notify();
    }

    pub(crate) fn accept_news(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::News(list)) = &self.modal else { return };
        let Some(chosen) = list.chosen.clone() else { return };
        // It may be over by now.
        let row = self.news_rows(cx).into_iter().find(|row| row.id() == chosen);
        match row {
            Some(row) => self.open_from_list(row, window, cx),
            None => {
                self.dismiss(window, cx);
                self.trouble = Some(t!("That entry is no longer there").into());
                cx.notify();
            }
        }
    }

    fn has_terminal(&self, id: &AgentId, cx: &App) -> bool {
        let state = &self.store.read(cx).state;
        let session = state.agents.iter().find(|agent| agent.id == *id).and_then(|agent| agent.session.as_ref());
        session.is_some_and(|session| state.sessions.iter().any(|one| one.id == *session && one.workspace.is_some()))
    }

    fn told(&self, row: &Row, cx: &App) -> (NodeState, String, Option<Millis>) {
        match row {
            Row::Event(event) => {
                let text = event.what.text();
                let text = match &event.subject {
                    Subject::Conflict(None) => t!("{text} with the branch it goes into", text = text),
                    Subject::Conflict(Some(other)) => {
                        t!("{text} with {name}", text = text, name = self.worktree_name(other, cx))
                    }
                    Subject::Pull(number) => format!("{text}: #{number}"),
                    _ => text,
                };
                (state_of(event.what.group()), text, Some(event.at))
            }
            Row::Unknown(workspace) => {
                let why = self.outcomes.read(cx).trouble_with(workspace).as_deref().map(one_line).unwrap_or_default();
                let text = if why.is_empty() {
                    t!("Pull request not known").to_owned()
                } else {
                    t!("Pull request not known: {why}", why = why)
                };
                (NodeState::Unknown, text, None)
            }
        }
    }

    /// One line, as long as there is something to tell. It takes no keyboard from anybody.
    pub(crate) fn news_line(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let store = self.store.read(cx);
        let stage = store.attendance.stage();
        let going = store.attendance.going().map(|going| self.extended_going(going, cx));
        if stage == Stage::PutOff && going.is_none() {
            return None;
        }
        if stage == Stage::Card && going.is_none() {
            return None;
        }
        if stage == Stage::Idle && going.is_none() {
            return None;
        }
        if let Some(going) = going {
            return Some(self.going_line(&going, cx));
        }
        let (text, state) = self.news_told(cx)?;
        let palette = Palette::get(cx);
        let waits = self.news_waits(cx);
        let later = Self::answer("news-later", t!("Later"), cx, |shell, _, cx| {
            cx.stop_propagation();
            shell.put_off_news(cx);
        });
        let go = Self::answer("news-go", t!("Go through them"), cx, |shell, window, cx| {
            cx.stop_propagation();
            shell.start_going(window, cx);
        });
        let line = Self::strip(state, text.into(), cx).id("news").cursor_pointer();
        let line = if waits { line.bg(palette.waiting) } else { line };
        let line = line.child(later).child(go);
        let line = if waits {
            line.hover(|style| style.bg(palette.waiting_hover))
        } else {
            line.hover(|style| style.bg(palette.hover))
        };
        Some(line.on_click(cx.listener(|shell, _, window, cx| shell.show_news(window, cx))).into_any_element())
    }

    fn going_line(&self, going: &Going, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        if going.is_finished() {
            let text = self.going_words(going, cx);
            let close = Self::answer("news-close", t!("Close"), cx, |shell, _, cx| {
                cx.stop_propagation();
                shell.dismiss_reminder(cx);
            });
            let line = Self::strip(NodeState::Done, text.into(), cx).id("news").child(close);
            let line = if self.can_merge(cx) {
                let order = Self::answer("news-merges", t!("Show the order of merges"), cx, |shell, window, cx| {
                    cx.stop_propagation();
                    shell.dismiss_reminder(cx);
                    shell.open_tab(Content::Merges, window, cx);
                });
                line.child(order)
            } else {
                line
            };
            return line.into_any_element();
        }
        let current = going.current().cloned();
        let (state, waits) = match &current {
            Some(entry) => {
                let (state, _, waits) = self.entry_words(entry, cx);
                if going.is_over() { (NodeState::Unknown, false) } else { (state, waits) }
            }
            None => (NodeState::Unknown, false),
        };
        let text = self.going_words(going, cx);
        let later = Self::answer("news-later", t!("Later"), cx, |shell, _, cx| {
            cx.stop_propagation();
            shell.put_off_news(cx);
        });
        let list = Self::answer("news-list", t!("List"), cx, |shell, window, cx| {
            cx.stop_propagation();
            shell.show_news(window, cx);
        });
        let next = Self::answer("news-next", t!("Next"), cx, |shell, window, cx| {
            cx.stop_propagation();
            shell.next_news(window, cx);
        });
        let line = Self::strip(state, text.into(), cx).id("news").cursor_pointer();
        let line = if waits { line.bg(palette.waiting) } else { line };
        let line = line.child(later).child(list).child(next);
        let line = if waits {
            line.hover(|style| style.bg(palette.waiting_hover))
        } else {
            line.hover(|style| style.bg(palette.hover))
        };
        line.on_click(cx.listener(|shell, _, window, cx| shell.next_news(window, cx))).into_any_element()
    }

    fn can_merge(&self, cx: &App) -> bool {
        let store = self.store.read(cx);
        let outcomes = self.outcomes.read(cx);
        let Some(selected) = store.selected() else { return false };
        store.state.workspaces.iter().any(|workspace| {
            workspace.project == selected.project
                && !workspace.is_main
                && workspace.present
                && outcomes.digest(&workspace.id).and_then(|digest| digest.review_scope()).is_some()
        })
    }

    /// The card over the upper right of the terminal. It is no dialog: no keyboard, no dim ground, no change of layout.
    pub(crate) fn news_card(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let store = self.store.read(cx);
        if store.attendance.stage() != Stage::Card {
            return None;
        }
        let rows = self.news_rows(cx);
        if rows.is_empty() {
            return None;
        }
        let palette = Palette::get(cx);
        let title = self.news_told(cx).map(|(text, _)| text)?;
        let shown: Vec<_> = rows
            .iter()
            .take(ON_CARD)
            .map(|row| {
                let (state, what, _) = self.told(row, cx);
                let task = self.task_of(row, cx);
                (state, task, what)
            })
            .collect();
        let more = rows.len().saturating_sub(shown.len());
        let later = Self::answer("card-later", t!("Later"), cx, |shell, _, cx| {
            cx.stop_propagation();
            shell.put_off_news(cx);
        });
        let go = Self::answer("card-go", t!("Go through them"), cx, |shell, window, cx| {
            cx.stop_propagation();
            shell.start_going(window, cx);
        });
        let entries = shown.into_iter().map(|(state, task, what)| {
            let row = div().flex().items_center().gap(dp(8.0)).min_w_0();
            let text = div().flex_1().min_w_0().flex().flex_col();
            row.child(palette.mark(state)).child(
                text.child(div().truncate().child(task))
                    .child(div().truncate().text_size(theme::SMALL).text_color(palette.dim).child(what)),
            )
        });
        let more = (more > 0)
            .then(|| div().text_size(theme::SMALL).text_color(palette.dim).child(t!("{count} more", count = more)));
        let card = div()
            .id("news-card")
            .occlude()
            .absolute()
            .top(dp(10.0))
            .right(dp(10.0))
            .w(dp(320.0))
            .max_w(relative(0.9))
            .flex()
            .flex_col()
            .gap(dp(8.0))
            .p(dp(14.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.line)
            .rounded(theme::ROUND_LARGE)
            .shadow_lg()
            .text_size(theme::BODY)
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .children(entries)
            .children(more)
            .child(div().flex().justify_end().gap(dp(8.0)).pt(dp(2.0)).child(later).child(go));
        if self.moves() {
            let animation = Animation::new(std::time::Duration::from_millis(180)).with_easing(ease_out_quint());
            Some(
                card.with_animation("news-card-in", animation, |card, delta| card.top(px(10.0 - 8.0 * (1.0 - delta))))
                    .into_any_element(),
            )
        } else {
            Some(card.into_any_element())
        }
    }

    pub(crate) fn news_sheet(&self, list: &NewsList, high: Pixels, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let news = self.listed(cx);
        let is_empty = news.is_empty();
        let title = store.attendance.time_away().map_or_else(
            || t!("What you have not looked at").to_owned(),
            |time| t!("While you were away for {time}", time = time_away(time)),
        );
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last_group: Option<NewsGroup> = None;
        for (at, entry) in news.iter().enumerate() {
            if last_group != Some(entry.group) {
                last_group = Some(entry.group);
                rows.push(
                    div()
                        .px(dp(8.0))
                        .pt(dp(8.0))
                        .pb(dp(2.0))
                        .text_size(theme::SMALL)
                        .text_color(palette.dim)
                        .child(entry.group.title())
                        .into_any_element(),
                );
            }
            let id = entry.id();
            let text = entry.action.label();
            let row_ref = entry.row.clone();
            let button = div()
                .id(SharedString::from(format!("news-action-{at}")))
                .flex_none()
                .px(dp(8.0))
                .py(dp(3.0))
                .border_1()
                .border_color(palette.line)
                .rounded(theme::ROUND)
                .text_size(theme::SMALL)
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .child(text)
                .on_click(cx.listener(move |shell, _, window, cx| {
                    cx.stop_propagation();
                    shell.open_from_list(row_ref.clone(), window, cx);
                }));
            let row_id = entry.row.clone();
            let row = div()
                .id(("news", at))
                .flex()
                .items_center()
                .gap(dp(8.0))
                .px(dp(8.0))
                .py(dp(5.0))
                .rounded(theme::ROUND)
                .cursor_pointer()
                .map(|line| {
                    let is_chosen = list.chosen.as_ref() == Some(&id);
                    if is_chosen { line.bg(palette.selected) } else { line.hover(|style| style.bg(palette.hover)) }
                })
                .child(palette.mark(entry.state))
                .child(
                    div().flex_1().min_w_0().flex().flex_col().child(div().truncate().child(entry.task.clone())).child(
                        div().truncate().text_size(theme::SMALL).text_color(palette.dim).child(entry.what.clone()),
                    ),
                )
                .child(
                    div()
                        .max_w(dp(150.0))
                        .min_w_0()
                        .truncate()
                        .text_size(theme::SMALL)
                        .text_color(palette.dim)
                        .child(entry.place.clone()),
                )
                .child(
                    div()
                        .min_w(dp(32.0))
                        .flex_none()
                        .whitespace_nowrap()
                        .text_right()
                        .text_size(theme::SMALL)
                        .text_color(palette.dim)
                        .children(entry.since.map(|since| crate::sidebar::ago(since, now()))),
                )
                .child(button)
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.open_from_list(row_id.clone(), window, cx);
                }));
            rows.push(row.into_any_element());
        }
        let rows = div()
            .id("news-list")
            .flex()
            .flex_col()
            .max_h(high)
            .overflow_y_scroll()
            .track_scroll(&list.scroll)
            .children(rows);
        let seen = self.button("seen", t!("Mark all as seen"), false, cx);
        let seen = seen.on_click(cx.listener(|shell, _, window, cx| {
            shell.news_failed = None;
            shell.store.update(cx, Store::see_all_news);
            shell.dismiss(window, cx);
        }));
        let close = self.button("close", t!("Close"), is_empty, cx);
        let close = close.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx)));
        let chosen_label = list
            .chosen
            .as_ref()
            .and_then(|id| news.iter().find(|entry| &entry.id() == id))
            .map_or(t!("Open"), |entry| entry.action.label());
        let open = self.button("open", chosen_label, true, cx);
        let open = open.on_click(cx.listener(|shell, _, window, cx| shell.accept_news(window, cx)));
        let buttons = div().flex().justify_end().gap(dp(8.0)).pt(dp(6.0));
        let buttons = match is_empty {
            true => buttons.child(close),
            false => buttons.child(seen).child(div().flex_1()).child(close).child(open),
        };
        Self::sheet(title)
            .map(|sheet| match is_empty {
                true => sheet.child(div().text_color(palette.dim).child(t!("Nothing that you have not looked at."))),
                false => sheet.child(rows),
            })
            .child(buttons)
            .into_any_element()
    }
}
