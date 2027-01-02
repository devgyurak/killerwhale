//! What the user is told when they come back, and what they have looked at since then.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::absence::{Event, LookedAt, Presence, Sign, Subject, What};
use crate::agent::{Activity, Agent, Need};
use crate::id::{AgentId, WorkspaceId};
use crate::orchestration::Decision;
use crate::project::Millis;

/// The user was away, and is there again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Homecoming {
    since: Millis,
    back: Millis,
    /// GitHub is asked only while the user is there, so what it tells the first time has happened before.
    heard: BTreeMap<WorkspaceId, Millis>,
}

impl Homecoming {
    fn is_about(&self, event: &Event) -> bool {
        let is_late = || self.heard.get(&event.workspace).is_none_or(|heard| event.at <= *heard);
        event.at <= self.back || (matches!(event.subject, Subject::Pull(_)) && is_late())
    }
}

/// How long after the return the card stays while the user goes on typing.
pub const CARD_TIME: Millis = 10_000;

/// The form in which a return is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// No return is being shown.
    #[default]
    Idle,
    /// Just back: the card over the terminal.
    Card,
    /// At work: the line above the terminals.
    Line,
    /// Put off: the count at the top of the sidebar.
    PutOff,
}

/// One entry of what was told on return.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    Event(Event),
    /// Nobody knows what has become of the pull request of this worktree.
    Unknown(WorkspaceId),
}

impl Entry {
    pub fn workspace(&self) -> &WorkspaceId {
        match self {
            Self::Event(event) => &event.workspace,
            Self::Unknown(workspace) => workspace,
        }
    }

    /// Whether two entries are the same result, even when a completion moved to another worktree.
    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Event(one), Self::Event(other)) => one.same_result(other),
            _ => self == other,
        }
    }
}

/// The most steps a walk keeps in its saved list.
const MOST_STEPS: usize = 1000;

/// Going through the entries one after the other, from a snapshot of what was told on return.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Going {
    entries: Vec<Entry>,
    /// Which entries were opened, or left behind when they were already over or skipped.
    done: Vec<bool>,
    /// Entries left behind only for the current walk, such as after a failed question.
    #[serde(default)]
    skipped: Vec<bool>,
    /// The current entry was already over when it was opened.
    is_over: bool,
}

impl Going {
    pub fn new(entries: Vec<Entry>) -> Self {
        let done = vec![false; entries.len()];
        let skipped = vec![false; entries.len()];
        let mut going = Self { entries, done, skipped, is_over: false };
        going.cap();
        going
    }

    fn cap(&mut self) {
        self.fit();
        while self.entries.len() > MOST_STEPS {
            if !self.drop_oldest_handled() {
                break;
            }
        }
        if self.entries.len() > MOST_STEPS {
            self.entries.truncate(MOST_STEPS);
            self.done.truncate(MOST_STEPS);
            self.skipped.truncate(MOST_STEPS);
        }
    }

    fn fit(&mut self) {
        if self.done.len() < self.entries.len() {
            self.done.resize(self.entries.len(), false);
        }
        if self.skipped.len() < self.entries.len() {
            self.skipped.resize(self.entries.len(), false);
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The first entry that was not opened or left behind yet.
    fn outstanding(&self) -> Option<usize> {
        (0..self.entries.len()).find(|at| !self.done.get(*at).copied().unwrap_or(false))
    }

    /// The number of the entry that is next, from one.
    pub fn position(&self) -> Option<usize> {
        self.outstanding().map(|at| at + 1)
    }

    pub fn current(&self) -> Option<&Entry> {
        self.entries.get(self.outstanding()?)
    }

    pub fn is_over(&self) -> bool {
        self.is_over
    }

    /// There is nothing left to go through.
    pub fn is_finished(&self) -> bool {
        self.outstanding().is_none()
    }

    /// The current entry was no longer there when it was opened. The next step goes on.
    pub fn mark_over(&mut self) -> bool {
        if self.current().is_none() {
            return false;
        }
        self.is_over = true;
        true
    }

    /// Marks this entry as over when it is the current one, and as handled when it is a later one.
    pub fn mark_over_entry(&mut self, entry: &Entry) -> bool {
        let is_current = self.current().is_some_and(|current| current.same(entry));
        if is_current {
            self.is_over = true;
            return true;
        }
        let Some(at) = self.entries.iter().position(|own| own.same(entry)) else {
            return false;
        };
        self.fit();
        self.done[at] = true;
        self.skipped[at] = false;
        true
    }

    /// The current entry was opened, or one that was over is left behind.
    pub fn advance(&mut self) {
        if let Some(at) = self.outstanding() {
            self.fit();
            self.done[at] = true;
            self.skipped[at] = false;
        }
        self.is_over = false;
    }

    /// Leaves the current entry behind for this walk without opening it or marking it over.
    pub fn skip(&mut self) {
        if let Some(at) = self.outstanding() {
            self.fit();
            self.done[at] = true;
            self.skipped[at] = true;
        }
        self.is_over = false;
    }

    /// Leaves this exact entry behind for this walk without opening it.
    pub fn skip_entry(&mut self, entry: &Entry) -> bool {
        let Some(at) = self.entries.iter().position(|own| own.same(entry)) else {
            return false;
        };
        let was_current = self.outstanding() == Some(at);
        self.fit();
        self.done[at] = true;
        self.skipped[at] = true;
        if was_current {
            self.is_over = false;
        }
        true
    }

    /// How many entries were skipped for this walk.
    pub fn skipped_count(&self) -> usize {
        self.skipped
            .iter()
            .enumerate()
            .filter(|(at, skipped)| **skipped && self.done.get(*at).copied().unwrap_or(false))
            .count()
    }

    /// An entry was opened from somewhere else. It counts as opened; going on continues at the first outstanding one.
    pub fn went_to(&mut self, entry: &Entry) {
        if let Some(at) = self.entries.iter().position(|own| own.same(entry)) {
            self.fit();
            let was_current = self.outstanding() == Some(at);
            self.done[at] = true;
            self.skipped[at] = false;
            if was_current {
                self.is_over = false;
            }
        }
    }

    /// Entries that were not opened or left behind yet.
    pub fn left(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(at, _)| !self.done.get(*at).copied().unwrap_or(false))
            .map(|(_, entry)| entry)
    }

    /// Entries that were already handled.
    pub fn done(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(at, _)| self.done.get(*at).copied().unwrap_or(false))
            .map(|(_, entry)| entry)
    }

    /// Entries that were opened or left behind as over, not merely skipped for this walk.
    pub fn handled(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(at, _)| {
                self.done.get(*at).copied().unwrap_or(false) && !self.skipped.get(*at).copied().unwrap_or(false)
            })
            .map(|(_, entry)| entry)
    }

    /// Entries left behind only for this walk, to be offered again later.
    pub fn skipped(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(at, _)| {
                self.done.get(*at).copied().unwrap_or(false) && self.skipped.get(*at).copied().unwrap_or(false)
            })
            .map(|(_, entry)| entry)
    }

    fn forget_missing(
        &mut self,
        events: &[Event],
        agents: &BTreeMap<AgentId, WorkspaceId>,
        is_there: &impl Fn(&WorkspaceId) -> bool,
    ) -> bool {
        let mut changed = false;
        for at in 0..self.entries.len() {
            let workspace = match &self.entries[at] {
                Entry::Event(event) => Attendance::resolve_event(event, events, agents).workspace,
                Entry::Unknown(id) => id.clone(),
            };
            if is_there(&workspace) {
                continue;
            }
            let was_current = self.outstanding() == Some(at);
            self.fit();
            if !self.done[at] || self.skipped[at] {
                self.done[at] = true;
                self.skipped[at] = false;
                changed = true;
            }
            if was_current {
                self.is_over = false;
            }
        }
        changed
    }

    /// Removes the oldest handled step that was not skipped, to make room for another saved step.
    fn drop_oldest_handled(&mut self) -> bool {
        let Some(at) = (0..self.entries.len()).find(|at| {
            self.done.get(*at).copied().unwrap_or(false) && !self.skipped.get(*at).copied().unwrap_or(false)
        }) else {
            return false;
        };
        self.entries.remove(at);
        if at < self.done.len() {
            self.done.remove(at);
        }
        if at < self.skipped.len() {
            self.skipped.remove(at);
        }
        true
    }

    fn make_room(&mut self) -> bool {
        self.fit();
        while self.entries.len() >= MOST_STEPS {
            if !self.drop_oldest_handled() {
                return false;
            }
        }
        true
    }

    fn trim(&mut self) -> bool {
        self.fit();
        let mut removed = false;
        while self.entries.len() > MOST_STEPS {
            if !self.drop_oldest_handled() {
                break;
            }
            removed = true;
        }
        removed
    }

    /// Adds entries that came after the snapshot, at the end.
    pub fn extend(&mut self, entries: impl IntoIterator<Item = Entry>) {
        for entry in entries {
            if !self.entries.iter().any(|own| own.same(&entry)) && self.make_room() {
                self.entries.push(entry);
                self.done.push(false);
                self.skipped.push(false);
            }
        }
        self.trim();
    }

    /// Adds late entries, replacing an unopened step for the same agent or decision with its newer event.
    pub fn extend_late(&mut self, entries: impl IntoIterator<Item = Entry>) -> bool {
        let mut changed = false;
        self.fit();
        for entry in entries {
            if self.entries.iter().any(|own| own.same(&entry)) {
                continue;
            }
            let replacement = match &entry {
                Entry::Event(new) if matches!(new.subject, Subject::Agent(_) | Subject::Decision(_)) => {
                    self.entries.iter().enumerate().find_map(|(at, own)| {
                        let is_skipped = self.skipped.get(at).copied().unwrap_or(false);
                        let is_done = self.done.get(at).copied().unwrap_or(false);
                        match own {
                            Entry::Event(old)
                                if old.subject == new.subject && new.at >= old.at && (!is_done || is_skipped) =>
                            {
                                Some(at)
                            }
                            _ => None,
                        }
                    })
                }
                _ => None,
            };
            if let Some(at) = replacement {
                self.entries[at] = entry;
                self.fit();
                self.done[at] = false;
                self.skipped[at] = false;
                if self.outstanding() == Some(at) {
                    self.is_over = false;
                }
            } else if self.make_room() {
                self.entries.push(entry);
                self.done.push(false);
                self.skipped.push(false);
            } else {
                continue;
            }
            changed = true;
        }
        changed |= self.trim();
        changed
    }
}

/// What the window keeps about a return, also while it is closed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reminder {
    pub stage: Stage,
    /// What the return told and what was not looked at yet, while it is put off.
    pub told: Vec<Event>,
    /// Pull requests that were told as not known yet, while it is put off.
    #[serde(default)]
    pub told_unknown: Vec<WorkspaceId>,
    pub going: Option<Going>,
    /// Entries already left behind as over, so they do not come back after a restart.
    #[serde(default)]
    pub over: Vec<Event>,
}

/// The user at their window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attendance {
    presence: Presence,
    home: Option<Homecoming>,
    /// Of the worktree that was in the window when the user came back. It stays until they open it by themselves. The daemon
    /// hears of it only then, so that it is still told when the window ends before.
    kept: Vec<Event>,
    /// What they have looked at without opening the worktree it belongs to.
    known: Vec<Event>,
    /// Until when they have looked at each worktree.
    seen: BTreeMap<WorkspaceId, Millis>,
    /// Which live results were in the state when a worktree was opened, to tell a moved result from one seen there.
    seen_events: BTreeMap<WorkspaceId, Vec<Event>>,
    /// Put-off unknown pull requests that GitHub answered before the daemon's state arrived, with the needed state
    /// revision.
    answered_pulls: Vec<(WorkspaceId, u64)>,
    reminder: Reminder,
}

impl Attendance {
    /// `last_input` is from before the window was started. Says whether the user comes back with that.
    pub fn resume(&mut self, last_input: Option<Millis>, now: Millis) -> bool {
        let since = self.presence.resume(last_input, now);
        self.come_home(since, now)
    }

    pub fn last_input(&self) -> Option<Millis> {
        self.presence.last_input()
    }

    pub fn is_there(&self, now: Millis) -> bool {
        self.presence.is_there(now)
    }

    pub fn is_front(&self) -> bool {
        self.presence.is_front()
    }

    /// Says whether the user comes back with that.
    pub fn note(&mut self, sign: Sign, now: Millis) -> bool {
        let since = self.presence.note(sign, now);
        self.forget_later_than(now);
        self.come_home(since, now)
    }

    /// The clock was set back since then, and that says nothing about what happens from now on.
    fn forget_later_than(&mut self, now: Millis) {
        self.seen.retain(|_, seen| *seen <= now);
        self.seen_events.retain(|id, _| self.seen.contains_key(id));
    }

    fn come_home(&mut self, since: Option<Millis>, now: Millis) -> bool {
        let Some(since) = since else { return false };
        let previous = std::mem::take(&mut self.reminder);
        let mut told = previous.told;
        let mut told_unknown = previous.told_unknown;
        if let Some(going) = &previous.going {
            let handled: Vec<&Event> = going
                .handled()
                .filter_map(|entry| match entry {
                    Entry::Event(event) => Some(event),
                    Entry::Unknown(_) => None,
                })
                .collect();
            told.retain(|own| !handled.iter().any(|event| Self::is_same(event, own)));
            for entry in going.left().chain(going.skipped()) {
                match entry {
                    Entry::Event(event) => {
                        let is_known = self.known.iter().any(|own| Self::is_same(own, event))
                            || Self::superseded_in(&self.known, event);
                        let is_told = told.iter().any(|own| Self::is_same(own, event));
                        if !is_known && !is_told {
                            told.push(event.clone());
                        }
                    }
                    Entry::Unknown(workspace) => {
                        if !told_unknown.contains(workspace) {
                            told_unknown.push(workspace.clone());
                        }
                    }
                }
            }
        }
        self.home = Some(Homecoming { since, back: now, heard: BTreeMap::new() });
        self.reminder = Reminder { stage: Stage::Card, told, told_unknown, going: None, over: previous.over };
        true
    }

    /// The form in which the return is shown.
    pub fn stage(&self) -> Stage {
        self.reminder.stage
    }

    pub fn reminder(&self) -> &Reminder {
        &self.reminder
    }

    fn carry(&mut self, told: Vec<Event>, unknown: Vec<WorkspaceId>) {
        for event in told {
            let is_known = self.known.iter().any(|own| Self::is_same(own, &event));
            let is_told = self.reminder.told.iter().any(|own| Self::is_same(own, &event));
            if !is_known && !is_told {
                self.reminder.told.push(event);
            }
        }
        for workspace in unknown {
            if !self.reminder.told_unknown.contains(&workspace) {
                self.reminder.told_unknown.push(workspace);
            }
        }
    }

    /// Keeps the return that the window had not yet reported as started.
    fn ensure_home(&mut self, now: Millis) {
        if self.home.is_none() {
            let since = self.presence.last_input().unwrap_or(now).min(now);
            self.home = Some(Homecoming { since, back: now, heard: BTreeMap::new() });
        }
    }

    /// Shows a card even when the window had not yet reported that it is in front.
    fn ensure_card(&mut self, now: Millis) {
        self.ensure_home(now);
        if self.reminder.stage == Stage::Idle {
            self.reminder.stage = Stage::Card;
        }
    }

    /// Takes over what the window had kept when it was closed, and whether it still applies. Tells whether saved
    /// questions that are no longer asked were dropped from a resulting card.
    pub fn restore(&mut self, saved: Reminder, events: &[Event], now: Millis) -> bool {
        self.restore_in(saved, events, now, None)
    }

    /// The same, with the agents and open decisions that say whether a told question still waits.
    pub fn restore_with(
        &mut self,
        saved: Reminder,
        events: &[Event],
        agents: &[Agent],
        decisions: &[Decision],
        now: Millis,
    ) -> bool {
        self.restore_in(saved, events, now, Some((agents, decisions)))
    }

    fn restore_in(
        &mut self,
        saved: Reminder,
        events: &[Event],
        now: Millis,
        current: Option<(&[Agent], &[Decision])>,
    ) -> bool {
        self.restore_saved(saved, events, now);
        self.reminder.stage == Stage::Card && self.drop_answered(events, current)
    }

    fn restore_saved(&mut self, saved: Reminder, events: &[Event], now: Millis) {
        for event in &saved.over {
            if !Self::has_same(&self.known, event) {
                self.known.push(event.clone());
            }
        }
        self.reminder.over = saved.over.clone();
        let fresh = self.news(events);
        let is_front = self.presence.is_front();
        match saved.stage {
            Stage::PutOff => {
                let has_new = fresh.iter().any(|event| !saved.told.iter().any(|own| Self::is_same(own, event)));
                if has_new {
                    self.carry(saved.told, saved.told_unknown);
                    self.ensure_card(now);
                    if is_front {
                        self.presence.arrived(now);
                    }
                    return;
                }
                if saved.told.is_empty() && saved.told_unknown.is_empty() {
                    return;
                }
                let going = saved.going.map(|mut going| {
                    going.cap();
                    going
                });
                self.reminder = Reminder {
                    stage: Stage::PutOff,
                    told: saved.told,
                    told_unknown: saved.told_unknown,
                    going,
                    over: saved.over,
                };
                // A window opened again is a return: GitHub is asked with priority while the list stays put off.
                self.ensure_home(now);
                if is_front {
                    self.presence.arrived(now);
                }
            }
            Stage::Card => {
                let carried = !saved.told.is_empty() || !saved.told_unknown.is_empty();
                self.carry(saved.told, saved.told_unknown);
                if carried {
                    self.ensure_card(now);
                    if is_front {
                        self.presence.arrived(now);
                    }
                }
            }
            Stage::Line => {
                let Some(mut going) = saved.going.clone() else {
                    let carried = !saved.told.is_empty() || !saved.told_unknown.is_empty();
                    self.carry(saved.told, saved.told_unknown);
                    if carried {
                        self.ensure_card(now);
                        if is_front {
                            self.presence.arrived(now);
                        }
                    }
                    return;
                };
                going.cap();
                if going.is_empty() {
                    let carried = !saved.told.is_empty() || !saved.told_unknown.is_empty();
                    self.carry(saved.told, saved.told_unknown);
                    if carried {
                        self.ensure_card(now);
                        if is_front {
                            self.presence.arrived(now);
                        }
                    }
                    return;
                }
                if going.is_finished() {
                    let handled: Vec<Entry> = going.handled().cloned().collect();
                    let done: Vec<Event> = handled
                        .iter()
                        .filter_map(|entry| match entry {
                            Entry::Event(event) => Some(
                                events
                                    .iter()
                                    .find(|live| Self::is_same(live, event))
                                    .cloned()
                                    .unwrap_or_else(|| event.clone()),
                            ),
                            Entry::Unknown(_) => None,
                        })
                        .collect();
                    for event in done {
                        if !Self::has_same(&self.known, &event) {
                            self.known.push(event);
                        }
                    }
                    let is_handled = |event: &Event| {
                        handled.iter().any(|entry| match entry {
                            Entry::Event(own) => {
                                own.same_result(event)
                                    || matches!(event.subject, Subject::Agent(_) | Subject::Decision(_))
                                        && own.subject == event.subject
                                        && own.at >= event.at
                            }
                            Entry::Unknown(_) => false,
                        })
                    };
                    let mut told: Vec<Event> = saved.told.into_iter().filter(|event| !is_handled(event)).collect();
                    let mut has_news = !told.is_empty();
                    let handled_unknown: Vec<WorkspaceId> = handled
                        .iter()
                        .filter_map(|entry| match entry {
                            Entry::Unknown(workspace) => Some(workspace.clone()),
                            Entry::Event(_) => None,
                        })
                        .collect();
                    let mut told_unknown: Vec<WorkspaceId> =
                        saved.told_unknown.into_iter().filter(|id| !handled_unknown.contains(id)).collect();
                    has_news |= !told_unknown.is_empty();
                    for entry in going.skipped() {
                        match entry {
                            Entry::Event(event) if !is_handled(event) && !self.skipped_is_superseded(event, events) => {
                                told.push(event.clone());
                            }
                            Entry::Event(_) => {}
                            Entry::Unknown(workspace) if !told_unknown.contains(workspace) => {
                                told_unknown.push(workspace.clone());
                            }
                            Entry::Unknown(_) => {}
                        }
                    }
                    has_news |= !told.is_empty()
                        || !told_unknown.is_empty()
                        || fresh.iter().any(|event| !is_handled(event) && !Self::has_same(&self.known, event));
                    self.carry(told, told_unknown);
                    if has_news {
                        self.ensure_card(now);
                    } else {
                        self.ensure_home(now);
                    }
                    if is_front {
                        self.presence.arrived(now);
                    }
                    return;
                }
                let in_snapshot = |event: &Event| {
                    going.entries().iter().any(|entry| matches!(entry, Entry::Event(own) if own.same_result(event)))
                };
                let snapshot_entries = going.entries().to_vec();
                let superseded = |event: &Event| {
                    matches!(event.subject, Subject::Agent(_) | Subject::Decision(_))
                        && snapshot_entries.iter().any(|entry| {
                            matches!(entry, Entry::Event(own)
                                if own.subject == event.subject
                                    && own.at >= event.at
                                    && !Self::is_same(own, event))
                        })
                };
                let carried: Vec<_> = saved
                    .told
                    .into_iter()
                    .filter(|event| !Self::has_same(&self.known, event) && !in_snapshot(event) && !superseded(event))
                    .map(Entry::Event)
                    .collect();
                let carried_unknown: Vec<_> = saved
                    .told_unknown
                    .into_iter()
                    .filter(|workspace| {
                        !going.entries().iter().any(|entry| entry.same(&Entry::Unknown(workspace.clone())))
                    })
                    .map(Entry::Unknown)
                    .collect();
                let extra: Vec<_> =
                    fresh.iter().filter(|event| !in_snapshot(event)).cloned().map(Entry::Event).collect();
                going.extend_late(carried);
                going.extend(carried_unknown);
                going.extend_late(extra);
                let done: Vec<Event> = going
                    .handled()
                    .filter_map(|entry| match entry {
                        Entry::Event(event) => Some(
                            events
                                .iter()
                                .find(|live| Self::is_same(live, event))
                                .cloned()
                                .unwrap_or_else(|| event.clone()),
                        ),
                        Entry::Unknown(_) => None,
                    })
                    .collect();
                for event in done {
                    if !Self::has_same(&self.known, &event) {
                        self.known.push(event);
                    }
                }
                if going.is_over()
                    && let Some(Entry::Event(event)) = going.current()
                {
                    let event =
                        events.iter().find(|live| Self::is_same(live, event)).cloned().unwrap_or_else(|| event.clone());
                    if !Self::has_same(&self.known, &event) {
                        self.known.push(event);
                    }
                }
                let mut told = Vec::new();
                let mut told_unknown = Vec::new();
                for entry in going.skipped() {
                    match entry {
                        Entry::Event(event)
                            if !Self::has_same(&self.known, event)
                                && !Self::superseded_in(&self.known, event)
                                && !superseded(event) =>
                        {
                            told.push(event.clone());
                        }
                        Entry::Event(_) => {}
                        Entry::Unknown(workspace) => told_unknown.push(workspace.clone()),
                    }
                }
                self.reminder.stage = Stage::Line;
                self.reminder.going = Some(going);
                self.reminder.told = told;
                self.reminder.told_unknown = told_unknown;
                self.ensure_home(now);
                if is_front {
                    self.presence.arrived(now);
                }
            }
            Stage::Idle => {}
        }
    }

    /// The user goes on typing, or does something else in the window. After a while the card gives way to the line.
    pub fn touch(&mut self, now: Millis) -> bool {
        if self.reminder.stage != Stage::Card {
            return false;
        }
        let Some(back) = self.back() else { return false };
        if now >= back && now - back < CARD_TIME {
            return false;
        }
        self.reminder.stage = Stage::Line;
        true
    }

    /// The return is shown as the line above the terminals from now on, also when a walk starts while idle.
    pub fn show_line(&mut self) {
        self.reminder.stage = Stage::Line;
    }

    /// Starts going through the current entries one after the other.
    pub fn begin_going(&mut self, entries: Vec<Entry>) {
        self.show_line();
        self.reminder.going = Some(Going::new(entries));
    }

    /// Remembers that an entry was opened from somewhere else. Entries that came in meanwhile join the walk first, so
    /// that acknowledging a worktree cannot drop them before they were told.
    pub fn opened_entry(&mut self, entries: Vec<Entry>, entry: &Entry) {
        self.show_line();
        match &mut self.reminder.going {
            Some(going) => {
                going.extend(entries);
                going.went_to(entry);
            }
            None => {
                let mut going = Going::new(entries);
                going.went_to(entry);
                self.reminder.going = Some(going);
            }
        }
    }

    pub fn going(&self) -> Option<&Going> {
        self.reminder.going.as_ref()
    }

    pub fn going_mut(&mut self) -> Option<&mut Going> {
        self.reminder.going.as_mut()
    }

    /// How long the user was away, as long as they want to be told.
    pub fn time_away(&self) -> Option<Millis> {
        if self.reminder.stage == Stage::PutOff {
            return None;
        }
        self.home.as_ref().map(|home| home.back.saturating_sub(home.since))
    }

    /// When the user came back, as long as they want to be told.
    pub fn back(&self) -> Option<Millis> {
        self.home.as_ref().map(|home| home.back)
    }

    /// Whether the worktree opening already saw this result. One that was in another worktree then moved here later
    /// was not seen by that opening; one nobody knew of then counts as seen there.
    fn open_saw(&self, workspace: &WorkspaceId, event: &Event) -> bool {
        let Some(events) = self.seen_events.get(workspace) else { return true };
        match events.iter().find(|own| Self::is_same(own, event)) {
            Some(own) => own.workspace == *workspace,
            None => true,
        }
    }

    fn is_unseen(&self, event: &Event) -> bool {
        if Self::has_same(&self.known, event) {
            return false;
        }
        match self.seen.get(&event.workspace) {
            None => true,
            Some(seen) if event.at > *seen => true,
            Some(_) => !self.open_saw(&event.workspace, event),
        }
    }

    /// The user does something with a worktree before them. Gives what the daemon has to hear of: only what is there, because
    /// something from the absence may be told only later.
    pub fn look(&mut self, workspace: &WorkspaceId, events: &[Event], until: Millis) -> Option<LookedAt> {
        // An answered question, and a check that has passed since then, are no news any more.
        self.kept.retain(|event| events.iter().any(|own| Self::is_same(event, own)));
        self.known.retain(|event| events.iter().any(|own| Self::is_same(event, own)));
        let is_new = |event: &&Event| {
            let is_own = event.workspace == *workspace && event.at <= until;
            is_own && self.is_unseen(event) && !Self::has_same(&self.kept, event)
        };
        let is_told = |event: &Event| match self.reminder.stage {
            Stage::PutOff => self.reminder.told.iter().any(|own| Self::is_same(own, event)),
            _ => self.home.as_ref().is_some_and(|home| home.is_about(event)),
        };
        let (kept, over): (Vec<_>, Vec<_>) = events.iter().filter(is_new).cloned().partition(is_told);
        self.kept.extend(kept);
        self.know(over)
    }

    /// The user has opened a worktree. A moved result belongs to the worktree it is in now.
    pub fn open(&mut self, workspace: &WorkspaceId, events: &[Event], now: Millis) {
        self.open_with(workspace, events, &BTreeMap::new(), now);
    }

    /// The same, with where each agent works now, for completions the daemon has already replaced.
    pub fn open_with(
        &mut self,
        workspace: &WorkspaceId,
        events: &[Event],
        agents: &BTreeMap<AgentId, WorkspaceId>,
        now: Millis,
    ) {
        let effective = |event: &Event| Self::resolve_event(event, events, agents).workspace;
        self.kept.retain(|event| effective(event) != *workspace);
        self.seen.insert(workspace.clone(), now);
        self.seen_events.insert(workspace.clone(), events.to_vec());
        self.reminder.told.retain(|event| effective(event) != *workspace);
        self.reminder.told_unknown.retain(|id| id != workspace);
        self.settle_put_off();
    }

    fn settle_put_off(&mut self) {
        if self.reminder.stage == Stage::PutOff
            && self.reminder.told.is_empty()
            && self.reminder.told_unknown.is_empty()
        {
            self.reminder.stage = Stage::Idle;
            self.home = None;
        }
    }

    /// Drops put-off entries whose worktree is gone, then settles the put-off stage when nothing is left.
    pub fn forget_missing_workspaces(
        &mut self,
        events: &[Event],
        agents: &BTreeMap<AgentId, WorkspaceId>,
        workspaces: &[WorkspaceId],
    ) -> bool {
        let is_there = |id: &WorkspaceId| workspaces.iter().any(|own| own == id);
        let before_told = self.reminder.told.len();
        self.reminder.told.retain(|event| is_there(&Self::resolve_event(event, events, agents).workspace));
        let before_unknown = self.reminder.told_unknown.len();
        self.reminder.told_unknown.retain(is_there);
        let mut changed = before_told != self.reminder.told.len() || before_unknown != self.reminder.told_unknown.len();
        if let Some(going) = &mut self.reminder.going {
            changed |= going.forget_missing(events, agents, &is_there);
        }
        if changed {
            self.settle_put_off();
        }
        changed
    }

    /// The user has gone to this one, wherever it is shown. Gives what the daemon has to hear of.
    pub fn look_at(&mut self, subject: &Subject, events: &[Event]) -> Option<LookedAt> {
        let steps: Vec<Entry> = self
            .reminder
            .going
            .as_ref()
            .map(|going| {
                going
                    .entries()
                    .iter()
                    .filter(|entry| matches!(entry, Entry::Event(event) if event.subject == *subject))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if let Some(going) = &mut self.reminder.going {
            for step in steps {
                going.went_to(&step);
            }
        }
        let is_it =
            |event: &&Event| event.subject == *subject && (self.is_unseen(event) || Self::has_same(&self.kept, event));
        let looked = self.know(events.iter().filter(is_it).cloned().collect());
        let newest = events.iter().filter(|event| event.subject == *subject).map(|event| event.at).max();
        let before = self.reminder.told.len();
        match newest {
            Some(at) => self.reminder.told.retain(|own| !(own.subject == *subject && own.at <= at)),
            None => self.reminder.told.retain(|own| own.subject != *subject),
        }
        if self.reminder.told.len() != before {
            self.settle_put_off();
        }
        looked
    }

    fn is_same(one: &Event, other: &Event) -> bool {
        one.same_result(other)
    }

    fn has_same(list: &[Event], event: &Event) -> bool {
        list.iter().any(|own| Self::is_same(own, event))
    }

    fn superseded_in(list: &[Event], event: &Event) -> bool {
        matches!(event.subject, Subject::Agent(_) | Subject::Decision(_))
            && list.iter().any(|own| own.subject == event.subject && own.at >= event.at && !Self::is_same(own, event))
    }

    /// Whether a live event replaces this one: same agent or decision anywhere, or same place for other subjects.
    fn replaced_in(events: &[Event], event: &Event) -> bool {
        let is_anywhere = matches!(event.subject, Subject::Agent(_) | Subject::Decision(_));
        events.iter().any(|own| {
            own.subject == event.subject
                && (is_anywhere || own.workspace == event.workspace)
                && own.at >= event.at
                && !Self::is_same(own, event)
        })
    }

    /// Where an entry is shown and opened now, after its completion may have moved with its agent.
    pub fn entry_workspace(
        &self,
        entry: &Entry,
        events: &[Event],
        agents: &BTreeMap<AgentId, WorkspaceId>,
    ) -> WorkspaceId {
        match entry {
            Entry::Event(event) => Self::resolve_event(event, events, agents).workspace,
            Entry::Unknown(workspace) => workspace.clone(),
        }
    }

    fn skipped_is_superseded(&self, event: &Event, events: &[Event]) -> bool {
        Self::has_same(&self.known, event)
            || Self::superseded_in(&self.known, event)
            || Self::superseded_in(events, event)
    }

    fn resolve_event(event: &Event, events: &[Event], agents: &BTreeMap<AgentId, WorkspaceId>) -> Event {
        if let Some(live) = events.iter().find(|live| Self::is_same(live, event)) {
            return live.clone();
        }
        if let Subject::Agent(id) = &event.subject {
            let owned = agents.get(id).cloned().or_else(|| {
                events
                    .iter()
                    .find(|live| matches!(&live.subject, Subject::Agent(own) if own == id))
                    .map(|live| live.workspace.clone())
            });
            if let Some(workspace) = owned
                && workspace != event.workspace
            {
                return Event { workspace, ..event.clone() };
            }
        }
        event.clone()
    }

    /// The user has opened one exact entry. A newer event of the same subject stays unseen, and the event counts even
    /// when the same completion moved to another worktree with its agent or is no longer in the daemon's live list.
    pub fn look_at_event(&mut self, event: &Event, events: &[Event]) -> Option<LookedAt> {
        let is_it = |own: &Event| Self::is_same(own, event) && (self.is_unseen(own) || Self::has_same(&self.kept, own));
        let mut found: Vec<Event> = events.iter().filter(|own| is_it(own)).cloned().collect();
        if found.is_empty()
            && !events.iter().any(|own| Self::is_same(own, event))
            && (self.is_unseen(event) || Self::has_same(&self.kept, event))
        {
            found.push(event.clone());
        }
        self.kept.retain(|own| !Self::is_same(own, event));
        self.reminder.told.retain(|own| !Self::is_same(own, event));
        self.know(found)
    }

    /// The user does not want to look at any of what they are told. They do not know of anything else yet.
    pub fn see_all(&mut self, events: &[Event]) -> Option<LookedAt> {
        let all = if self.reminder.going.is_some() { self.unread(events) } else { self.news(events) };
        let over = std::mem::take(&mut self.reminder.over);
        self.home = None;
        self.reminder = Reminder { over, ..Reminder::default() };
        self.know(all)
    }

    fn know(&mut self, events: Vec<Event>) -> Option<LookedAt> {
        self.kept.retain(|event| !events.iter().any(|known| Self::is_same(event, known)));
        self.reminder.told.retain(|event| !events.iter().any(|known| Self::is_same(event, known)));
        self.settle_put_off();
        if let Some(going) = &mut self.reminder.going {
            for event in &events {
                going.went_to(&Entry::Event(event.clone()));
            }
        }
        self.known.extend(events.iter().cloned());
        (!events.is_empty()).then_some(LookedAt::These(events))
    }

    /// An entry that is over is handled here without telling the daemon that it was looked at.
    pub fn note_over(&mut self, event: &Event) {
        self.kept.retain(|own| !Self::is_same(own, event));
        self.reminder.told.retain(|own| !Self::is_same(own, event));
        if !self.known.iter().any(|own| Self::is_same(own, event)) {
            self.known.push(event.clone());
        }
        if !Self::has_same(&self.reminder.over, event) {
            if self.reminder.over.len() >= 1000 {
                self.reminder.over.remove(0);
            }
            self.reminder.over.push(event.clone());
        }
    }

    /// What has happened in a worktree before it was opened, and was told only after that.
    pub fn late(&mut self, events: &[Event], now: Millis) -> Vec<LookedAt> {
        self.forget_later_than(now);
        let has_kept = |id: &WorkspaceId| self.kept.iter().any(|event| event.workspace == *id);
        let mut late = Vec::new();
        for (id, until) in &self.seen {
            if has_kept(id) {
                continue;
            }
            let ones: Vec<Event> = events
                .iter()
                .filter(|event| {
                    event.workspace == *id
                        && event.at <= *until
                        && !Self::has_same(&self.known, event)
                        && self.open_saw(id, event)
                })
                .cloned()
                .collect();
            if !ones.is_empty() {
                late.push(LookedAt::These(ones));
            }
        }
        late
    }

    /// Later. What the return told stays in the sidebar until it was looked at. What happens later comes the next time.
    /// Entries the walk has not opened yet stay as well, even when their worktree was already opened through another one,
    /// unless a newer result says how the same thing is now.
    pub fn put_off(&mut self, events: &[Event], unknown: &[WorkspaceId]) {
        let handled: Vec<Event> = self
            .reminder
            .going
            .as_ref()
            .map(|going| {
                going
                    .handled()
                    .filter_map(|entry| match entry {
                        Entry::Event(event) => Some(event.clone()),
                        Entry::Unknown(_) => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let is_handled_step = |event: &Event| handled.iter().any(|own| Self::is_same(own, event));
        let mut told: Vec<Event> = self.news(events).into_iter().filter(|event| !is_handled_step(event)).collect();
        let mut unknown = unknown.to_vec();
        let is_handled = |known: &[Event], told: &[Event], event: &Event| {
            known.iter().any(|own| Self::is_same(own, event)) || told.iter().any(|own| Self::is_same(own, event))
        };
        if self.reminder.going.is_some() {
            for event in self.unread(events) {
                if !is_handled_step(&event) && !is_handled(&self.known, &told, &event) {
                    told.push(event);
                }
            }
        }
        if let Some(going) = &self.reminder.going {
            for entry in going.left().chain(going.skipped()) {
                match entry {
                    Entry::Event(event) => {
                        if !is_handled_step(event)
                            && !is_handled(&self.known, &told, event)
                            && !Self::replaced_in(&self.known, event)
                            && !Self::replaced_in(&told, event)
                        {
                            told.push(event.clone());
                        }
                    }
                    Entry::Unknown(workspace) => {
                        if !unknown.contains(workspace) {
                            unknown.push(workspace.clone());
                        }
                    }
                }
            }
        }
        told.sort_by_key(|event| (event.what.group(), Reverse(event.at)));
        let over = std::mem::take(&mut self.reminder.over);
        if told.is_empty() && unknown.is_empty() {
            self.home = None;
            self.reminder = Reminder { over, ..Reminder::default() };
            return;
        }
        self.home = None;
        self.reminder = Reminder { stage: Stage::PutOff, told, told_unknown: unknown, going: None, over };
    }

    /// Which pull requests were told as not known yet and are still put off.
    pub fn put_off_unknown(&self) -> &[WorkspaceId] {
        &self.reminder.told_unknown
    }

    /// After a closed return that had nothing left, shows a card if unseen news has arrived. An unheard open pull
    /// keeps the return waiting without an empty card until its news arrives.
    pub fn show_return_card(&mut self, events: &[Event], open_pulls: &[WorkspaceId], now: Millis) -> bool {
        if !matches!(self.reminder.stage, Stage::Idle | Stage::Card) {
            return false;
        }
        if self.home.is_none() {
            self.ensure_home(now);
        }
        if !self.news(events).is_empty() {
            self.reminder.stage = Stage::Card;
            return true;
        }
        self.reminder.stage = Stage::Idle;
        if self.unheard(open_pulls).is_empty() {
            self.home = None;
        }
        false
    }

    /// Shows the card again when a put-off return is still there and new hinted news arrives, such as a pull request
    /// answer from the absence when the window opens again.
    pub fn review_put_off(&mut self, events: &[Event]) -> bool {
        self.review_put_off_in(events, None)
    }

    /// The same, with the agents and open decisions that say whether a told question still waits.
    pub fn review_put_off_with(&mut self, events: &[Event], agents: &[Agent], decisions: &[Decision]) -> bool {
        self.review_put_off_in(events, Some((agents, decisions)))
    }

    fn review_put_off_in(&mut self, events: &[Event], current: Option<(&[Agent], &[Decision])>) -> bool {
        if self.reminder.stage != Stage::PutOff {
            return false;
        }
        let Some(home) = &self.home else { return false };
        let has_new = events.iter().any(|event| {
            self.is_unseen(event)
                && home.is_about(event)
                && !Self::has_same(&self.reminder.told, event)
                && !Self::has_same(&self.known, event)
        });
        if has_new {
            self.reminder.stage = Stage::Card;
            self.drop_answered(events, current);
        }
        has_new
    }

    /// Adds events that are shown in an active walk to its saved steps before the daemon can replace them.
    pub fn keep_walk(&mut self, events: &[Event]) -> bool {
        let Some(before) = self.reminder.going.as_ref().map(|going| going.entries().to_vec()) else {
            return false;
        };
        let extra: Vec<Entry> = self.unread(events).into_iter().map(Entry::Event).collect();
        let changed = self.reminder.going.as_mut().is_some_and(|going| going.extend_late(extra));
        if changed {
            let after = self.reminder.going.as_ref().map(|going| going.entries()).unwrap_or(&[]);
            let removed: Vec<Event> = before
                .iter()
                .filter(|old| !after.iter().any(|new| new.same(old)))
                .filter_map(|entry| match entry {
                    Entry::Event(event) => Some(event.clone()),
                    Entry::Unknown(_) => None,
                })
                .collect();
            self.reminder.told.retain(|own| !removed.iter().any(|old| Self::is_same(own, old)));
        }
        changed
    }

    /// Adds an unknown pull request that the walk has just shown to its saved steps.
    pub fn keep_walk_unknown(&mut self, workspace: &WorkspaceId) -> bool {
        let entry = Entry::Unknown(workspace.clone());
        let Some(going) = &mut self.reminder.going else { return false };
        if going.entries().iter().any(|own| own.same(&entry)) {
            return false;
        }
        going.extend([entry]);
        true
    }

    /// GitHub has answered about a worktree. Tells whether a walk step or saved unknown entry changed.
    pub fn hear(&mut self, workspace: &WorkspaceId, now: Millis) -> bool {
        if let Some(home) = &mut self.home {
            home.heard.entry(workspace.clone()).or_insert(now);
        }
        let mut changed = false;
        let entry = Entry::Unknown(workspace.clone());
        if let Some(going) = &mut self.reminder.going
            && going.left().any(|own| own.same(&entry))
        {
            going.went_to(&entry);
            changed = true;
        }
        if self.reminder.stage != Stage::PutOff {
            let before = self.reminder.told_unknown.len();
            self.reminder.told_unknown.retain(|id| id != workspace);
            if self.reminder.told_unknown.len() != before {
                changed = true;
                self.settle_put_off();
            }
        }
        changed
    }

    /// GitHub has answered about a worktree; a put-off unknown entry waits for a state with at least this revision
    /// before it becomes the pull request news it brought. Without a revision the caller resolves it against a fresh
    /// state after the answer, while this only marks the worktree heard.
    pub fn hear_pull(&mut self, workspace: &WorkspaceId, revision: Option<u64>, now: Millis) -> bool {
        let was_put_off =
            self.reminder.stage == Stage::PutOff && self.reminder.told_unknown.iter().any(|id| id == workspace);
        let changed = self.hear(workspace, now);
        if !was_put_off {
            return changed;
        }
        let Some(revision) = revision else { return changed };
        if let Some((_, needed)) = self.answered_pulls.iter_mut().find(|(id, _)| id == workspace) {
            *needed = (*needed).max(revision);
        } else {
            self.answered_pulls.push((workspace.clone(), revision));
        }
        changed
    }

    /// Resolves put-off unknown pulls whose answers arrived before the daemon state that contains their news.
    pub fn resolve_answered_pulls(&mut self, events: &[Event], revision: u64) -> bool {
        self.resolve_answered_pulls_in(events, revision, None)
    }

    /// The same, with the agents and open decisions that say whether a told question still waits.
    pub fn resolve_answered_pulls_with(
        &mut self,
        events: &[Event],
        revision: u64,
        agents: &[Agent],
        decisions: &[Decision],
    ) -> bool {
        self.resolve_answered_pulls_in(events, revision, Some((agents, decisions)))
    }

    fn resolve_answered_pulls_in(
        &mut self,
        events: &[Event],
        revision: u64,
        current: Option<(&[Agent], &[Decision])>,
    ) -> bool {
        if self.answered_pulls.is_empty() {
            return false;
        }
        let pending = std::mem::take(&mut self.answered_pulls);
        let mut waiting = Vec::new();
        let mut changed = false;
        for (workspace, needed) in pending {
            if needed > revision {
                waiting.push((workspace, needed));
                continue;
            }
            let had_unknown = self.reminder.told_unknown.contains(&workspace);
            if self.reminder.stage != Stage::PutOff {
                if had_unknown {
                    self.reminder.told_unknown.retain(|id| *id != workspace);
                    changed = true;
                }
                continue;
            }
            let fresh: Vec<Event> = events
                .iter()
                .filter(|event| {
                    event.workspace == workspace
                        && matches!(event.subject, Subject::Pull(_))
                        && self.is_unseen(event)
                        && !Self::has_same(&self.reminder.told, event)
                        && !Self::has_same(&self.known, event)
                })
                .cloned()
                .collect();
            if !fresh.is_empty() || had_unknown {
                let promotes = self.home.as_ref().is_some_and(|home| {
                    fresh.iter().any(|event| {
                        self.is_unseen(event) && home.is_about(event) && !Self::has_same(&self.known, event)
                    })
                });
                self.reminder.told_unknown.retain(|id| *id != workspace);
                self.reminder.told.extend(fresh);
                self.reminder.told.sort_by_key(|event| (event.what.group(), Reverse(event.at)));
                if promotes {
                    self.reminder.stage = Stage::Card;
                    self.drop_answered(events, current);
                }
                self.settle_put_off();
                changed = true;
            }
        }
        self.answered_pulls = waiting;
        changed
    }

    /// When a put-off list becomes a card, questions that the daemon no longer has or replaced do not return.
    pub fn drop_answered_questions(&mut self, events: &[Event]) -> bool {
        self.drop_answered(events, None)
    }

    /// The same, with the agents and open decisions that say whether a told question still waits.
    pub fn drop_answered_questions_with(&mut self, events: &[Event], agents: &[Agent], decisions: &[Decision]) -> bool {
        self.drop_answered(events, Some((agents, decisions)))
    }

    fn drop_answered(&mut self, events: &[Event], current: Option<(&[Agent], &[Decision])>) -> bool {
        let shown =
            self.reminder.stage == Stage::Card || self.reminder.stage == Stage::Line && self.reminder.going.is_none();
        if !shown {
            return false;
        }
        let before = self.reminder.told.len();
        self.reminder.told.retain(|event| {
            if Self::replaced_in(events, event) {
                return false;
            }
            let is_question = matches!(
                (&event.subject, &event.what),
                (Subject::Agent(_), What::Permission(_) | What::Question(_)) | (Subject::Decision(_), What::Decision)
            );
            if !is_question {
                return true;
            }
            match current {
                None => events.iter().any(|live| live.workspace == event.workspace && live.same_result(event)),
                Some((agents, decisions)) => match &event.subject {
                    Subject::Agent(id) => {
                        agents.iter().find(|agent| agent.id == *id).is_some_and(|agent| asks_event(agent, event))
                    }
                    Subject::Decision(id) => decisions.iter().any(|decision| decision.id == *id),
                    _ => false,
                },
            }
        });
        self.reminder.told.len() != before
    }

    /// The daemon may not have heard what was told last.
    pub fn doubt(&mut self) {
        self.seen.clear();
        self.seen_events.clear();
        self.known.clone_from(&self.reminder.over);
        self.answered_pulls.clear();
    }

    /// Those about which GitHub has not told anything since the user is back.
    pub fn unheard<'a>(&self, pulls: &'a [WorkspaceId]) -> Vec<&'a WorkspaceId> {
        let Some(home) = &self.home else { return Vec::new() };
        let is_open = |id: &WorkspaceId| self.seen.get(id).is_some_and(|seen| *seen >= home.back);
        let is_kept = |id: &WorkspaceId| self.kept.iter().any(|event| event.workspace == *id);
        pulls.iter().filter(|id| !home.heard.contains_key(*id) && (!is_open(id) || is_kept(id))).collect()
    }

    /// What the user has not looked at, and without a return all of that. What needs them comes first, and then the newest.
    pub fn news(&self, events: &[Event]) -> Vec<Event> {
        let kept = |event: &Event| Self::has_same(&self.kept, event);
        let mut news: Vec<Event> = if self.reminder.stage == Stage::PutOff {
            // What was put off stays until it was looked at or its current worktree was opened, also when the daemon
            // has replaced or dropped it since then; a moved result is shown in the worktree it is in now.
            let mut resolved: Vec<Event> = Vec::new();
            for saved in &self.reminder.told {
                let event = Self::resolve_event(saved, events, &BTreeMap::new());
                if !resolved.iter().any(|own| Self::is_same(own, &event)) {
                    resolved.push(event);
                }
            }
            resolved
        } else {
            let is_told = |event: &Event| self.home.as_ref().is_none_or(|home| home.is_about(event));
            let mut live: Vec<Event> =
                events.iter().filter(|event| self.is_unseen(event) && is_told(event) || kept(event)).cloned().collect();
            for event in &self.reminder.told {
                let is_known = self.known.iter().any(|own| Self::is_same(own, event));
                let is_live = live.iter().any(|own| Self::is_same(own, event));
                if !is_known && !is_live {
                    live.push(event.clone());
                }
            }
            live
        };
        news.sort_by_key(|event| (event.what.group(), Reverse(event.at)));
        news
    }

    /// Everything unread now, also what came after the return.
    pub fn unread(&self, events: &[Event]) -> Vec<Event> {
        let is_new = |event: &Event| self.is_unseen(event) || Self::has_same(&self.kept, event);
        let mut news: Vec<_> = events.iter().filter(|event| is_new(event)).cloned().collect();
        news.sort_by_key(|event| (event.what.group(), Reverse(event.at)));
        news
    }
}

fn asks_event(agent: &Agent, event: &Event) -> bool {
    if agent.status.since != event.at {
        return false;
    }
    let waits = (matches!(agent.status.activity, Activity::NeedsYou(_)) && agent.is_alive()) || agent.cut_off;
    if !waits {
        return false;
    }
    match event.what {
        What::Permission(_) => matches!(agent.status.activity, Activity::NeedsYou(Need::Permission)),
        What::Question(_) => {
            matches!(agent.status.activity, Activity::NeedsYou(_))
                && !matches!(agent.status.activity, Activity::NeedsYou(Need::Permission))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::absence::{PullNews, What};
    use crate::agent::AgentKind;
    use crate::id::{AgentId, DecisionId};

    const MINUTE: Millis = 60_000;
    const DONE: What = What::Done(AgentKind::Claude);

    fn event(workspace: &str, subject: Subject, what: What, minute: Millis) -> Event {
        Event { workspace: WorkspaceId::new(workspace), subject, what, at: minute * MINUTE }
    }

    fn check(workspace: &str, minute: Millis) -> Event {
        event(workspace, Subject::Check, What::CheckFailed, minute)
    }

    fn pull(workspace: &str, minute: Millis) -> Event {
        event(workspace, Subject::Pull(7), What::Pull(PullNews::Merged), minute)
    }

    /// Left in the first minute, and came back in the thirtieth.
    fn back() -> Attendance {
        let mut user = Attendance::default();
        user.note(Sign::Front, 0);
        user.note(Sign::Input, 0);
        user.note(Sign::Input, 30 * MINUTE);
        user
    }

    fn full_handled_walk() -> (Going, Event) {
        let mut going = Going::new((0..MOST_STEPS).map(|at| Entry::Event(check("ws_1", at as Millis + 1))).collect());
        for _ in 0..MOST_STEPS {
            going.advance();
        }
        let newer = check("ws_1", 2000);
        (going, newer)
    }

    fn full_open_walk() -> (Going, Event) {
        let going = Going::new((0..MOST_STEPS).map(|at| Entry::Event(check("ws_1", at as Millis + 1))).collect());
        (going, check("ws_1", 2000))
    }

    fn waiting_agent(id: &str, workspace: &str, activity: Activity, since: Millis) -> Agent {
        let mut status = crate::agent::Status::found(since);
        status.activity = activity;
        let value = serde_json::json!({
            "id": id, "kind": "codex", "session": format!("se_{id}"), "workspace": workspace, "cwd": "/w",
            "conversation": null, "pid": null, "status": status, "started_at": 0, "ended_at": null,
        });
        serde_json::from_value(value).unwrap()
    }

    fn places(news: &[Event]) -> Vec<&str> {
        news.iter().map(|event| event.workspace.as_str()).collect()
    }

    #[test]
    fn given_worktree_that_was_opened_when_the_clock_is_set_back_then_what_happens_there_is_told() {
        // Given
        let mut user = back();
        user.open(&WorkspaceId::new("ws_1"), &[], 700 * MINUTE);
        user.note(Sign::Input, 640 * MINUTE);
        user.note(Sign::Locked, 641 * MINUTE);
        let events = [check("ws_1", 645)];

        // When
        user.note(Sign::Unlocked, 650 * MINUTE);

        // Then
        assert_eq!(places(&user.news(&events)), ["ws_1"]);
        assert_eq!(user.late(&events, 651 * MINUTE), []);
    }

    #[test]
    fn given_clock_that_is_set_back_while_the_user_is_away_when_news_comes_then_it_waits_for_them() {
        // Given
        let mut user = back();
        user.open(&WorkspaceId::new("ws_1"), &[], 700 * MINUTE);
        user.note(Sign::Locked, 701 * MINUTE);
        let events = [check("ws_1", 645)];

        // When
        let late = user.late(&events, 646 * MINUTE);

        // Then
        assert_eq!(late, []);
        user.note(Sign::Unlocked, 650 * MINUTE);
        assert_eq!(places(&user.news(&events)), ["ws_1"]);
    }

    #[test]
    fn given_news_of_an_absence_when_the_user_comes_back_then_what_came_later_is_not_among_it() {
        // Given
        let user = back();
        let events = [check("ws_1", 10), check("ws_2", 31)];

        // When
        let news = user.news(&events);

        // Then
        assert_eq!((user.time_away(), places(&news)), (Some(30 * MINUTE), vec!["ws_1"]));
    }

    #[test]
    fn given_worktree_that_was_open_all_the_time_when_the_user_goes_on_there_then_its_news_stays_until_opened() {
        // Given
        let mut user = back();
        let (own, events) = (WorkspaceId::new("ws_1"), [check("ws_1", 10), check("ws_2", 12)]);

        // When
        let is_told = user.look(&own, &events, 30 * MINUTE);
        let before = user.news(&events);
        user.open(&own, &events, 31 * MINUTE);
        let after = user.news(&events);

        // Then
        assert_eq!(is_told, None);
        assert_eq!((places(&before), places(&after)), (vec!["ws_2", "ws_1"], vec!["ws_2"]));
    }

    #[test]
    fn given_news_from_before_their_eyes_when_going_on_then_the_daemon_hears_of_it_once() {
        // Given
        let mut user = back();
        let (own, events) = (WorkspaceId::new("ws_1"), [check("ws_1", 31)]);

        // When
        let first = user.look(&own, &events, 32 * MINUTE);
        let again = user.look(&own, &events, 33 * MINUTE);
        user.doubt();
        let after_a_new_daemon = user.look(&own, &events, 34 * MINUTE);

        // Then
        let told = Some(LookedAt::These(events.to_vec()));
        assert_eq!((first, again, after_a_new_daemon), (told.clone(), None, told));
    }

    #[test]
    fn given_worktree_that_was_open_all_the_time_when_its_news_comes_after_a_key_then_it_is_still_told() {
        // Given
        let mut user = back();
        let own = WorkspaceId::new("ws_1");
        let (late, after) = (event("ws_1", Subject::Agent(AgentId::new("ag_1")), DONE, 10), check("ws_1", 31));

        // When
        let first = user.look(&own, std::slice::from_ref(&after), 32 * MINUTE);
        let both = [late.clone(), after.clone()];
        let second = (user.late(&both, 33 * MINUTE), user.look(&own, &both, 33 * MINUTE));

        // Then
        assert_eq!((first, second), (Some(LookedAt::These(vec![after])), (vec![], None)));
        assert_eq!(user.news(&both), [late]);
    }

    #[test]
    fn given_news_nobody_has_opened_when_coming_back_twice_then_it_is_still_there() {
        // Given
        let mut user = back();
        let events = [check("ws_1", 10), check("ws_2", 12)];
        user.look(&WorkspaceId::new("ws_1"), &events, 30 * MINUTE);

        // When
        let is_back = user.note(Sign::Input, 45 * MINUTE);

        // Then
        let news = user.news(&events);
        assert_eq!((is_back, user.time_away(), news.len()), (true, Some(15 * MINUTE), 2));
    }

    #[rstest]
    #[case::first_answer(32, 32, 1)]
    #[case::while_the_user_was_there(32, 40, 0)]
    fn given_pull_request_when_github_answers_after_the_return_then_only_the_first_answer_belongs_to_it(
        #[case] heard: Millis,
        #[case] at: Millis,
        #[case] expected: usize,
    ) {
        // Given
        let mut user = back();
        user.hear(&WorkspaceId::new("ws_1"), heard * MINUTE);
        user.hear(&WorkspaceId::new("ws_1"), 50 * MINUTE);

        // When
        let news = user.news(&[pull("ws_1", at)]);

        // Then
        assert_eq!(news.len(), expected);
    }

    #[test]
    fn given_open_pull_requests_when_asking_which_are_not_known_then_those_with_an_answer_or_opened_are_left_out() {
        // Given
        let mut user = back();
        let pulls = ["ws_1", "ws_2", "ws_3"].map(WorkspaceId::new);
        user.hear(&pulls[0], 31 * MINUTE);
        user.open(&pulls[1], &[], 31 * MINUTE);

        // When
        let unheard = user.unheard(&pulls);

        // Then
        assert_eq!(unheard, [&pulls[2]]);
    }

    #[test]
    fn given_news_of_the_open_worktree_when_it_is_over_then_it_is_told_no_more_and_the_daemon_hears_of_the_rest() {
        // Given
        let mut user = back();
        let own = WorkspaceId::new("ws_1");
        let question = event("ws_1", Subject::Decision(DecisionId::new("de_1")), What::Decision, 10);
        let done = event("ws_1", Subject::Agent(AgentId::new("ag_1")), DONE, 11);
        let is_told = user.look(&own, &[question, check("ws_1", 12), done.clone()], 30 * MINUTE);

        // When
        let passed = event("ws_1", Subject::Check, What::CheckPassed, 35);
        let events = [passed.clone(), done.clone()];
        let while_one_is_kept = (user.look(&own, &events, 36 * MINUTE), user.news(&events));
        let events = [passed.clone()];
        let without_it = (user.look(&own, &events, 37 * MINUTE), user.news(&events));

        // Then
        assert_eq!(is_told, None);
        assert_eq!(while_one_is_kept, (Some(LookedAt::These(vec![passed])), vec![done]));
        assert_eq!(without_it, (None, vec![]));
    }

    #[test]
    fn given_agent_of_another_worktree_when_going_to_it_then_only_its_own_news_is_known() {
        // Given
        let mut user = back();
        let own = Subject::Agent(AgentId::new("ag_1"));
        let events = [event("ws_1", own.clone(), DONE, 10), check("ws_1", 12)];

        // When
        let told = user.look_at(&own, &events);
        let again = user.look_at(&own, &events);

        // Then
        assert_eq!((told, again), (Some(LookedAt::These(events[..1].to_vec())), None));
        assert_eq!(user.news(&events), events[1..]);
        assert_eq!(user.news(&[event("ws_1", own, DONE, 20)]).len(), 1);
    }

    #[rstest]
    #[case::not_now(|user: &mut Attendance, events: &[Event]| user.put_off(events, &[]), 1)]
    #[case::nothing_of_it(|user: &mut Attendance, events: &[Event]| drop(user.see_all(events)), 0)]
    fn given_news_when_the_user_does_not_want_it_then_it_comes_again_unless_all_was_seen(
        #[case] answer: fn(&mut Attendance, &[Event]),
        #[case] expected: usize,
    ) {
        // Given
        let (mut user, events) = (back(), [check("ws_1", 10)]);
        answer(&mut user, &events);
        let is_told = user.time_away().is_some();

        // When
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // Then
        assert_eq!((is_told, user.news(&events).len()), (false, expected));
    }

    #[test]
    fn given_news_from_after_the_return_when_all_is_marked_as_seen_then_what_was_not_listed_comes_the_next_time() {
        // Given
        let (mut user, events) = (back(), [check("ws_1", 10), check("ws_2", 31)]);

        // When
        let told = user.see_all(&events);
        user.note(Sign::Input, 50 * MINUTE);

        // Then
        assert_eq!(told, Some(LookedAt::These(events[..1].to_vec())));
        assert_eq!(user.news(&events), events[1..]);
    }

    #[test]
    fn given_worktree_that_was_opened_when_its_news_comes_only_then_then_the_daemon_hears_of_it() {
        // Given
        let mut user = back();
        let own = WorkspaceId::new("ws_1");
        user.open(&own, &[], 31 * MINUTE);

        // When
        let before = user.late(&[check("ws_1", 32), check("ws_2", 10)], 32 * MINUTE);
        let after = user.late(&[check("ws_1", 30)], 32 * MINUTE);

        // Then
        assert_eq!((before, after), (vec![], vec![LookedAt::These(vec![check("ws_1", 30)])]));
    }

    #[test]
    fn given_news_that_waits_to_be_opened_when_looking_for_late_ones_then_the_daemon_keeps_it() {
        // Given
        let (mut user, events) = (back(), [check("ws_1", 10)]);
        user.look(&WorkspaceId::new("ws_1"), &events, 30 * MINUTE);

        // When
        let late = user.late(&events, 30 * MINUTE);

        // Then
        assert_eq!(late, []);
    }

    #[rstest]
    #[case::shortly_after(5 * 1000, Stage::Card)]
    #[case::still_before_ten_seconds(9_999, Stage::Card)]
    #[case::after_ten_seconds(10_000, Stage::Line)]
    fn given_card_when_the_user_goes_on_typing_then_it_becomes_a_line_only_after_ten_seconds(
        #[case] after: Millis,
        #[case] expected: Stage,
    ) {
        // Given
        let mut user = back();

        // When
        let folded = user.touch(30 * MINUTE + after);

        // Then
        assert_eq!((user.stage(), folded), (expected, expected == Stage::Line));
    }

    #[test]
    fn given_key_that_brings_the_user_back_when_they_type_it_then_the_card_stays() {
        // Given
        let mut user = Attendance::default();
        user.note(Sign::Front, 0);
        user.note(Sign::Input, 0);

        // When
        let is_back = user.note(Sign::Input, 30 * MINUTE);
        let folded = user.touch(30 * MINUTE);

        // Then
        assert_eq!((is_back, user.stage(), folded), (true, Stage::Card, false));
    }

    #[test]
    fn given_news_when_the_user_puts_it_off_then_only_what_was_told_stays_until_looked_at() {
        // Given
        let mut user = back();
        let events = [check("ws_1", 10), check("ws_2", 12), check("ws_3", 31)];

        // When
        user.put_off(&events, &[]);
        let after_put_off = (user.stage(), user.time_away(), user.news(&events).len());
        user.look_at(&Subject::Check, &events);

        // Then
        assert_eq!(after_put_off, (Stage::PutOff, None, 2));
        assert_eq!(user.news(&events).len(), 0);
    }

    #[test]
    fn given_news_put_off_when_another_return_comes_then_it_is_a_card_again() {
        // Given
        let (mut user, events) = (back(), [check("ws_1", 10)]);
        user.put_off(&events, &[]);

        // When
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // Then
        assert_eq!((user.stage(), user.news(&events).len()), (Stage::Card, 1));
    }

    #[test]
    fn given_put_off_reminder_when_the_window_opens_again_then_it_stays_put_off_with_the_same_count() {
        // Given
        let events = [check("ws_1", 10), check("ws_2", 12)];
        let mut user = back();
        user.put_off(&events, &[]);
        let saved = user.reminder().clone();
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &events, 31 * MINUTE);

        // Then
        assert_eq!((opened.stage(), opened.time_away(), opened.news(&events).len()), (Stage::PutOff, None, 2));
    }

    #[test]
    fn given_put_off_reminder_when_news_comes_while_the_window_is_closed_then_it_is_a_card_again() {
        // Given
        let mut user = back();
        let events = [check("ws_1", 10), check("ws_2", 12)];
        user.put_off(&events[..1], &[]);
        let saved = user.reminder().clone();
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &events, 31 * MINUTE);

        // Then
        assert_eq!((opened.stage(), opened.news(&events).len()), (Stage::Card, 2));
    }

    fn entry(workspace: &str, agent: &str, minute: Millis) -> Entry {
        let subject = Subject::Agent(AgentId::new(agent));
        Entry::Event(event(workspace, subject, DONE, minute))
    }

    #[test]
    fn given_entries_when_going_through_them_then_none_goes_on_by_itself() {
        // Given
        let entries = (0..5).map(|at| entry(&format!("ws_{at}"), &format!("ag_{at}"), 10)).collect();

        // When
        let mut going = Going::new(entries);
        let before = (going.position(), going.len(), going.is_over(), going.is_finished());
        let still = (going.position(), going.len());
        going.advance();

        // Then
        assert_eq!(before, (Some(1), 5, false, false));
        assert_eq!(still, (Some(1), 5));
        assert_eq!(going.position(), Some(2));
    }

    #[test]
    fn given_five_entries_when_all_were_opened_then_going_is_finished() {
        // Given
        let entries = (0..5).map(|at| entry(&format!("ws_{at}"), &format!("ag_{at}"), 10)).collect();
        let mut going = Going::new(entries);

        // When
        (0..5).for_each(|_| going.advance());

        // Then
        assert_eq!((going.position(), going.is_finished(), going.current()), (None, true, None));
    }

    #[test]
    fn given_entry_that_is_over_when_opened_then_it_says_so_and_the_next_step_goes_on() {
        // Given
        let entries = (0..2).map(|at| entry(&format!("ws_{at}"), &format!("ag_{at}"), 10)).collect();
        let mut going = Going::new(entries);

        // When
        let marked = going.mark_over();
        let while_over = (going.is_over(), going.position());
        going.advance();

        // Then
        assert_eq!((marked, while_over), (true, (true, Some(1))));
        assert_eq!((going.is_over(), going.position()), (false, Some(2)));
    }

    #[test]
    fn given_going_snapshot_when_another_entry_of_the_same_worktree_is_opened_then_it_is_not_skipped() {
        // Given
        let mut user = back();
        let entries = vec![entry("ws_1", "ag_1", 10), entry("ws_1", "ag_2", 11), entry("ws_2", "ag_3", 12)];
        user.begin_going(entries.clone());

        // When
        user.open(&WorkspaceId::new("ws_1"), &[], 30 * MINUTE);
        user.going_mut().unwrap().advance();

        // Then
        let going = user.going().unwrap();
        assert_eq!((going.len(), going.position(), going.current()), (3, Some(2), Some(&entries[1])));
    }

    #[test]
    fn given_going_when_an_entry_was_opened_from_the_list_then_going_continues_at_the_first_outstanding() {
        // Given
        let entries: Vec<_> = (0..5).map(|at| entry(&format!("ws_{at}"), &format!("ag_{at}"), 10)).collect();

        // When
        let mut going = Going::new(entries.clone());
        going.went_to(&entries[2]);
        let opened_out_of_order = (going.position(), going.current());

        // Then
        assert_eq!(opened_out_of_order, (Some(1), Some(&entries[0])));
        going.advance();
        going.advance();
        assert_eq!((going.position(), going.current()), (Some(4), Some(&entries[3])));
    }

    #[test]
    fn given_going_when_the_last_entry_was_opened_first_then_it_is_not_finished() {
        // Given
        let entries: Vec<_> = (0..3).map(|at| entry(&format!("ws_{at}"), &format!("ag_{at}"), 10)).collect();

        // When
        let mut going = Going::new(entries.clone());
        going.went_to(&entries[2]);

        // Then
        assert_eq!((going.is_finished(), going.position()), (false, Some(1)));
    }

    #[test]
    fn given_saved_going_when_the_window_opens_again_without_new_events_then_the_walk_continues_where_it_was() {
        // Given
        let events = [check("ws_1", 10), check("ws_2", 12)];
        let mut user = back();
        let entries = events.iter().cloned().map(Entry::Event).collect();
        user.begin_going(entries);
        user.going_mut().unwrap().advance();
        let saved = user.reminder().clone();
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &events, 31 * MINUTE);

        // Then
        assert_eq!((opened.stage(), opened.going().map(Going::position)), (Stage::Line, Some(Some(2))));
    }

    #[test]
    fn given_saved_walk_when_news_comes_while_the_window_is_closed_then_it_is_added_to_the_walk() {
        // Given
        let events = [check("ws_1", 10), check("ws_2", 12)];
        let mut user = back();
        let entries = vec![Entry::Event(events[0].clone())];
        user.begin_going(entries);
        let saved = user.reminder().clone();
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &events, 31 * MINUTE);

        // Then
        assert_eq!((opened.stage(), opened.going().map(|going| going.len())), (Stage::Line, Some(2)));
    }

    #[test]
    fn given_saved_walk_with_an_unvisited_entry_when_other_news_comes_then_the_progress_and_entry_stay() {
        // Given
        let events = [check("ws_1", 10), check("ws_1", 12), check("ws_2", 14)];
        let mut user = back();
        let entries = events.iter().take(2).cloned().map(Entry::Event).collect();
        user.begin_going(entries);
        user.going_mut().unwrap().advance();
        let saved = user.reminder().clone();
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &events, 31 * MINUTE);

        // Then
        let going = opened.going().unwrap();
        assert_eq!(
            (opened.stage(), going.len(), going.position(), going.left().collect::<Vec<_>>()),
            (Stage::Line, 3, Some(2), vec![&Entry::Event(events[1].clone()), &Entry::Event(events[2].clone())])
        );
    }

    #[test]
    fn given_put_off_news_when_the_selected_worktree_gets_input_then_its_news_stays() {
        // Given
        let mut user = back();
        let events = [check("ws_1", 10), check("ws_2", 12)];
        user.put_off(&events, &[]);

        // When
        let looked = user.look(&WorkspaceId::new("ws_1"), &events, 31 * MINUTE);

        // Then
        assert_eq!((looked, user.news(&events).len()), (None, 2));
    }

    #[test]
    fn given_two_events_of_one_agent_when_looking_at_the_older_then_only_it_is_known() {
        // Given
        let mut user = back();
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let newer = event("ws_1", subject, What::Permission(AgentKind::Codex), 20);
        let events = [old.clone(), newer.clone()];

        // When
        let told = user.look_at_event(&old, &events);

        // Then
        assert_eq!(told, Some(LookedAt::These(vec![old])));
        assert_eq!(user.news(&events), [newer]);
    }

    #[test]
    fn given_going_when_new_entries_come_then_they_are_added_at_the_end_once() {
        // Given
        let entries: Vec<_> = (0..2).map(|at| entry("ws_1", &format!("ag_{at}"), 10)).collect();
        let mut going = Going::new(entries.clone());
        let extra = entry("ws_2", "ag_9", 20);

        // When
        going.extend([entries[0].clone(), extra.clone()]);

        // Then
        assert_eq!((going.len(), going.entries().last()), (3, Some(&extra)));
    }

    #[test]
    fn given_put_off_event_replaced_by_the_daemon_when_looking_at_the_old_one_then_the_new_one_is_seen() {
        // Given
        let old = check("ws_1", 10);
        let new = check("ws_2", 12);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[]);

        // When
        let told = user.look_at_event(&old, std::slice::from_ref(&new));

        // Then
        assert_eq!(
            (told, user.news(std::slice::from_ref(&new)), user.put_off_unknown().len()),
            (Some(LookedAt::These(vec![old])), vec![new], 0)
        );
    }

    #[test]
    fn given_event_moved_to_another_worktree_when_looking_at_the_old_one_then_it_is_known() {
        // Given
        let mut user = back();
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let moved = event("ws_2", subject, DONE, 10);

        // When
        let told = user.look_at_event(&old, std::slice::from_ref(&moved));

        // Then
        assert_eq!(told, Some(LookedAt::These(vec![moved])));
    }

    #[test]
    fn given_two_checks_at_the_same_time_when_looking_at_one_then_only_its_worktree_is_known() {
        // Given
        let mut user = back();
        let one = event("ws_1", Subject::Check, What::CheckFailed, 10);
        let other = event("ws_2", Subject::Check, What::CheckFailed, 10);
        user.put_off(&[one.clone(), other.clone()], &[]);

        // When
        let told = user.look_at_event(&one, &[one.clone(), other.clone()]);

        // Then
        assert_eq!((told, user.reminder().told.clone()), (Some(LookedAt::These(vec![one])), vec![other]));
    }

    #[test]
    fn given_unknown_pull_when_put_off_then_it_stays_in_the_reminder() {
        // Given
        let events = [check("ws_1", 10)];
        let unknown = [WorkspaceId::new("ws_2")];
        let mut user = back();

        // When
        user.put_off(&events, &unknown);
        let saved = user.reminder().clone();
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &events, 31 * MINUTE);

        // Then
        assert_eq!(
            (opened.stage(), opened.put_off_unknown(), opened.news(&events).len()),
            (Stage::PutOff, &unknown[..], 1)
        );
    }
    #[test]
    fn given_put_off_when_a_worktree_is_opened_and_an_entry_is_looked_at_then_the_reminder_drops_them() {
        // Given
        let events = [check("ws_1", 10), check("ws_2", 12)];
        let mut user = back();
        user.put_off(&events, &[]);

        // When
        user.open(&WorkspaceId::new("ws_1"), &events, 31 * MINUTE);
        let after_open = user.reminder().told.clone();
        let told = user.look_at_event(&events[1], &events);

        // Then
        assert_eq!(
            (after_open, told, user.reminder().told.clone()),
            (vec![events[1].clone()], Some(LookedAt::These(vec![events[1].clone()])), Vec::new())
        );
    }
    #[test]
    fn given_put_off_reminder_when_new_news_comes_while_closed_then_its_entries_stay_in_the_new_return() {
        // Given
        let old = check("ws_1", 10);
        let new = check("ws_3", 12);
        let saved = Reminder {
            stage: Stage::PutOff,
            told: vec![old.clone()],
            told_unknown: vec![WorkspaceId::new("ws_2")],
            going: None,
            over: Vec::new(),
        };
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&new), 31 * MINUTE);

        // Then
        assert_eq!(
            (opened.stage(), opened.news(std::slice::from_ref(&new)), opened.put_off_unknown()),
            (Stage::Card, vec![new, old], &[WorkspaceId::new("ws_2")][..],)
        );
    }

    #[test]
    fn given_walk_started_while_idle_when_the_window_opens_again_then_it_continues() {
        // Given
        let events = [check("ws_1", 10), check("ws_2", 12)];
        let entries: Vec<_> = events.iter().cloned().map(Entry::Event).collect();
        let mut user = Attendance::default();
        user.opened_entry(entries.clone(), &entries[0]);
        let saved = user.reminder().clone();
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &events, 31 * MINUTE);

        // Then
        assert_eq!(
            (user.stage(), opened.stage(), opened.going().map(|going| going.current().cloned())),
            (Stage::Line, Stage::Line, Some(Some(entries[1].clone())))
        );
    }
    #[test]
    fn given_put_off_when_another_return_comes_after_the_event_was_replaced_then_it_stays_in_the_card() {
        // Given
        let old = check("ws_1", 10);
        let new = check("ws_2", 12);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[]);

        // When
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // Then
        let news = user.news(std::slice::from_ref(&new));
        assert_eq!((user.stage(), news.contains(&old), news.contains(&new)), (Stage::Card, true, true));
    }

    #[test]
    fn given_saved_line_with_carried_entries_when_the_window_opens_again_then_they_stay() {
        // Given
        let old = check("ws_1", 10);
        let new = check("ws_3", 12);
        let saved = Reminder {
            stage: Stage::Line,
            told: vec![old.clone()],
            told_unknown: vec![WorkspaceId::new("ws_2")],
            going: None,
            over: Vec::new(),
        };
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&new), 31 * MINUTE);

        // Then
        assert_eq!(
            (opened.news(std::slice::from_ref(&new)).contains(&old), opened.put_off_unknown()),
            (true, &[WorkspaceId::new("ws_2")][..])
        );
    }

    #[test]
    fn given_walk_with_a_completion_when_it_moves_worktree_then_it_is_added_and_opened_once() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = Entry::Event(event("ws_1", subject.clone(), DONE, 10));
        let moved = Entry::Event(event("ws_2", subject, DONE, 10));
        let mut going = Going::new(vec![old]);

        // When
        going.extend([moved.clone()]);
        going.went_to(&moved);

        // Then
        assert_eq!((going.len(), going.is_finished()), (1, true));
    }
    #[test]
    fn given_put_off_moved_completion_when_another_return_comes_then_it_is_shown_once() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let moved = event("ws_2", subject, DONE, 10);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[]);

        // When
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // Then
        assert_eq!(user.news(std::slice::from_ref(&moved)), vec![moved]);
    }

    #[test]
    fn given_saved_put_off_moved_completion_when_reopened_then_it_is_not_new_news() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let moved = event("ws_2", subject, DONE, 10);
        let saved = Reminder { stage: Stage::PutOff, told: vec![old.clone()], ..Reminder::default() };
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&moved), 31 * MINUTE);

        // Then
        assert_eq!((opened.stage(), opened.news(std::slice::from_ref(&moved))), (Stage::PutOff, vec![moved]));
    }

    #[test]
    fn given_over_entry_when_put_off_then_it_is_not_told_again() {
        // Given
        let event = check("ws_1", 10);
        let mut user = back();

        // When
        user.note_over(&event);
        user.put_off(std::slice::from_ref(&event), &[]);

        // Then
        assert_eq!((user.stage(), user.news(std::slice::from_ref(&event))), (Stage::Idle, Vec::new()));
    }
    #[test]
    fn given_walk_with_acknowledged_entry_when_locked_and_unlocked_then_it_stays_in_the_card() {
        // Given
        let events = [check("ws_1", 10), check("ws_1", 12)];
        let mut user = back();
        let entries = events.iter().cloned().map(Entry::Event).collect();
        user.begin_going(entries);
        user.going_mut().unwrap().advance();
        user.open(&WorkspaceId::new("ws_1"), &events, 31 * MINUTE);

        // When
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // Then
        assert_eq!((user.stage(), user.news(&events).contains(&events[1])), (Stage::Card, true));
    }

    #[test]
    fn given_going_over_current_when_a_later_entry_is_opened_then_current_stays_over() {
        // Given
        let entries: Vec<_> = [check("ws_1", 10), check("ws_2", 12)].into_iter().map(Entry::Event).collect();
        let mut going = Going::new(entries.clone());
        going.mark_over();

        // When
        going.went_to(&entries[1]);

        // Then
        assert_eq!((going.is_over(), going.current()), (true, Some(&entries[0])));
    }
    #[test]
    fn given_put_off_moved_completion_when_user_types_in_new_worktree_then_it_stays() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let moved = event("ws_2", subject, DONE, 10);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[]);

        // When
        let looked = user.look(&WorkspaceId::new("ws_2"), std::slice::from_ref(&moved), 31 * MINUTE);

        // Then
        assert_eq!((looked, user.reminder().told.clone()), (None, vec![old]));
    }

    #[test]
    fn given_going_when_a_later_entry_is_marked_over_then_it_is_done() {
        // Given
        let entries: Vec<_> = [check("ws_1", 10), check("ws_2", 12)].into_iter().map(Entry::Event).collect();
        let mut going = Going::new(entries.clone());

        // When
        let marked = going.mark_over_entry(&entries[1]);

        // Then
        assert_eq!(
            (marked, going.is_over(), going.current(), going.left().count()),
            (true, false, Some(&entries[0]), 1)
        );
    }
    #[test]
    fn given_put_off_moved_completion_when_old_worktree_is_opened_then_it_stays() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let moved = event("ws_2", subject, DONE, 10);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[]);

        // When
        user.open(&WorkspaceId::new("ws_1"), std::slice::from_ref(&moved), 31 * MINUTE);

        // Then
        assert_eq!((user.reminder().told.len(), user.news(std::slice::from_ref(&moved))), (1, vec![moved]));
    }

    #[test]
    fn given_put_off_moved_completion_when_current_worktree_is_opened_then_it_goes() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let moved = event("ws_2", subject, DONE, 10);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[]);

        // When
        user.open(&WorkspaceId::new("ws_2"), std::slice::from_ref(&moved), 31 * MINUTE);

        // Then
        assert_eq!((user.reminder().told.len(), user.news(std::slice::from_ref(&moved))), (0, Vec::new()));
    }

    #[test]
    fn given_looked_completion_when_its_agent_moves_then_it_is_not_unseen_again() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let moved = event("ws_2", subject, DONE, 10);
        let mut user = back();
        let told = user.look_at_event(&old, std::slice::from_ref(&old));

        // When / Then
        assert_eq!(
            (told, user.news(std::slice::from_ref(&moved)), user.unread(std::slice::from_ref(&moved))),
            (Some(LookedAt::These(vec![old])), Vec::new(), Vec::new())
        );
    }

    #[test]
    fn given_saved_line_walk_when_a_carried_event_is_not_in_the_walk_then_it_is_added() {
        // Given
        let carried = check("ws_1", 10);
        let other = check("ws_2", 12);
        let carried_entry = Entry::Event(carried.clone());
        let saved = Reminder {
            stage: Stage::Line,
            told: vec![carried],
            told_unknown: Vec::new(),
            going: Some(Going::new(vec![Entry::Event(other)])),
            over: Vec::new(),
        };
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &[], 31 * MINUTE);

        // Then
        assert!(opened.going().is_some_and(|going| going.entries().iter().any(|entry| entry.same(&carried_entry))));
    }
    #[test]
    fn given_saved_walk_with_a_handled_event_when_restored_then_it_is_not_unseen_again() {
        // Given
        let event = check("ws_1", 10);
        let mut going = Going::new(vec![Entry::Event(event.clone())]);
        going.went_to(&Entry::Event(event.clone()));
        let saved = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&event), 31 * MINUTE);
        let unread = opened.unread(std::slice::from_ref(&event));
        opened.put_off(std::slice::from_ref(&event), &[]);

        // Then
        assert_eq!(
            (unread, opened.stage(), opened.news(std::slice::from_ref(&event))),
            (Vec::new(), Stage::Idle, Vec::new())
        );
    }
    #[test]
    fn given_completion_when_destination_was_opened_before_it_moved_then_it_is_still_told() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let moved = event("ws_2", subject, DONE, 10);
        let mut user = back();
        user.open(&WorkspaceId::new("ws_2"), std::slice::from_ref(&old), 31 * MINUTE);

        // When
        let news = user.news(std::slice::from_ref(&moved));
        let late = user.late(std::slice::from_ref(&moved), 31 * MINUTE);
        user.open(&WorkspaceId::new("ws_2"), std::slice::from_ref(&moved), 32 * MINUTE);

        // Then
        assert_eq!(
            (news, late, user.news(std::slice::from_ref(&moved)), user.unread(std::slice::from_ref(&moved))),
            (vec![moved], Vec::new(), Vec::new(), Vec::new())
        );
    }
    #[test]
    fn given_saved_walk_when_the_window_was_not_front_then_the_return_is_kept_for_pull_requests() {
        // Given
        let event = check("ws_1", 10);
        let mut going = Going::new(vec![Entry::Event(event.clone())]);
        going.went_to(&Entry::Event(event.clone()));
        let saved = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
        let pull = WorkspaceId::new("ws_2");
        let mut opened = Attendance::default();
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        opened.restore(saved, std::slice::from_ref(&event), 31 * MINUTE);

        // Then
        assert_eq!((opened.stage(), opened.unheard(std::slice::from_ref(&pull))), (Stage::Idle, vec![&pull]));
    }

    #[test]
    fn given_late_check_and_moved_completion_when_late_then_only_the_late_check_is_acknowledged() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let moved = event("ws_2", subject, DONE, 10);
        let late = check("ws_2", 30);
        let mut user = back();
        user.open(&WorkspaceId::new("ws_2"), std::slice::from_ref(&old), 31 * MINUTE);

        // When
        let told = user.late(&[moved.clone(), late.clone()], 31 * MINUTE);

        // Then
        assert_eq!(told, vec![LookedAt::These(vec![late])]);
    }
    #[test]
    fn given_put_off_moved_completion_when_replaced_and_old_worktree_removed_then_current_worktree_shows_it() {
        // Given
        let subject = Subject::Agent(AgentId::new("ag_1"));
        let old = event("ws_1", subject.clone(), DONE, 10);
        let newer = event("ws_2", subject.clone(), DONE, 15);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[]);
        let agents = BTreeMap::from([(AgentId::new("ag_1"), WorkspaceId::new("ws_2"))]);

        // When
        let news = user.news(std::slice::from_ref(&newer));
        user.open_with(&WorkspaceId::new("ws_1"), std::slice::from_ref(&newer), &agents, 31 * MINUTE);
        let after_old = user.news(std::slice::from_ref(&newer));
        user.open_with(&WorkspaceId::new("ws_2"), std::slice::from_ref(&newer), &agents, 32 * MINUTE);
        let after_new = user.news(std::slice::from_ref(&newer));

        // Then
        let resolved = Event { workspace: WorkspaceId::new("ws_2"), ..old };
        assert_eq!((news, after_old, after_new), (vec![resolved.clone()], vec![resolved], Vec::new()));
    }

    #[test]
    fn given_walk_when_an_unknown_pull_appears_then_it_joins_the_saved_walk_once() {
        // Given
        let event = check("ws_1", 10);
        let mut user = back();
        user.begin_going(vec![Entry::Event(event)]);
        user.going_mut().unwrap().advance();

        // When
        let first = user.keep_walk_unknown(&WorkspaceId::new("ws_2"));
        let second = user.keep_walk_unknown(&WorkspaceId::new("ws_2"));

        // Then
        assert_eq!((first, second, user.going().map(|going| going.left().count())), (true, false, Some(1)));
    }
    #[test]
    fn given_saved_walk_with_an_over_entry_when_restored_then_it_is_handled() {
        // Given
        let event = check("ws_1", 10);
        let mut going = Going::new(vec![Entry::Event(event.clone())]);
        going.mark_over();
        let saved = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&event), 31 * MINUTE);
        let unread = opened.unread(std::slice::from_ref(&event));
        opened.put_off(std::slice::from_ref(&event), &[]);

        // Then
        assert_eq!((unread, opened.stage()), (Vec::new(), Stage::Idle));
    }
    #[test]
    fn given_over_entry_when_the_window_or_daemon_restarts_then_it_stays_handled() {
        // Given
        let event = check("ws_1", 10);
        let mut user = back();
        user.note_over(&event);

        // When
        let saved = user.reminder().clone();
        let mut reopened = Attendance::default();
        reopened.note(Sign::Front, 0);
        reopened.resume(Some(30 * MINUTE), 31 * MINUTE);
        reopened.restore(saved, std::slice::from_ref(&event), 31 * MINUTE);
        let after_open = reopened.unread(std::slice::from_ref(&event));
        user.doubt();
        let after_doubt = user.unread(std::slice::from_ref(&event));
        reopened.put_off(std::slice::from_ref(&event), &[]);

        // Then
        assert_eq!(
            (after_open, after_doubt, reopened.unread(std::slice::from_ref(&event))),
            (Vec::new(), Vec::new(), Vec::new())
        );
    }
    #[test]
    fn given_put_off_reopened_when_a_pull_request_answer_brings_news_then_the_card_returns() {
        // Given
        let old = check("ws_1", 10);
        let saved = Reminder { stage: Stage::PutOff, told: vec![old.clone()], ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.restore(saved, std::slice::from_ref(&old), 31 * MINUTE);
        let pull = event("ws_2", Subject::Pull(7), What::Pull(PullNews::Merged), 31);

        // When
        let reviewed = opened.review_put_off(std::slice::from_ref(&pull));

        // Then
        assert!(opened.unheard(&[WorkspaceId::new("ws_2")]).contains(&&WorkspaceId::new("ws_2")));
        assert!(reviewed);
        assert_eq!(opened.stage(), Stage::Card);
    }

    #[test]
    fn given_reopened_put_off_when_every_entry_is_looked_at_then_later_news_is_seen() {
        // Given
        let old = check("ws_1", 10);
        let saved = Reminder { stage: Stage::PutOff, told: vec![old.clone()], ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&old), 31 * MINUTE);
        let after = check("ws_2", 40);

        // When
        opened.look_at_event(&old, std::slice::from_ref(&old));

        // Then
        assert_eq!((opened.stage(), opened.news(std::slice::from_ref(&after))), (Stage::Idle, vec![after]));
    }

    #[test]
    fn given_put_off_with_every_entry_looked_at_when_new_news_comes_then_it_is_seen_again() {
        // Given
        let event = check("ws_1", 10);
        let mut user = back();
        user.put_off(std::slice::from_ref(&event), &[]);
        user.look_at_event(&event, std::slice::from_ref(&event));
        let after = check("ws_2", 20);

        // When / Then
        assert_eq!((user.stage(), user.news(std::slice::from_ref(&after))), (Stage::Idle, vec![after]));
    }
    #[test]
    fn given_put_off_when_its_worktree_is_gone_then_the_stage_settles_and_later_news_is_seen() {
        // Given
        let old = check("ws_1", 10);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[WorkspaceId::new("ws_2")]);
        let after = check("ws_3", 40);

        // When
        let changed = user.forget_missing_workspaces(&[], &BTreeMap::new(), &[]);

        // Then
        assert!(changed);
        assert_eq!(
            (user.stage(), user.time_away(), user.news(std::slice::from_ref(&after))),
            (Stage::Idle, None, vec![after])
        );
    }

    #[test]
    fn given_walk_with_agent_question_when_the_user_goes_to_that_agent_then_its_step_is_done() {
        // Given
        let asked = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Codex), 10);
        let other = check("ws_2", 12);
        let events = [asked.clone(), other.clone()];
        let entries = events.iter().cloned().map(Entry::Event).collect();
        let mut user = back();
        user.begin_going(entries);

        // When
        let told = user.look_at(&Subject::Agent(AgentId::new("ag_1")), &events);

        // Then
        assert_eq!(told, Some(LookedAt::These(vec![asked])));
        assert_eq!(user.going().and_then(Going::current), Some(&Entry::Event(other)));
    }
    #[test]
    fn given_saved_put_off_restored_without_front_when_front_comes_then_new_news_is_a_card() {
        // Given
        let old = check("ws_1", 10);
        let saved = Reminder { stage: Stage::PutOff, told: vec![old.clone()], ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&old), 31 * MINUTE);
        let later = check("ws_2", 35);

        // When
        let returned = opened.note(Sign::Front, 40 * MINUTE);

        // Then
        let news = opened.news(&[old.clone(), later.clone()]);
        assert_eq!((returned, opened.stage(), opened.time_away()), (true, Stage::Card, Some(10 * MINUTE)));
        assert!(news.contains(&old) && news.contains(&later), "{news:?}");
    }

    #[test]
    fn given_walk_with_agent_question_when_its_worktree_is_opened_before_going_to_agent_then_step_is_done() {
        // Given
        let asked = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Codex), 10);
        let other = check("ws_2", 12);
        let events = [asked.clone(), other.clone()];
        let entries = events.iter().cloned().map(Entry::Event).collect();
        let mut user = back();
        user.begin_going(entries);

        // When
        user.open(&WorkspaceId::new("ws_1"), &events, 31 * MINUTE);
        let told = user.look_at(&Subject::Agent(AgentId::new("ag_1")), &events);

        // Then
        assert_eq!(told, None);
        assert_eq!(user.going().and_then(Going::current), Some(&Entry::Event(other)));
    }
    #[test]
    fn given_walk_with_unopened_agent_question_when_newer_comes_then_step_is_replaced() {
        // Given
        let first = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 10);
        let newer = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 20);
        let other = check("ws_2", 12);
        let entry = |event: &Event| Entry::Event(event.clone());
        let mut user = back();
        user.begin_going(vec![entry(&first), entry(&other)]);

        // When
        let changed = user.keep_walk(std::slice::from_ref(&newer));

        // Then
        let going = user.going().unwrap();
        assert!(changed);
        assert_eq!(going.entries(), [entry(&newer), entry(&other)]);
    }

    #[test]
    fn given_walk_with_unknown_pull_when_github_answers_then_step_is_done() {
        // Given
        let pull = WorkspaceId::new("ws_2");
        let other = check("ws_3", 12);
        let mut user = back();
        user.begin_going(vec![Entry::Unknown(pull.clone()), Entry::Event(other.clone())]);

        // When
        let heard = user.hear(&pull, 31 * MINUTE);
        let again = user.hear(&pull, 32 * MINUTE);

        // Then
        assert_eq!((heard, again, user.going().and_then(Going::current)), (true, false, Some(&Entry::Event(other))));
    }
    #[test]
    fn given_over_walk_step_when_a_newer_agent_event_replaces_it_then_it_is_not_over() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 10);
        let newer = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 20);
        let mut going = Going::new(vec![Entry::Event(old.clone())]);
        going.mark_over();

        // When
        let changed = going.extend_late([Entry::Event(newer.clone())]);

        // Then
        assert!(changed);
        assert_eq!((going.is_over(), going.current(), going.left().count()), (false, Some(&Entry::Event(newer)), 1));
    }

    #[test]
    fn given_finished_saved_walk_when_restored_then_it_is_no_line_and_new_news_is_a_card() {
        // Given
        let old = check("ws_1", 10);
        let new = check("ws_2", 20);
        let mut going = Going::new(vec![Entry::Event(old.clone())]);
        going.advance();
        let saved = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
        let mut opened = Attendance::default();

        // When
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&old), 31 * MINUTE);
        let news = opened.news(&[old.clone(), new.clone()]);

        // Then
        assert_eq!((opened.stage(), opened.going().is_some(), news), (Stage::Card, false, vec![new]));
    }
    #[test]
    fn given_saved_walk_with_unopened_agent_step_when_newer_event_comes_then_step_is_replaced_on_restore() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 10);
        let newer = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 20);
        let saved =
            Reminder { stage: Stage::Line, going: Some(Going::new(vec![Entry::Event(old)])), ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        opened.restore(saved, std::slice::from_ref(&newer), 31 * MINUTE);

        // Then
        let going = opened.going().unwrap();
        assert_eq!(going.entries(), [Entry::Event(newer.clone())]);
        assert_eq!(going.current(), Some(&Entry::Event(newer)));
    }
    #[test]
    fn given_skipped_walk_step_when_saved_and_restored_then_it_is_still_unread() {
        // Given
        let old = check("ws_1", 10);
        let mut going = Going::new(vec![Entry::Event(old.clone())]);
        going.skip();
        let saved = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        opened.restore(saved, &[], 31 * MINUTE);

        // Then
        assert_eq!(opened.news(&[]), [old]);
    }

    #[test]
    fn given_skipped_step_after_worktree_opened_and_dropped_when_later_or_return_then_it_is_carried() {
        // Given
        let first = check("ws_1", 10);
        let second = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 11);
        let mut put = back();
        put.open(&WorkspaceId::new("ws_1"), &[], 31 * MINUTE);
        put.begin_going(vec![Entry::Event(first.clone()), Entry::Event(second.clone())]);
        put.going_mut().unwrap().advance();
        put.going_mut().unwrap().skip();

        // When
        put.put_off(&[], &[]);

        // Then
        assert_eq!((put.stage(), put.news(&[])), (Stage::PutOff, vec![second.clone()]));

        // And a new return carries it as well.
        let mut user = back();
        user.begin_going(vec![Entry::Event(second.clone())]);
        user.going_mut().unwrap().skip();
        let returned = user.note(Sign::Locked, 40 * MINUTE) || user.note(Sign::Unlocked, 41 * MINUTE);
        assert_eq!((returned, user.stage(), user.news(&[])), (true, Stage::Card, vec![second]));
    }
    #[test]
    fn given_finished_walk_with_replaced_agent_event_when_restored_then_old_told_does_not_return() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 10);
        let newer = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 20);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[]);
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);
        user.begin_going(vec![Entry::Event(old.clone())]);
        user.keep_walk(std::slice::from_ref(&newer));
        user.look_at_event(&newer, std::slice::from_ref(&newer));
        let saved = user.reminder().clone();

        // When
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &[], 31 * MINUTE);

        // Then
        assert_eq!((opened.stage(), opened.news(&[])), (Stage::Card, Vec::new()));
    }

    #[test]
    fn given_finished_walk_with_answered_unknown_pull_when_restored_then_it_does_not_return() {
        // Given
        let pull = WorkspaceId::new("ws_2");
        let mut user = back();
        user.put_off(&[], std::slice::from_ref(&pull));
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);
        user.begin_going(vec![Entry::Unknown(pull.clone())]);
        assert!(user.hear(&pull, 41 * MINUTE));
        let saved = user.reminder().clone();

        // When
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &[], 31 * MINUTE);

        // Then
        assert_eq!((opened.stage(), opened.put_off_unknown()), (Stage::Card, &[][..]));
    }

    #[test]
    fn given_unfinished_walk_with_superseded_told_when_restored_then_only_newer_step_stays() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 10);
        let newer = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 20);
        let saved = Reminder {
            stage: Stage::Line,
            told: vec![old],
            going: Some(Going::new(vec![Entry::Event(newer.clone())])),
            ..Reminder::default()
        };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        opened.restore(saved, std::slice::from_ref(&newer), 31 * MINUTE);

        // Then
        assert_eq!(opened.going().unwrap().entries(), [Entry::Event(newer)]);
    }
    #[test]
    fn given_put_off_unknown_pull_when_github_answers_then_it_becomes_the_news_or_drops() {
        // Given
        let pull = WorkspaceId::new("ws_2");
        let merged = event("ws_2", Subject::Pull(7), What::Pull(PullNews::Merged), 20);
        let mut with_news = back();
        with_news.put_off(&[], std::slice::from_ref(&pull));

        // When the answer arrives before the state:
        assert!(!with_news.hear_pull(&pull, Some(0), 40 * MINUTE));
        assert_eq!(with_news.put_off_unknown(), &[pull.clone()][..]);
        assert!(with_news.resolve_answered_pulls(std::slice::from_ref(&merged), 0));

        // Then
        assert_eq!(
            (with_news.stage(), with_news.news(std::slice::from_ref(&merged)), with_news.put_off_unknown()),
            (Stage::PutOff, vec![merged], &[][..])
        );

        let mut without_news = back();
        without_news.put_off(&[], std::slice::from_ref(&pull));
        assert!(!without_news.hear_pull(&pull, Some(0), 40 * MINUTE));
        assert!(without_news.resolve_answered_pulls(&[], 0));
        assert_eq!((without_news.stage(), without_news.put_off_unknown()), (Stage::Idle, &[][..]));
    }

    #[test]
    fn given_put_off_answered_question_when_new_return_becomes_card_then_it_does_not_come_back() {
        // Given
        let asked = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Codex), 10);
        let done = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Done(AgentKind::Codex), 20);
        let mut user = back();
        user.put_off(std::slice::from_ref(&asked), &[]);
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // When
        let changed = user.drop_answered_questions(std::slice::from_ref(&done));

        // Then
        assert!(changed);
        assert_eq!((user.stage(), user.news(std::slice::from_ref(&done))), (Stage::Card, vec![done]));
    }
    #[test]
    fn given_skipped_agent_step_when_newer_event_comes_then_it_is_replaced() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 10);
        let newer = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 20);
        let mut going = Going::new(vec![Entry::Event(old)]);
        going.skip();

        // When
        let changed = going.extend_late([Entry::Event(newer.clone())]);

        // Then
        assert!(changed);
        assert_eq!((going.current(), going.left().count(), going.skipped_count()), (Some(&Entry::Event(newer)), 1, 0));
    }

    #[test]
    fn given_skipped_agent_step_and_newer_handled_event_when_later_or_restored_then_skipped_is_not_carried() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 10);
        let newer = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Done(AgentKind::Claude), 20);
        let mut user = back();
        user.begin_going(vec![Entry::Event(old.clone()), Entry::Event(newer.clone())]);
        user.going_mut().unwrap().skip();
        user.look_at_event(&newer, std::slice::from_ref(&newer));

        // When
        let saved = user.reminder().clone();
        user.put_off(&[], &[]);

        // Then
        assert_eq!(user.news(&[]), Vec::new());
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&newer), 31 * MINUTE);
        assert_eq!(opened.news(&[newer]), Vec::new());
    }
    #[test]
    fn given_put_off_unknown_pull_when_state_is_older_than_answer_then_it_waits_for_newer_state() {
        // Given
        let pull = WorkspaceId::new("ws_2");
        let merged = event("ws_2", Subject::Pull(7), What::Pull(PullNews::Merged), 20);
        let mut user = back();
        user.put_off(&[], std::slice::from_ref(&pull));

        // When the reply needs revision 5 and a stale state at 4 arrives:
        assert!(!user.hear_pull(&pull, Some(5), 40 * MINUTE));
        assert!(!user.resolve_answered_pulls(&[], 4));

        // Then it stays unknown until state 5 arrives and then becomes the news.
        assert_eq!(user.put_off_unknown(), &[pull.clone()][..]);
        assert!(user.resolve_answered_pulls(std::slice::from_ref(&merged), 5));
        assert_eq!(
            (user.stage(), user.news(std::slice::from_ref(&merged)), user.put_off_unknown()),
            (Stage::PutOff, vec![merged], &[][..])
        );
    }
    #[test]
    fn given_skipped_step_when_its_worktree_is_gone_then_it_is_not_counted() {
        // Given
        let old = check("ws_1", 10);
        let mut user = back();
        user.begin_going(vec![Entry::Event(old)]);
        user.going_mut().unwrap().skip();

        // When
        let changed = user.forget_missing_workspaces(&[], &BTreeMap::new(), &[]);

        // Then
        assert!(changed);
        assert_eq!(user.going().unwrap().skipped_count(), 0);
        assert_eq!(user.news(&[]), Vec::new());
    }
    #[test]
    fn given_put_off_unknown_pull_when_reply_has_no_revision_then_an_older_state_does_not_settle_it() {
        // Given
        let pull = WorkspaceId::new("ws_2");
        let merged = event("ws_2", Subject::Pull(7), What::Pull(PullNews::Merged), 20);
        let mut user = back();
        user.put_off(&[], std::slice::from_ref(&pull));

        // When the reply carries no revision, an old state cannot settle it, and a fresh state can:
        let heard = user.hear_pull(&pull, None, 40 * MINUTE);
        let stale = user.resolve_answered_pulls(std::slice::from_ref(&merged), 0);
        let while_waiting = (user.stage(), user.put_off_unknown().to_vec());
        user.hear_pull(&pull, Some(0), 41 * MINUTE);
        let fresh = user.resolve_answered_pulls(std::slice::from_ref(&merged), 0);

        // Then
        assert!(!heard);
        assert!(!stale);
        assert_eq!(while_waiting, (Stage::PutOff, vec![pull]));
        assert!(fresh);
        assert_eq!(
            (user.stage(), user.news(std::slice::from_ref(&merged)), user.put_off_unknown()),
            (Stage::PutOff, vec![merged], &[][..])
        );
    }

    #[test]
    fn given_answered_put_off_pull_when_daemon_is_lost_then_the_next_daemon_revision_resolves_it() {
        // Given
        let pull = WorkspaceId::new("ws_2");
        let merged = event("ws_2", Subject::Pull(7), What::Pull(PullNews::Merged), 20);
        let mut user = back();
        user.put_off(&[], std::slice::from_ref(&pull));
        user.hear_pull(&pull, Some(1000), 40 * MINUTE);

        // When
        user.doubt();
        user.hear_pull(&pull, Some(2), 41 * MINUTE);
        let resolved = user.resolve_answered_pulls(std::slice::from_ref(&merged), 2);

        // Then
        assert!(resolved);
        assert_eq!(
            (user.stage(), user.news(std::slice::from_ref(&merged)), user.put_off_unknown()),
            (Stage::PutOff, vec![merged], &[][..])
        );
    }

    #[test]
    fn given_saved_put_off_question_when_restored_with_new_return_then_it_does_not_come_back() {
        // Given
        let asked = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Codex), 10);
        let done = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Done(AgentKind::Codex), 20);
        let mut user = back();
        user.put_off(std::slice::from_ref(&asked), &[]);
        let saved = user.reminder().clone();
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        let dropped = opened.restore(saved, std::slice::from_ref(&done), 31 * MINUTE);

        // Then
        assert!(dropped);
        assert_eq!((opened.stage(), opened.news(std::slice::from_ref(&done))), (Stage::Card, vec![done]));
    }

    #[test]
    fn given_put_off_question_when_new_news_promotes_it_to_card_then_it_does_not_come_back() {
        // Given
        let asked = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Codex), 10);
        let new = check("ws_2", 20);
        let saved = Reminder { stage: Stage::PutOff, told: vec![asked], ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &[], 31 * MINUTE);

        // When
        let promoted = opened.review_put_off(std::slice::from_ref(&new));

        // Then
        assert!(promoted);
        assert_eq!((opened.stage(), opened.news(std::slice::from_ref(&new))), (Stage::Card, vec![new]));
    }

    #[test]
    fn given_finished_walk_with_skipped_step_when_live_newer_event_exists_then_restore_drops_it() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 10);
        let newer = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 20);
        let mut going = Going::new(vec![Entry::Event(old)]);
        going.skip();
        let saved = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        opened.restore(saved, std::slice::from_ref(&newer), 31 * MINUTE);

        // Then
        assert_eq!((opened.stage(), opened.news(std::slice::from_ref(&newer))), (Stage::Card, vec![newer]));
    }

    #[test]
    fn given_open_walk_at_the_limit_when_another_result_comes_then_the_oldest_handled_step_is_dropped() {
        // Given
        let (mut going, newer) = full_handled_walk();

        // When
        let changed = going.extend_late([Entry::Event(newer.clone())]);

        // Then
        assert!(changed);
        assert_eq!(going.len(), MOST_STEPS);
        assert_eq!(going.entries().last(), Some(&Entry::Event(newer)));
    }

    #[test]
    fn given_unhandled_walk_at_the_limit_when_another_result_comes_then_it_does_not_grow() {
        // Given
        let (mut going, newer) = full_open_walk();

        // When
        let changed = going.extend_late([Entry::Event(newer.clone())]);

        // Then
        assert!(!changed);
        assert_eq!(going.len(), MOST_STEPS);
        assert!(going.entries().last().is_some_and(|entry| !entry.same(&Entry::Event(newer))));
    }
    #[test]
    fn given_put_off_unknown_pull_when_answer_brings_news_then_it_becomes_a_card() {
        // Given
        let pull = WorkspaceId::new("ws_2");
        let merged = event("ws_2", Subject::Pull(7), What::Pull(PullNews::Merged), 20);
        let saved = Reminder { stage: Stage::PutOff, told_unknown: vec![pull.clone()], ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, &[], 31 * MINUTE);
        opened.hear_pull(&pull, Some(1), 32 * MINUTE);

        // When
        let resolved = opened.resolve_answered_pulls(std::slice::from_ref(&merged), 1);

        // Then
        assert!(resolved);
        assert_eq!(opened.stage(), Stage::Card);
        assert_eq!(opened.news(std::slice::from_ref(&merged)), vec![merged]);
        assert_eq!(opened.put_off_unknown(), &[][..]);
    }

    #[test]
    fn given_walk_constructor_when_too_many_steps_then_it_keeps_the_limit() {
        // Given
        let entries: Vec<Entry> =
            (0..MOST_STEPS + 50).map(|at| Entry::Event(check("ws_1", at as Millis + 1))).collect();

        // When
        let going = Going::new(entries);

        // Then
        assert_eq!(going.len(), MOST_STEPS);
    }

    #[test]
    fn given_legacy_saved_walk_when_restored_then_it_keeps_the_limit() {
        // Given
        let entries: Vec<Entry> =
            (0..MOST_STEPS + 50).map(|at| Entry::Event(check("ws_1", at as Millis + 1))).collect();
        let len = entries.len();
        let going = Going { entries, done: vec![false; len], skipped: vec![false; len], is_over: false };
        let saved = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        opened.restore(saved, &[], 31 * MINUTE);

        // Then
        assert_eq!(opened.going().map(Going::len), Some(MOST_STEPS));
    }
    #[test]
    fn given_legacy_saved_walk_with_handled_prefix_when_restored_then_pending_tail_stays() {
        // Given
        let entries: Vec<Entry> =
            (0..MOST_STEPS + 50).map(|at| Entry::Event(check("ws_1", at as Millis + 1))).collect();
        let len = entries.len();
        let done = (0..len).map(|at| at < MOST_STEPS).collect();
        let going = Going { entries, done, skipped: vec![false; len], is_over: false };
        let saved = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        opened.restore(saved, &[], 31 * MINUTE);

        // Then
        let going = opened.going().unwrap();
        assert_eq!((going.len(), going.is_finished(), going.left().count()), (MOST_STEPS, false, 50));
    }
    #[test]
    fn given_put_off_reminder_when_restored_while_locked_then_unlock_still_returns_with_new_news() {
        // Given
        let old = check("ws_1", 10);
        let new = check("ws_2", 20);
        let saved = Reminder { stage: Stage::PutOff, told: vec![old.clone()], ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.note(Sign::Locked, MINUTE);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);
        opened.restore(saved, std::slice::from_ref(&old), 31 * MINUTE);

        // When
        let returned = opened.note(Sign::Unlocked, 40 * MINUTE);

        // Then
        assert!(returned);
        assert_eq!(opened.stage(), Stage::Card);
        assert!(opened.news(&[old, new.clone()]).contains(&new));
    }
    #[test]
    fn given_put_off_check_when_a_newer_live_check_replaced_it_then_the_card_drops_the_old_one() {
        // Given
        let old = check("ws_1", 10);
        let new = check("ws_1", 20);
        let mut user = back();
        user.put_off(&[old], &[]);
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // When
        let changed = user.drop_answered_questions(std::slice::from_ref(&new));

        // Then
        assert!(changed);
        assert_eq!((user.stage(), user.news(std::slice::from_ref(&new))), (Stage::Card, vec![new]));
    }

    #[test]
    fn given_put_off_completion_when_a_newer_live_completion_replaced_it_then_the_card_drops_the_old_one() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Done(AgentKind::Claude), 10);
        let new = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Done(AgentKind::Claude), 20);
        let mut user = back();
        user.put_off(&[old], &[]);
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // When
        let changed = user.drop_answered_questions(std::slice::from_ref(&new));

        // Then
        assert!(changed);
        assert_eq!((user.stage(), user.news(std::slice::from_ref(&new))), (Stage::Card, vec![new]));
    }

    #[test]
    fn given_put_off_completion_when_going_to_its_agent_with_a_newer_live_result_then_the_old_one_does_not_count() {
        // Given
        let id = AgentId::new("ag_1");
        let old = event("ws_1", Subject::Agent(id.clone()), What::Done(AgentKind::Claude), 10);
        let new = event("ws_1", Subject::Agent(id.clone()), What::Done(AgentKind::Claude), 20);
        let mut user = back();
        user.put_off(&[old], &[]);

        // When
        let looked = user.look_at(&Subject::Agent(id), std::slice::from_ref(&new));

        // Then
        assert!(looked.is_some());
        assert_eq!((user.stage(), user.news(std::slice::from_ref(&new))), (Stage::Idle, Vec::new()));
    }
    #[test]
    fn given_told_question_missing_from_seen_events_when_card_returns_then_a_still_asking_agent_keeps_it() {
        // Given
        let asked = event("ws_3", Subject::Agent(AgentId::new("ag_2")), What::Permission(AgentKind::Codex), 10);
        let mut user = back();
        user.put_off(std::slice::from_ref(&asked), &[]);
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);
        let agent = waiting_agent("ag_2", "ws_3", Activity::NeedsYou(Need::Permission), 10 * MINUTE);

        // When
        let changed = user.drop_answered_questions_with(&[], &[agent], &[]);

        // Then
        assert!(!changed);
        assert_eq!((user.stage(), user.news(&[])), (Stage::Card, vec![asked]));
    }

    #[test]
    fn given_handled_walk_step_after_doubt_when_put_off_then_it_is_not_told_again() {
        // Given
        let old = check("ws_1", 10);
        let mut user = back();
        user.begin_going(vec![Entry::Event(old.clone())]);
        user.going_mut().unwrap().advance();
        user.doubt();

        // When
        user.put_off(&[old], &[]);

        // Then
        assert_eq!((user.stage(), user.reminder().told.len()), (Stage::Idle, 0));
    }
    #[rstest]
    #[case::check(check("ws_1", 10), check("ws_1", 20))]
    #[case::pull(pull("ws_1", 10), event("ws_1", Subject::Pull(7), What::Pull(PullNews::ChecksFailed), 20))]
    #[case::conflict(
        event("ws_1", Subject::Conflict(None), What::Conflict, 10),
        event("ws_1", Subject::Conflict(None), What::Conflict, 20)
    )]
    fn given_waiting_walk_step_when_a_newer_result_replaced_it_and_put_off_then_only_the_newer_one_counts(
        #[case] old: Event,
        #[case] new: Event,
    ) {
        // Given
        let mut user = back();
        user.begin_going(vec![Entry::Event(old)]);

        // When
        user.put_off(std::slice::from_ref(&new), &[]);

        // Then
        assert_eq!((user.stage(), user.reminder().told.clone()), (Stage::PutOff, vec![new]));
    }

    #[test]
    fn given_waiting_check_step_when_another_worktree_has_a_newer_check_and_put_off_then_both_count() {
        // Given
        let old = check("ws_1", 10);
        let other = check("ws_2", 20);
        let mut user = back();
        user.begin_going(vec![Entry::Event(old.clone())]);

        // When
        user.put_off(std::slice::from_ref(&other), &[]);

        // Then
        assert_eq!((user.stage(), user.reminder().told.clone()), (Stage::PutOff, vec![other, old]));
    }

    #[test]
    fn given_saved_unfinished_walk_with_a_skipped_agent_step_when_restored_then_it_is_still_told() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Permission(AgentKind::Claude), 10);
        let other = check("ws_2", 5);
        let mut going = Going::new(vec![Entry::Event(old.clone()), Entry::Event(other)]);
        going.skip();
        let saved = Reminder { stage: Stage::Line, going: Some(going), ..Reminder::default() };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        opened.restore(saved, std::slice::from_ref(&old), 31 * MINUTE);

        // Then
        assert_eq!(opened.reminder().told, vec![old]);
    }
    #[test]
    fn given_put_off_completion_when_going_to_its_agent_with_no_live_event_then_the_old_one_does_not_count() {
        // Given
        let id = AgentId::new("ag_1");
        let old = event("ws_1", Subject::Agent(id.clone()), What::Done(AgentKind::Claude), 10);
        let mut user = back();
        user.put_off(&[old], &[]);

        // When
        let looked = user.look_at(&Subject::Agent(id), &[]);

        // Then
        assert!(looked.is_none());
        assert_eq!((user.stage(), user.news(&[])), (Stage::Idle, Vec::new()));
    }
    #[test]
    fn given_card_when_the_clock_was_set_back_then_typing_still_folds_it() {
        // Given
        let mut user = back();

        // When
        let folded = user.touch(20 * MINUTE);

        // Then
        assert!(folded);
        assert_eq!(user.stage(), Stage::Line);
    }
    #[test]
    fn given_put_off_completion_after_worktree_was_seen_when_opening_exact_entry_then_it_leaves_the_list() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Done(AgentKind::Claude), 10);
        let mut user = back();
        user.open(&WorkspaceId::new("ws_1"), &[], 31 * MINUTE);
        user.begin_going(vec![Entry::Event(old.clone())]);
        user.put_off(&[], &[]);

        // When
        let looked = user.look_at_event(&old, &[]);

        // Then
        assert!(looked.is_none());
        assert_eq!((user.stage(), user.reminder().told.len()), (Stage::Idle, 0));
    }

    #[test]
    fn given_handled_walk_step_in_told_when_returning_then_it_does_not_come_back() {
        // Given
        let old = event("ws_1", Subject::Agent(AgentId::new("ag_1")), What::Done(AgentKind::Claude), 10);
        let mut user = back();
        user.put_off(std::slice::from_ref(&old), &[]);
        user.begin_going(vec![Entry::Event(old)]);
        user.going_mut().unwrap().advance();

        // When
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // Then
        assert_eq!(user.news(&[]), Vec::new());
    }
    #[test]
    fn given_saved_walk_and_unknown_pull_in_same_worktree_when_restored_then_the_unknown_step_stays() {
        // Given
        let check = check("ws_1", 10);
        let going = Going::new(vec![Entry::Event(check)]);
        let saved = Reminder {
            stage: Stage::Line,
            going: Some(going),
            told_unknown: vec![WorkspaceId::new("ws_1")],
            ..Reminder::default()
        };
        let mut opened = Attendance::default();
        opened.note(Sign::Front, 0);
        opened.resume(Some(30 * MINUTE), 31 * MINUTE);

        // When
        opened.restore(saved, &[], 31 * MINUTE);

        // Then
        assert!(opened.going().unwrap().entries().contains(&Entry::Unknown(WorkspaceId::new("ws_1"))));
    }
}
