//! What an agent is doing, how we know, and how reports of different reliability combine.

use serde::{Deserialize, Serialize};

use crate::project::Millis;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Need {
    Permission,
    Question,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Interrupted,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    /// It runs, and nothing has told us what it is doing.
    Unknown,
    /// Waiting for a first prompt.
    Idle,
    Working,
    /// The turn is over, and work in the background goes on.
    Background,
    NeedsYou(Need),
    Done(Outcome),
}

/// Where a report came from, the least reliable first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The program was found running.
    Process,
    /// The terminal title.
    Title,
    /// A status report of the program through the terminal (OSC 7501).
    Program,
    /// The agent's own hooks.
    Hook,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Started,
    NewTurn,
    /// A prompt the agent wrote for itself, such as a notification that a background task ended.
    OwnTurn,
    Working,
    NeedsYou(Need),
    /// A tool begins, which may need a permission. It can have it already.
    Requested,
    /// A permission is asked for, or was not needed, for a tool that has most likely begun.
    Pending,
    /// The user is asked for a permission, but the report does not say for which tool.
    Notified,
    /// A sign of life while the agent works. It only keeps a state that was told.
    Alive,
    /// `background` work goes on after the answer.
    Finished {
        outcome: Outcome,
        background: bool,
    },
    /// A finished report without a list of background work. It does not end waiting for background work.
    Unlisted {
        outcome: Outcome,
    },
    /// A resting notice such as Grok's idle prompt.
    Idle,
    ChildWorking,
    ChildFinished {
        background: bool,
    },
    /// It is not working. Whether it finished something depends on what it did before.
    Resting,
    /// It says nothing about itself any more.
    Withdrawn,
    Ended,
}

/// A tool that has begun or ended, as an agent reports each tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolChange {
    Started,
    /// Copilot reports the same call again when it asks for permission; keep one entry when it is already open.
    StartedIfMissing,
    Finished,
}

/// The tool call or dialog a report is about, as far as the agent tells.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    /// Subagent that made it. None for the main agent.
    pub agent: Option<String>,
    pub id: Option<String>,
    #[serde(default)]
    pub tool: Option<String>,
    /// Stands for the input of the tool.
    pub input: Option<String>,
}

impl Call {
    /// Can `other` be about the same one? A report that names nothing is about all tool calls of its agent, but says
    /// nothing about a dialog, which has only an id.
    fn is_same(&self, other: &Self) -> bool {
        let same = |own: &Option<String>, others: &Option<String>| Some(own.as_ref()? == others.as_ref()?);
        let same_tool = same(&self.tool, &other.tool);
        // Different tools can have the same input.
        let same_use = || same(&self.input, &other.input).map(|input| input && same_tool != Some(false));
        self.agent == other.agent
            && same(&self.id, &other.id).or_else(same_use).or(same_tool).unwrap_or_else(|| {
                self.is_vague() || (other.is_vague() && (self.tool.is_some() || self.input.is_some()))
            })
    }

    pub fn is_plugin(&self) -> bool {
        self.id.as_deref().is_some_and(|id| id.starts_with("toolu_plugin_"))
    }

    /// Does it name nothing but its agent?
    fn is_vague(&self) -> bool {
        (&self.id, &self.tool, &self.input) == (&None, &None, &None)
    }
}

/// Something the user has not answered yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Asked {
    #[serde(flatten)]
    call: Call,
    /// None: an older version did not keep it. Then it is what the agent shows.
    #[serde(default)]
    need: Option<Need>,
}

/// More open questions than anybody has. A report that never ends must not fill the memory.
const MAX_ASKED: usize = 32;

/// How long a better source must be silent before a lesser one is believed instead. Orca: `hook-precedence.ts`.
const YIELD: Millis = 120_000;
/// Hooks do not report every interruption. A title that rests this long after the last hook does.
const SETTLE: Millis = 3_000;
/// A program that rests this soon after a key was cancelled by it. Later it is likelier that the turn was done. Orca:
/// `ACTIVITY_CONFIRMATION_WINDOW_MS` in `claude-terminal-interrupt.ts`.
const CANCELLED: Millis = 1_500;
/// A title may show the last frame of its spinner after a question was asked.
const LATE_FRAME: Millis = 1_000;
/// Nobody can say what an agent does that has been silent for so long. Orca: `AGENT_STATUS_STALE_AFTER_MS`.
const STALE: Millis = 30 * 60 * 1000;
/// A tool that has begun, or work in the background that goes on, keeps a told state this long. After that a lost end
/// could not be told from work, so it becomes unknown again.
pub const LONG_SILENCE: Millis = 4 * 60 * 60 * 1000;

type BeforeAsk = (Activity, Millis, bool, Option<Outcome>, bool, bool, Vec<String>);

/// A background wait set aside while a newer main turn runs, so an interruption can resume waiting for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SavedWait {
    outcome: Outcome,
    background_done: bool,
    waiting_on_subagents: bool,
    grok_shells: Vec<String>,
    grok_unknown: bool,
    #[serde(default)]
    tasks: Vec<String>,
    #[serde(default)]
    unconfirmed: bool,
    #[serde(default)]
    grace: bool,
    #[serde(default)]
    confirmed: bool,
}

fn message_names(message: &str, id: &str) -> bool {
    message.match_indices(id).any(|(at, _)| {
        let before = message[..at].chars().next_back();
        let after = message[at + id.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'));
        boundary(before) && boundary(after)
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub activity: Activity,
    pub source: Source,
    /// When the current activity began.
    pub since: Millis,
    /// Last report, also when nothing changed. Tells the user how old the information is.
    pub updated: Millis,
    /// Last report that was not only a sign of life, which sets how long signs of life may extend a state.
    #[serde(default)]
    last_real: Millis,
    /// The user has looked at the result.
    pub seen: bool,
    /// It worked when it was heard last. Only while nobody knows what it does now.
    #[serde(default)]
    pub was_working: bool,
    /// Tools that have begun and not ended, with the time each was heard of.
    #[serde(default)]
    tools: Vec<(Call, Millis)>,
    /// Outcome to show once the background work ends.
    #[serde(default)]
    pending: Option<Outcome>,
    /// A child's report without background work arrived while only a title showed main work.
    #[serde(default)]
    background_done: bool,
    /// When the last known background task ended while waiting for the next report.
    #[serde(default)]
    background_done_at: Option<Millis>,
    /// Background wait that was running when a newer main turn started, for an interruption to restore.
    #[serde(default)]
    saved: Option<SavedWait>,
    /// A restored Claude wait whose work was not confirmed after an interruption.
    #[serde(default)]
    unconfirmed: bool,
    /// An explicit empty task list opened a short grace wait for owed notifications.
    #[serde(default)]
    grace: bool,
    /// Ids of Claude background tasks that started since the last turn end. An empty id stands for one whose id was not
    /// reported.
    #[serde(default)]
    started_background: Vec<String>,
    /// Ids of Claude background tasks listed as running when the turn ended.
    #[serde(default)]
    waiting_tasks: Vec<String>,
    /// A failed turn may still have work in the background, so destructive actions need confirmation.
    #[serde(default)]
    background_maybe: bool,
    /// Some doubt comes from work whose id was lost, so only a listed report may clear it.
    #[serde(default)]
    doubt_unknown: bool,
    /// A turn or work began since the doubt was set, so a successful end may clear it.
    #[serde(default)]
    turn_since_doubt: bool,
    /// The interrupted result was guessed by silence, not reported as a verdict.
    #[serde(default)]
    interrupt_guess: bool,
    /// The wait was caused only by subagents, so Grok's resting notice can end it when the crew is empty.
    #[serde(default)]
    waiting_on_subagents: bool,
    /// Ids of Grok shell tasks still running during a background wait.
    #[serde(default)]
    grok_shells: Vec<String>,
    /// Grok listed a running task that cannot be matched to a completion report.
    #[serde(default)]
    grok_unknown: bool,
    /// Grok completion messages that matched no running id, so a late start can be ignored.
    #[serde(skip)]
    grok_finished: Vec<String>,
    /// Tracked background subagents that ended and whose notification is still owed.
    #[serde(default)]
    owed_notifications: Vec<String>,
    /// Subagents whose stop arrived before their launch report was heard.
    #[serde(default)]
    ended_subagents: Vec<String>,
    /// Number of finished turns, to notice a whole turn between two glances.
    #[serde(default)]
    finishes: u64,
    /// Activity, beginning, seen flag, pending outcome, wait flags and shell ids before an open question.
    #[serde(default)]
    before_ask: Option<BeforeAsk>,
    /// The title showed work in this turn, and has rested since then.
    #[serde(default)]
    title_worked: bool,
    #[serde(default)]
    title_rested: Option<Millis>,
    /// A title of nobody came after the one that showed work, which so tells nothing about now.
    #[serde(default)]
    title_lost: bool,
    /// The user pressed a key that interrupts or closes a question, and nothing was reported since.
    #[serde(default)]
    escaped: Option<Millis>,
    /// The last key was Ctrl-C rather than Escape.
    #[serde(default)]
    escaped_ctrl_c: bool,
    /// Its hooks have reported before, so they would have told about a question.
    #[serde(default)]
    pub hooked: bool,
    /// Open questions the hooks have told about. Others may work on, or ask as well, while one is open.
    #[serde(default)]
    asked: Vec<Asked>,
    /// Since when one of each kind is open, also while the activity shows only one of them.
    #[serde(default)]
    open: Vec<(Need, Millis)>,
    /// Tools that may need a permission and are not done.
    #[serde(default)]
    requested: Vec<Call>,
}

impl Status {
    pub fn found(now: Millis) -> Self {
        Self {
            activity: Activity::Unknown,
            source: Source::Process,
            since: now,
            updated: now,
            last_real: now,
            seen: true,
            was_working: false,
            tools: Vec::new(),
            pending: None,
            background_done: false,
            background_done_at: None,
            saved: None,
            unconfirmed: false,
            grace: false,
            started_background: Vec::new(),
            waiting_tasks: Vec::new(),
            background_maybe: false,
            doubt_unknown: false,
            turn_since_doubt: false,
            interrupt_guess: false,
            waiting_on_subagents: false,
            grok_shells: Vec::new(),
            grok_unknown: false,
            grok_finished: Vec::new(),
            owed_notifications: Vec::new(),
            ended_subagents: Vec::new(),
            finishes: 0,
            before_ask: None,
            title_worked: false,
            title_rested: None,
            title_lost: false,
            escaped: None,
            escaped_ctrl_c: false,
            hooked: false,
            asked: Vec::new(),
            open: Vec::new(),
            requested: Vec::new(),
        }
    }

    pub fn is_unseen(&self) -> bool {
        matches!(self.activity, Activity::Done(_)) && !self.seen
    }

    fn enter(&mut self, activity: Activity, now: Millis) {
        if matches!(activity, Activity::NeedsYou(_)) {
            if !matches!(self.activity, Activity::NeedsYou(_)) {
                self.before_ask = Some((
                    self.activity,
                    self.since,
                    self.seen,
                    self.pending,
                    self.background_done,
                    self.waiting_on_subagents,
                    self.grok_shells.clone(),
                ));
            }
        } else {
            self.before_ask = None;
        }
        if !matches!(activity, Activity::Working | Activity::Background | Activity::NeedsYou(_)) {
            self.waiting_on_subagents = false;
        }
        if self.activity != activity {
            self.since = now;
            self.was_working =
                activity == Activity::Unknown && matches!(self.activity, Activity::Working | Activity::Background);
            self.seen = !matches!(activity, Activity::Done(_));
        }
        if matches!(activity, Activity::Unknown | Activity::Idle | Activity::Done(_)) {
            self.saved = None;
            self.unconfirmed = false;
            self.grace = false;
            self.started_background.clear();
            self.background_done_at = None;
            self.grok_shells.clear();
            self.grok_unknown = false;
            self.waiting_tasks.clear();
        }
        self.activity = activity;
        if activity == Activity::Working && self.background_maybe {
            self.turn_since_doubt = true;
        }
        if !matches!(activity, Activity::NeedsYou(_)) {
            self.asked.clear();
            self.open.clear();
            if activity != Activity::Working {
                self.pending = None;
                self.background_done = false;
                self.tools.clear();
            }
        }
    }

    /// A child's question was answered; a finished turn with background work returns to waiting for it, or finishes
    /// when a child already reported that the background work ended.
    fn continue_work(&mut self, now: Millis) {
        if let Some(outcome) = self.pending {
            if self.background_done {
                self.finish(outcome, false, now);
            } else {
                self.enter(Activity::Background, now);
                self.pending = Some(outcome);
            }
        } else {
            self.enter(Activity::Working, now);
        }
    }

    /// A main agent's work goes on after an answer; only a child's question returns to waiting for background work.
    fn main_works(&mut self, now: Millis) {
        if self.pending.is_some() {
            self.save_wait_for_new_turn();
        } else {
            self.pending = None;
            self.background_done = false;
            self.background_done_at = None;
            if !self.background_maybe {
                self.waiting_on_subagents = false;
            }
        }
        self.enter(Activity::Working, now);
    }

    fn note_main_work_in_question(&mut self) {
        if let Some(previous) = self.before_ask.as_mut() {
            previous.0 = Activity::Working;
            previous.3 = None;
            previous.4 = false;
            previous.5 = false;
            previous.6.clear();
        }
    }

    fn save_wait_for_new_turn(&mut self) {
        let moved = self.pending.is_some();
        let outside_grace = self.started_background.iter().any(|id| !self.waiting_tasks.contains(id));
        if let Some(outcome) = self.pending {
            if self.background_done {
                self.saved = None;
            } else {
                let mut tasks = self.waiting_tasks.clone();
                for id in &self.started_background {
                    if !tasks.contains(id) {
                        tasks.push(id.clone());
                    }
                }
                let grace = self.grace && !outside_grace;
                self.saved = Some(SavedWait {
                    outcome,
                    background_done: self.background_done,
                    waiting_on_subagents: self.waiting_on_subagents,
                    grok_shells: self.grok_shells.clone(),
                    grok_unknown: self.grok_unknown,
                    tasks,
                    unconfirmed: if outside_grace { false } else { self.unconfirmed },
                    grace,
                    confirmed: outside_grace,
                });
            }
        }
        self.pending = None;
        self.background_done = false;
        self.background_done_at = None;
        if moved {
            self.waiting_on_subagents = false;
            self.grok_shells.clear();
            self.grok_unknown = false;
            self.waiting_tasks.clear();
        }
        if !self.started_background.is_empty() {
            if let Some(saved) = self.saved.as_mut() {
                for id in &self.started_background {
                    if !saved.tasks.contains(id) {
                        saved.tasks.push(id.clone());
                    }
                }
            } else {
                self.saved = Some(SavedWait {
                    outcome: Outcome::Completed,
                    background_done: false,
                    waiting_on_subagents: false,
                    grok_shells: Vec::new(),
                    grok_unknown: false,
                    tasks: self.started_background.clone(),
                    unconfirmed: false,
                    grace: false,
                    confirmed: false,
                });
            }
        }
        self.started_background.clear();
    }

    fn restore_saved(&mut self, now: Millis) -> bool {
        let Some(saved) = self.saved.take() else { return false };
        if saved.background_done {
            return false;
        }
        let unconfirmed = !saved.confirmed
            && (saved.unconfirmed
                || saved.grace
                || !saved.tasks.is_empty()
                || (saved.grok_shells.is_empty() && !saved.waiting_on_subagents && !saved.grok_unknown));
        let mut tasks = saved.tasks;
        for id in &self.waiting_tasks {
            if !tasks.contains(id) {
                tasks.push(id.clone());
            }
        }
        self.enter(Activity::Background, now);
        self.pending = Some(saved.outcome);
        self.background_done = false;
        self.background_done_at = None;
        self.waiting_on_subagents = saved.waiting_on_subagents;
        self.grok_shells = saved.grok_shells;
        self.grok_unknown = saved.grok_unknown;
        self.waiting_tasks = tasks;
        self.unconfirmed = unconfirmed;
        self.grace = saved.grace;
        true
    }

    fn wait_has_grok_work(&self) -> bool {
        !self.grok_shells.is_empty() || self.waiting_on_subagents || self.grok_unknown
    }

    fn cancel_to_wait(&mut self, outcome: Outcome, now: Millis) -> bool {
        let active_shells = self.grok_shells.clone();
        let active_unknown = self.grok_unknown;
        let active_subagents = self.waiting_on_subagents;
        let active_tasks = self.waiting_tasks.clone();
        let active_started = self.started_background.clone();
        if let Some(saved) = self.saved.as_mut() {
            for id in active_shells {
                if !saved.grok_shells.contains(&id) {
                    saved.grok_shells.push(id);
                }
            }
            saved.grok_unknown |= active_unknown;
            saved.waiting_on_subagents |= active_subagents;
            saved.outcome = outcome;
            let mut outside = false;
            for id in active_tasks.into_iter().chain(active_started) {
                if !saved.tasks.contains(&id) {
                    if !self.waiting_tasks.contains(&id) {
                        outside = true;
                    }
                    saved.tasks.push(id);
                }
            }
            if outside {
                saved.grace = false;
                saved.unconfirmed = false;
                saved.confirmed = true;
            }
        } else if !active_shells.is_empty()
            || active_unknown
            || active_subagents
            || !active_tasks.is_empty()
            || self.grace && !active_started.is_empty()
        {
            let mut tasks = active_tasks;
            let mut outside = false;
            for id in active_started {
                if !self.waiting_tasks.contains(&id) {
                    outside = true;
                }
                if !tasks.contains(&id) {
                    tasks.push(id);
                }
            }
            self.saved = Some(SavedWait {
                outcome,
                background_done: false,
                waiting_on_subagents: active_subagents,
                grok_shells: active_shells,
                grok_unknown: active_unknown,
                tasks,
                unconfirmed: if outside { false } else { self.unconfirmed },
                grace: self.grace && !outside,
                confirmed: outside,
            });
        }
        if self.restore_saved(now) {
            self.pending = Some(outcome);
            true
        } else {
            false
        }
    }

    fn interrupt_to_wait(&mut self, now: Millis) -> bool {
        self.cancel_to_wait(Outcome::Interrupted, now)
    }

    fn interrupt_background_started(&mut self, now: Millis) -> bool {
        if self.started_background.is_empty() {
            return false;
        }
        let ids = std::mem::take(&mut self.started_background);
        for id in ids {
            if !self.waiting_tasks.contains(&id) {
                self.waiting_tasks.push(id);
            }
        }
        self.enter(Activity::Background, now);
        self.pending = Some(Outcome::Interrupted);
        self.unconfirmed = true;
        self.grace = false;
        true
    }

    pub fn subagent_started(&mut self, id: &str) {
        self.ended_subagents.retain(|known| known != id);
    }

    pub fn note_background_started(&mut self, id: Option<&str>) {
        let id = id.unwrap_or_default().to_owned();
        if self.ended_subagents.iter().any(|known| known == &id) {
            self.ended_subagents.retain(|known| known != &id);
            if !self.owed_notifications.contains(&id) {
                self.owed_notifications.push(id);
            }
            return;
        }
        if !self.started_background.contains(&id) {
            self.started_background.push(id);
        }
    }

    pub fn background_ended(&mut self, id: Option<&str>) -> bool {
        let Some(id) = id else { return false };
        let mut changed = false;
        let before = self.started_background.len();
        self.started_background.retain(|known| known != id);
        changed |= self.started_background.len() != before;
        let before = self.waiting_tasks.len();
        self.waiting_tasks.retain(|known| known != id);
        let removed_waiting = self.waiting_tasks.len() != before;
        changed |= removed_waiting;
        let mut saved_done = false;
        let mut removed_saved = false;
        if let Some(saved) = self.saved.as_mut() {
            let before = saved.tasks.len();
            saved.tasks.retain(|known| known != id);
            removed_saved = saved.tasks.len() != before;
            if removed_saved
                && saved.tasks.is_empty()
                && saved.grok_shells.is_empty()
                && !saved.waiting_on_subagents
                && !saved.grok_unknown
            {
                saved.background_done = true;
            }
            saved_done = saved.background_done;
        }
        changed |= removed_saved;
        let before_owed = self.owed_notifications.len();
        self.owed_notifications.retain(|known| known != id);
        changed |= self.owed_notifications.len() != before_owed;
        if saved_done {
            self.saved = None;
        }
        if removed_waiting && self.waiting_tasks.is_empty() && self.pending.is_some() {
            self.background_done = true;
        }
        if (removed_waiting && self.waiting_tasks.is_empty() || removed_saved && self.saved.is_none())
            && self.might_have_background()
            && !self.doubt_unknown
            && self.started_background.is_empty()
            && !self.wait_has_grok_work()
            && self.saved.is_none()
        {
            self.clear_background_doubt();
        }
        changed
    }

    pub fn set_background_tasks(&mut self, ids: &[String]) {
        if self.activity == Activity::Background || self.pending.is_some() || self.saved.is_some() {
            self.waiting_tasks = ids.to_vec();
        } else if matches!(self.activity, Activity::Working | Activity::NeedsYou(_)) {
            for id in ids {
                if !self.started_background.contains(id) {
                    self.started_background.push(id.clone());
                }
            }
        } else if self.background_maybe
            && matches!(self.activity, Activity::Done(_) | Activity::Idle | Activity::Unknown)
        {
            for id in ids {
                if !self.waiting_tasks.contains(id) {
                    self.waiting_tasks.push(id.clone());
                }
            }
        }
    }

    /// Records a Grok background shell as it starts, before any turn end lists it.
    pub fn grok_task_started(&mut self, id: &str) -> bool {
        if id.is_empty() || self.grok_shells.iter().any(|known| known == id) {
            return false;
        }
        if self.grok_finished.iter().any(|message| message_names(message, id)) {
            self.grok_finished.retain(|message| !message_names(message, id));
            return false;
        }
        self.grok_shells.push(id.to_owned());
        true
    }

    fn saved_task_ended(&mut self, message: Option<&str>, subagents: bool) -> bool {
        let Some(saved) = self.saved.as_mut() else { return false };
        let mut changed = false;
        if let Some(message) = message {
            let before = saved.grok_shells.len();
            saved.grok_shells.retain(|id| !message_names(message, id));
            changed |= saved.grok_shells.len() != before;
        }
        if subagents && saved.waiting_on_subagents {
            saved.waiting_on_subagents = false;
            changed = true;
        }
        if changed && saved.grok_shells.is_empty() && !saved.waiting_on_subagents && !saved.grok_unknown {
            saved.background_done = true;
        }
        if saved.background_done {
            self.saved = None;
        }
        changed
    }

    fn saved_child_finished(&mut self, background: bool) -> bool {
        if !background
            && let Some(saved) = self.saved.as_ref()
            && saved.grok_shells.is_empty()
            && !saved.waiting_on_subagents
            && !saved.grok_unknown
        {
            self.saved = None;
            return true;
        }
        false
    }

    /// Work reported while waiting ends the turn if the background work ended meanwhile, otherwise it waits again.
    fn wait_or_finish(&mut self, now: Millis) {
        if let Some(outcome) = self.pending {
            if self.background_done {
                self.finish(outcome, false, now);
            } else {
                self.enter(Activity::Background, now);
                self.pending = Some(outcome);
            }
        }
    }

    /// Did the open question come from a subagent?
    fn child_asked(&self) -> bool {
        self.asked.iter().any(|asked| asked.call.agent.is_some())
            || self.requested.iter().any(|requested| requested.agent.is_some())
    }

    fn finish(&mut self, outcome: Outcome, background: bool, now: Millis) {
        let had_background = self.saved.is_some()
            || self.pending.is_some()
            || !self.started_background.is_empty()
            || !self.waiting_tasks.is_empty()
            || self.wait_has_grok_work();
        let known_done = self.background_done;
        let mut kept_shells = Vec::new();
        let mut kept_unknown = false;
        let mut kept_subagents = false;
        let mut kept_tasks = Vec::new();
        if outcome == Outcome::Failed && !background {
            kept_shells = self.grok_shells.clone();
            kept_unknown = self.grok_unknown;
            kept_subagents = self.waiting_on_subagents;
            kept_tasks = self.waiting_tasks.clone();
            for id in &self.started_background {
                if !kept_tasks.contains(id) {
                    kept_tasks.push(id.clone());
                }
            }
            if let Some(saved) = self.saved.as_ref() {
                for id in &saved.grok_shells {
                    if !kept_shells.contains(id) {
                        kept_shells.push(id.clone());
                    }
                }
                kept_unknown |= saved.grok_unknown;
                kept_subagents |= saved.waiting_on_subagents;
                for id in &saved.tasks {
                    if !kept_tasks.contains(id) {
                        kept_tasks.push(id.clone());
                    }
                }
            }
        }
        self.saved = None;
        self.unconfirmed = false;
        self.grace = false;
        self.started_background.clear();
        self.waiting_tasks.clear();
        self.background_done_at = None;
        self.interrupt_guess = false;
        if !matches!(self.activity, Activity::Idle | Activity::Done(_)) {
            self.finishes = self.finishes.saturating_add(1);
        }
        let keep_grok = !kept_shells.is_empty() || kept_unknown || kept_subagents || !kept_tasks.is_empty();
        let tracked_doubt = keep_grok;
        if !keep_grok {
            self.grok_shells.clear();
            self.grok_unknown = false;
        }
        if background {
            self.enter(Activity::Background, now);
            self.pending = Some(outcome);
            self.background_done = false;
            self.waiting_on_subagents = false;
            self.unconfirmed = false;
        } else {
            self.pending = None;
            self.waiting_on_subagents = false;
            self.enter(Activity::Done(outcome), now);
            if keep_grok {
                self.grok_shells = kept_shells;
                self.grok_unknown = kept_unknown;
                self.waiting_on_subagents = kept_subagents;
                self.waiting_tasks = kept_tasks;
            }
            if outcome == Outcome::Failed && (had_background || keep_grok) && !known_done {
                self.note_background_doubt(!tracked_doubt);
            }
        }
    }

    fn finish_with_background_doubt(&mut self, outcome: Outcome, now: Millis) {
        let tasks = self.waiting_tasks.clone();
        let shells = self.grok_shells.clone();
        let subagents = self.waiting_on_subagents;
        let unknown_task = self.grok_unknown;
        self.finish(outcome, false, now);
        let identifiable = tasks.iter().any(|id| !id.is_empty()) || !shells.is_empty() || subagents;
        if !tasks.is_empty() {
            self.waiting_tasks = tasks;
        }
        if !shells.is_empty() {
            self.grok_shells = shells;
        }
        if subagents {
            self.waiting_on_subagents = true;
        }
        if unknown_task {
            self.grok_unknown = true;
        }
        self.note_background_doubt(unknown_task || !identifiable);
    }

    fn merge_saved_wait(&mut self) {
        if let Some(saved) = self.saved.take() {
            for id in saved.grok_shells {
                if !self.grok_shells.contains(&id) {
                    self.grok_shells.push(id);
                }
            }
            self.grok_unknown |= saved.grok_unknown;
            self.waiting_on_subagents |= saved.waiting_on_subagents;
            for id in saved.tasks {
                if !self.waiting_tasks.contains(&id) {
                    self.waiting_tasks.push(id);
                }
            }
        }
    }

    fn rest(&mut self, now: Millis) {
        match self.activity {
            Activity::Unknown => self.enter(Activity::Idle, now),
            Activity::Working | Activity::NeedsYou(_) if self.pending.is_some() => self.wait_or_finish(now),
            Activity::Working | Activity::NeedsYou(_) => {
                if !self.started_background.is_empty() {
                    let ids = std::mem::take(&mut self.started_background);
                    self.merge_saved_wait();
                    self.enter(Activity::Background, now);
                    self.pending = Some(Outcome::Completed);
                    for id in ids {
                        if !self.waiting_tasks.contains(&id) {
                            self.waiting_tasks.push(id);
                        }
                    }
                    self.unconfirmed = true;
                    self.grace = false;
                } else if self.wait_has_grok_work() {
                    if !self.cancel_to_wait(Outcome::Completed, now) {
                        self.finish(Outcome::Completed, false, now);
                    }
                } else if !self.restore_saved(now) {
                    let tasks = (!self.waiting_tasks.is_empty()).then(|| self.waiting_tasks.clone());
                    let doubt = self.background_maybe;
                    self.finish(Outcome::Completed, false, now);
                    if doubt && let Some(tasks) = tasks {
                        self.waiting_tasks = tasks;
                    }
                }
            }
            Activity::Background | Activity::Idle | Activity::Done(_) => {}
        }
    }

    /// Is nothing open any more after this report?
    fn is_answered_by(&mut self, call: &Call) -> bool {
        // Of several calls that are alike one is done, and any of the others may be what is asked about.
        let done = self.requested.iter().position(|requested| requested.is_same(call));
        done.map(|at| self.requested.remove(at));
        let requested = &self.requested;
        // When it is known which one is done, a question that names nothing is another one, and stays open. It may look so
        // for longer than it is, but never the other way around. A permission that names nothing is the notification about
        // the same dialog: Grok sends one after its question.
        let is_known = |asked: &Asked| !asked.call.is_vague() && !call.is_vague() && asked.call.is_same(call);
        let has_known = self.asked.iter().any(is_known);
        self.asked.retain(|asked| {
            !asked.call.is_same(call)
                || (has_known && asked.call.is_vague() && asked.need == Some(Need::Question))
                || requested.iter().any(|other| other.is_same(&asked.call))
        });
        self.asked.is_empty()
    }

    fn note(&mut self, call: &Call, need: Need) {
        if self.asked.iter().any(|asked| asked.need == Some(need) && asked.call.is_same(call)) {
            return;
        }
        // One that names nothing can be about anything. Of another kind it is one more, and must not hide what is open.
        let is_it = |asked: &&mut Asked| !asked.call.is_vague() && !call.is_vague() && asked.call.is_same(call);
        if let Some(known) = self.asked.iter_mut().find(is_it) {
            known.need = Some(need);
        } else if self.asked.len() < MAX_ASKED {
            self.asked.push(Asked { call: call.clone(), need: Some(need) });
        }
    }

    /// Of several that are open, a permission is shown: work waits for it. A question that comes later must not hide it.
    fn show_need(&mut self, now: Millis) {
        let has = |need| self.asked.iter().any(|asked| asked.need == Some(need));
        let open: Vec<_> = [Need::Permission, Need::Question].into_iter().filter(|need| has(*need)).collect();
        let since = |need| self.open.iter().find(|(known, _)| *known == need).map_or(now, |(_, since)| *since);
        self.open = open.iter().map(|need| (*need, since(*need))).collect();
        if let (Activity::NeedsYou(_), Some(need)) = (self.activity, open.first()) {
            self.enter(Activity::NeedsYou(*need), now);
        }
    }

    pub fn is_turn_over(&self) -> bool {
        matches!(self.activity, Activity::Idle | Activity::Background | Activity::Done(_))
            || matches!(self.activity, Activity::Working | Activity::NeedsYou(_)) && self.pending.is_some()
    }

    pub fn might_have_background(&self) -> bool {
        self.background_maybe
    }

    fn note_background_doubt(&mut self, unknown: bool) {
        let was_unknown = self.background_maybe && self.doubt_unknown;
        self.background_maybe = true;
        self.doubt_unknown = unknown || was_unknown;
        self.turn_since_doubt = false;
    }

    fn clear_background_doubt(&mut self) {
        self.background_maybe = false;
        self.doubt_unknown = false;
        self.turn_since_doubt = false;
    }

    pub fn finishes(&self) -> u64 {
        self.finishes
    }

    /// Records the running Grok tasks from a listed end report.
    pub fn set_grok_tasks(&mut self, shells: &[String], subagents: bool, unknown: bool) {
        self.grok_shells = shells.to_vec();
        self.grok_unknown = unknown;
        if subagents {
            self.waiting_on_subagents = true;
        }
    }

    /// Grok's waiting work was only subagents.
    pub fn mark_waiting_on_subagents(&mut self) {
        self.waiting_on_subagents = true;
    }

    fn finish_wait_if_ready(&mut self, now: Millis, from_task: bool) -> bool {
        if self.wait_has_grok_work() {
            return false;
        }
        let Some(outcome) = self.pending else { return false };
        if self.activity == Activity::Background {
            if !from_task || outcome == Outcome::Interrupted {
                self.finish(outcome, false, now);
                return true;
            }
            self.background_done = true;
            self.background_done_at.get_or_insert(now);
            return false;
        }
        if matches!(self.activity, Activity::Working | Activity::NeedsYou(_)) {
            self.background_done = true;
            self.background_done_at.get_or_insert(now);
        }
        false
    }

    /// A Grok task completion names a finished shell; finish only after the last listed task.
    pub fn grok_task_completed(&mut self, message: &str, now: Millis) -> bool {
        let before = self.grok_shells.len();
        self.grok_shells.retain(|id| !message_names(message, id));
        let active = self.grok_shells.len() != before;
        let saved = self.saved_task_ended(Some(message), false);
        if !active {
            if !saved && !message.is_empty() {
                self.grok_finished.push(message.to_owned());
                if self.grok_finished.len() > MAX_ASKED {
                    self.grok_finished.remove(0);
                }
            }
            return false;
        }
        let cleared =
            self.background_maybe && !self.doubt_unknown && !self.wait_has_grok_work() && self.saved.is_none();
        if cleared {
            self.clear_background_doubt();
        }
        self.finish_wait_if_ready(now, true) || cleared
    }

    /// Grok's subagents have all ended; finish once no shell is left.
    pub fn subagents_ended(&mut self, now: Millis) -> bool {
        let active = self.waiting_on_subagents;
        if active {
            self.waiting_on_subagents = false;
        }
        let saved = self.saved_task_ended(None, true);
        let ended = active || saved;
        let cleared =
            ended && self.background_maybe && !self.doubt_unknown && !self.wait_has_grok_work() && self.saved.is_none();
        if cleared {
            self.clear_background_doubt();
        }
        if active { self.finish_wait_if_ready(now, true) || cleared } else { cleared }
    }

    /// Everything the user has to answer, and since when each kind of it is open.
    pub fn needs(&self) -> Vec<(Need, Millis)> {
        match self.activity {
            Activity::NeedsYou(need) if self.open.is_empty() => vec![(need, self.since)],
            Activity::NeedsYou(_) => self.open.clone(),
            _ => Vec::new(),
        }
    }

    /// Takes in a report that is about no single tool. True when something visible changed.
    pub fn apply(&mut self, signal: Signal, source: Source, now: Millis) -> bool {
        self.apply_call(signal, &Call::default(), source, now)
    }

    /// Takes in a report. True when something visible changed.
    pub fn apply_call(&mut self, signal: Signal, call: &Call, source: Source, now: Millis) -> bool {
        if signal == Signal::Alive {
            if self.activity == Activity::Unknown
                && self.was_working
                && self.last_real > 0
                && now < self.last_real.saturating_add(LONG_SILENCE)
            {
                self.enter(Activity::Working, now);
                self.updated = now.min(self.last_real.saturating_add(LONG_SILENCE));
                return true;
            }
            if matches!(self.activity, Activity::Working | Activity::Background) {
                if self.last_real == 0 {
                    self.last_real = self.updated;
                }
                // Signs of life extend a working turn for at most four hours from the last real report. They do not
                // extend waiting for background work, which has no heartbeat of its own and goes stale after four hours.
                let limit = if self.activity == Activity::Working { LONG_SILENCE } else { 0 };
                self.updated = now.min(self.last_real.saturating_add(limit));
            }
            return false;
        }
        if source == Source::Hook && call.is_plugin() && matches!(signal, Signal::Working | Signal::ChildWorking) {
            if self.activity == Activity::Working {
                self.source = source;
                self.updated = now;
                self.last_real = now;
                self.escaped = None;
                return false;
            }
            let before = (self.activity, self.open.clone());
            let answered = self.is_answered_by(call);
            if answered
                && matches!(self.activity, Activity::NeedsYou(_))
                && let Some(previous) = self.before_ask.take()
            {
                let (activity, since, seen, saved_pending, saved_bg, saved_wait, saved_shells) = previous;
                let current_pending = self.pending;
                let current_bg = self.background_done;
                let current_wait = self.waiting_on_subagents;
                let current_shells = self.grok_shells.clone();
                if let Some(outcome) = current_pending {
                    if current_bg {
                        self.finish(outcome, false, now);
                    } else {
                        self.enter(Activity::Background, now);
                        self.pending = Some(outcome);
                        self.background_done = current_bg;
                        self.waiting_on_subagents = current_wait;
                        self.grok_shells = current_shells;
                        (self.since, self.seen) = (since, seen);
                    }
                } else {
                    match activity {
                        Activity::Background => {
                            self.enter(Activity::Background, now);
                            self.pending = saved_pending;
                        }
                        other => {
                            self.enter(other, now);
                            self.pending = saved_pending;
                        }
                    }
                    self.background_done = saved_bg;
                    self.waiting_on_subagents = saved_wait;
                    self.grok_shells = saved_shells;
                    (self.since, self.seen) = (since, seen);
                }
                self.source = source;
                self.updated = now;
                self.last_real = now;
                return true;
            }
            if !answered {
                self.show_need(now);
            }
            return before != (self.activity, self.open.clone());
        }
        if let Activity::NeedsYou(need) = self.activity {
            self.asked.iter_mut().for_each(|asked| asked.need = asked.need.or(Some(need)));
        }
        let before = (self.activity, self.pending, self.seen, self.open.clone());
        if signal == Signal::Withdrawn {
            // What somebody else has told still stands.
            if self.source == source {
                (self.source, self.updated, self.escaped) = (Source::Process, now, None);
                if matches!(self.activity, Activity::Working | Activity::NeedsYou(_)) {
                    if self.pending.is_some() {
                        if self.activity == Activity::Working {
                            self.wait_or_finish(now);
                        } else {
                            self.continue_work(now);
                        }
                    } else {
                        let lost_background = self.pending.is_some()
                            || self.saved.is_some()
                            || !self.started_background.is_empty()
                            || !self.waiting_tasks.is_empty()
                            || self.wait_has_grok_work();
                        self.enter(Activity::Unknown, now);
                        if lost_background {
                            self.note_background_doubt(true);
                        }
                    }
                }
            }
            return before != (self.activity, self.pending, self.seen, self.open.clone());
        }
        let was_resting = self.title_rested.is_some();
        self.hooked |= source == Source::Hook;
        if source == Source::Title {
            let working = signal == Signal::Working;
            self.title_worked |= working;
            self.title_rested = if working { None } else { self.title_rested.or(Some(now)) };
            self.title_lost = false;
        }
        // Hooks tell about every question, and silence does not answer one.
        let is_asked = matches!(self.activity, Activity::NeedsYou(_)) && self.source == Source::Hook;
        if source < self.source && (is_asked || now.saturating_sub(self.updated) < YIELD) {
            // It rested while it asked. Work means that the user has answered, which hooks tell only after the work.
            // Anything that is printed can contain a report of a program, so that does not count.
            let answered = matches!(self.activity, Activity::NeedsYou(_))
                && source == Source::Title
                && signal == Signal::Working
                && was_resting
                && now.saturating_sub(self.since) >= LATE_FRAME;
            if answered {
                self.escaped = None;
                if self.child_asked() {
                    self.continue_work(now);
                } else {
                    self.main_works(now);
                }
                return true;
            }
            return self.settle(now, true);
        }
        if signal == Signal::Resting && self.activity == Activity::Background {
            return false;
        }
        if source < self.source
            && signal == Signal::Resting
            && matches!(self.activity, Activity::Idle | Activity::Done(_))
        {
            // Nothing new, so the better source still stands.
            return false;
        }
        if (matches!(signal, Signal::Unlisted { outcome: Outcome::Completed }) || matches!(signal, Signal::Idle))
            && self.pending.is_some()
        {
            if self.activity == Activity::Background && !self.background_done && !self.unconfirmed {
                return false;
            }
            if self.activity == Activity::Working {
                self.wait_or_finish(now);
                return true;
            }
            if matches!(self.activity, Activity::NeedsYou(_))
                && self.asked.iter().any(|asked| asked.call.agent.is_some())
            {
                return false;
            }
        }
        let recently_escaped = self.escaped.is_some_and(|at| now.saturating_sub(at) <= CANCELLED);
        let is_cancelled = source == Source::Program
            && matches!(self.activity, Activity::Working | Activity::NeedsYou(_))
            && recently_escaped;
        // A dialog that is closed can be followed by a moment of work before the rest.
        if !(is_cancelled && signal == Signal::Working) {
            self.escaped = None;
        }
        if source == Source::Hook
            && matches!(signal, Signal::Working | Signal::ChildWorking)
            && self.activity != Activity::Working
        {
            (self.title_worked, self.title_rested) = (false, None);
        }
        self.source = source;
        self.updated = now;
        self.last_real = now;
        match signal {
            Signal::Started => {
                let graced = if self.activity == Activity::Background && self.grace {
                    Some(self.waiting_tasks.as_slice())
                } else {
                    self.saved.as_ref().filter(|saved| saved.grace).map(|saved| saved.tasks.as_slice())
                };
                let outside_grace = graced.is_some_and(|ids| {
                    self.started_background.iter().any(|id| !ids.contains(id))
                        || self.waiting_tasks.iter().any(|id| !ids.contains(id))
                        || !self.grok_shells.is_empty()
                        || self.waiting_on_subagents
                        || self.grok_unknown
                });
                let grace = graced.is_some() && !outside_grace;
                let had_background = !grace
                    && (self.activity == Activity::Background
                        || self.pending.is_some()
                        || self.saved.is_some()
                        || !self.started_background.is_empty()
                        || !self.waiting_tasks.is_empty()
                        || self.wait_has_grok_work());
                let mut tasks = self.waiting_tasks.clone();
                for id in self
                    .started_background
                    .iter()
                    .cloned()
                    .chain(self.saved.as_ref().into_iter().flat_map(|saved| saved.tasks.iter().cloned()))
                {
                    if !tasks.contains(&id) {
                        tasks.push(id);
                    }
                }
                let mut shells = self.grok_shells.clone();
                for id in self.saved.as_ref().into_iter().flat_map(|saved| saved.grok_shells.iter().cloned()) {
                    if !shells.contains(&id) {
                        shells.push(id);
                    }
                }
                let subagents =
                    self.waiting_on_subagents || self.saved.as_ref().is_some_and(|saved| saved.waiting_on_subagents);
                let unknown_task = self.grok_unknown || self.saved.as_ref().is_some_and(|saved| saved.grok_unknown);
                let identifiable = tasks.iter().any(|id| !id.is_empty()) || !shells.is_empty() || subagents;
                let unknown = unknown_task || !identifiable;
                self.requested.clear();
                self.grok_shells.clear();
                self.grok_unknown = false;
                self.grok_finished.clear();
                self.owed_notifications.clear();
                self.ended_subagents.clear();
                self.waiting_on_subagents = false;
                self.enter(Activity::Idle, now);
                if had_background {
                    self.waiting_tasks = tasks;
                    self.grok_shells = shells;
                    self.waiting_on_subagents = subagents;
                    self.grok_unknown = unknown_task;
                    self.note_background_doubt(unknown);
                }
            }
            Signal::OwnTurn => {
                self.ended_subagents.clear();
                self.save_wait_for_new_turn();
                self.unconfirmed = false;
                self.grace = false;
                self.note_main_work_in_question();
                self.tools.clear();
                (self.title_worked, self.title_rested) = (false, None);
                self.requested.retain(|requested| requested.agent.is_some());
                if self.asked.is_empty() {
                    self.enter(Activity::Working, now);
                }
            }
            Signal::NewTurn => {
                self.ended_subagents.clear();
                self.save_wait_for_new_turn();
                self.unconfirmed = false;
                self.grace = false;
                self.note_main_work_in_question();
                self.tools.clear();
                (self.title_worked, self.title_rested) = (false, None);
                self.requested.retain(|requested| requested.agent.is_some());
                // Agents also begin one by themselves, while a question is still open. See `prompted`.
                if self.asked.is_empty() {
                    self.enter(Activity::Working, now);
                }
            }
            Signal::Working if source < Source::Hook && self.pending.is_some() => {
                self.enter(Activity::Working, now);
            }
            Signal::Working => {
                if self.is_answered_by(call) {
                    self.main_works(now);
                } else {
                    if self.pending.is_some() {
                        self.save_wait_for_new_turn();
                    } else {
                        self.pending = None;
                        self.background_done = false;
                        self.background_done_at = None;
                        if !self.background_maybe {
                            self.waiting_on_subagents = false;
                        }
                    }
                    self.note_main_work_in_question();
                }
            }
            Signal::NeedsYou(need) => {
                if source == Source::Hook {
                    self.note(call, need);
                }
                if !matches!(self.activity, Activity::NeedsYou(_)) || self.asked.is_empty() {
                    self.enter(Activity::NeedsYou(need), now);
                }
            }
            Signal::Requested | Signal::Pending => {
                let is_known = signal == Signal::Pending && self.requested.iter().any(|known| known.is_same(call));
                if !is_known {
                    if self.requested.len() >= MAX_ASKED {
                        self.requested.remove(0);
                    }
                    self.requested.push(call.clone());
                }
                // It answers nothing that is open.
                if self.asked.is_empty() && call.agent.is_none() {
                    if self.pending.is_some() {
                        self.save_wait_for_new_turn();
                    } else {
                        self.pending = None;
                        self.background_done = false;
                        self.background_done_at = None;
                        self.waiting_on_subagents = false;
                    }
                    self.enter(Activity::Working, now);
                }
            }
            Signal::Notified => {
                // It can be any of them, so it is open until all of them are done.
                let requested = self.requested.clone();
                requested.iter().for_each(|requested| self.note(requested, Need::Permission));
                if requested.is_empty() {
                    self.note(call, Need::Permission);
                }
                self.enter(Activity::NeedsYou(Need::Permission), now);
            }
            Signal::Finished { outcome, background } => {
                self.requested.retain(|requested| requested.agent.is_some());
                self.asked.retain(|asked| background && asked.call.agent.is_some());
                self.clear_background_doubt();
                if self.asked.is_empty() {
                    let mut owed = Vec::new();
                    if !background && outcome == Outcome::Completed {
                        owed = std::mem::take(&mut self.started_background);
                        for id in self.waiting_tasks.drain(..) {
                            if !owed.contains(&id) {
                                owed.push(id);
                            }
                        }
                        if let Some(saved) = self.saved.take() {
                            for id in saved.tasks {
                                if !owed.contains(&id) {
                                    owed.push(id);
                                }
                            }
                        }
                        for id in std::mem::take(&mut self.owed_notifications) {
                            if !owed.contains(&id) {
                                owed.push(id);
                            }
                        }
                    }
                    if !background && outcome == Outcome::Completed && !owed.is_empty() {
                        self.saved = None;
                        self.pending = None;
                        self.grok_shells.clear();
                        self.grok_unknown = false;
                        self.waiting_on_subagents = false;
                        self.background_done = false;
                        self.background_done_at = None;
                        if !matches!(self.activity, Activity::Idle | Activity::Done(_)) {
                            self.finishes = self.finishes.saturating_add(1);
                        }
                        self.enter(Activity::Background, now);
                        self.pending = Some(Outcome::Completed);
                        self.waiting_tasks = owed;
                        self.unconfirmed = true;
                        self.grace = true;
                    } else {
                        if !background {
                            self.saved = None;
                            self.pending = None;
                            self.started_background.clear();
                            self.grok_shells.clear();
                            self.grok_unknown = false;
                            self.waiting_on_subagents = false;
                            self.waiting_tasks.clear();
                        }
                        self.finish(outcome, background, now);
                    }
                } else {
                    // A subagent that goes on asks. The turn is over after that.
                    self.saved = None;
                    self.pending = Some(outcome);
                    self.unconfirmed = false;
                    self.grace = false;
                }
            }
            Signal::Idle => self.unlisted(Outcome::Completed, true, now),
            Signal::Unlisted { outcome } => self.unlisted(outcome, false, now),
            // Children work inside a turn and may outlive it. They never open a new one.
            Signal::ChildWorking => {
                if let Some(id) = call.agent.as_deref() {
                    self.subagent_started(id);
                }
                let matches_task =
                    call.agent.as_deref().is_some_and(|id| self.waiting_tasks.iter().any(|known| known == id));
                if !self.grace && (self.waiting_tasks.is_empty() || matches_task) {
                    self.unconfirmed = false;
                }
                if self.is_answered_by(call) && matches!(self.activity, Activity::NeedsYou(_)) {
                    self.continue_work(now);
                }
            }
            Signal::ChildFinished { background } => {
                if let Some(id) = call.agent.as_deref() {
                    let tracked = self.started_background.iter().any(|known| known == id)
                        || self.waiting_tasks.iter().any(|known| known == id)
                        || self.saved.as_ref().is_some_and(|saved| saved.tasks.iter().any(|known| known == id));
                    self.background_ended(Some(id));
                    if tracked && !self.owed_notifications.iter().any(|known| known == id) {
                        self.owed_notifications.push(id.to_owned());
                    } else if !tracked && !id.is_empty() && !self.ended_subagents.iter().any(|known| known == id) {
                        self.ended_subagents.push(id.to_owned());
                        if self.ended_subagents.len() > MAX_ASKED {
                            self.ended_subagents.remove(0);
                        }
                    }
                    if self.background_done {
                        self.background_done_at.get_or_insert(now);
                    }
                    if background {
                        let remaining = !self.waiting_tasks.is_empty()
                            || !self.started_background.is_empty()
                            || self.saved.as_ref().is_some_and(|saved| {
                                !saved.tasks.is_empty()
                                    || !saved.grok_shells.is_empty()
                                    || saved.waiting_on_subagents
                                    || saved.grok_unknown
                            })
                            || self.wait_has_grok_work();
                        if remaining {
                            self.background_done = false;
                        }
                    } else {
                        self.started_background.clear();
                    }
                }
                let matches_task =
                    call.agent.as_deref().is_some_and(|id| self.waiting_tasks.iter().any(|known| known == id));
                if background && !self.grace && (self.waiting_tasks.is_empty() || matches_task) {
                    self.unconfirmed = false;
                }
                let asked = self.asked.len();
                self.requested.retain(|requested| call.agent.is_none() || requested.agent != call.agent);
                self.asked.retain(|asked| call.agent.is_none() || asked.call.agent != call.agent);
                self.tools.retain(|(open, _)| call.agent.is_none() || open.agent != call.agent);
                if !background
                    && self.asked.is_empty()
                    && self.waiting_tasks.is_empty()
                    && self.saved.is_none()
                    && !self.wait_has_grok_work()
                    && matches!(self.activity, Activity::Done(_) | Activity::Idle)
                {
                    self.clear_background_doubt();
                }
                let saved_ended = self.saved_child_finished(background);
                if !background && self.pending.is_some() && !self.wait_has_grok_work() {
                    self.background_done = true;
                    self.background_done_at.get_or_insert(now);
                }
                if !self.asked.is_empty() {
                    // Another one still asks. The turn ends once it has its answer and is done, too.
                    self.show_need(now);
                    return before != (self.activity, self.pending, self.seen, self.open.clone());
                }
                if asked > 0 {
                    self.continue_work(now);
                }
                if let (false, Some(outcome)) = (background, self.pending) {
                    if self.activity == Activity::Working {
                        if !self.wait_has_grok_work() {
                            self.background_done = true;
                            self.background_done_at.get_or_insert(now);
                        }
                    } else if !self.wait_has_grok_work() {
                        self.finish(outcome, false, now);
                    }
                }
                let _ = saved_ended;
            }
            Signal::Resting if is_cancelled => {
                if self.pending.is_some() && self.activity == Activity::Working {
                    self.wait_or_finish(now);
                } else if self.interrupt_to_wait(now) || self.interrupt_background_started(now) {
                } else {
                    self.finish(Outcome::Interrupted, false, now);
                    self.interrupt_guess = true;
                }
            }
            Signal::Resting => {
                if recently_escaped
                    && matches!(self.activity, Activity::Working | Activity::NeedsYou(_))
                    && (self.interrupt_to_wait(now) || self.interrupt_background_started(now))
                {
                } else {
                    self.rest(now);
                }
            }
            Signal::Alive | Signal::Withdrawn | Signal::Ended => {}
        }
        self.show_need(now);
        before != (self.activity, self.pending, self.seen, self.open.clone())
    }

    fn unlisted(&mut self, outcome: Outcome, idle: bool, now: Millis) {
        if matches!(self.activity, Activity::Done(_)) && outcome == Outcome::Completed {
            let replace = matches!(self.activity, Activity::Done(Outcome::Failed | Outcome::Interrupted));
            if !idle && (self.interrupt_guess || replace) {
                let tasks = (!self.waiting_tasks.is_empty()).then(|| self.waiting_tasks.clone());
                let doubt = self.background_maybe;
                self.finish(Outcome::Completed, false, now);
                if doubt && let Some(tasks) = tasks {
                    self.waiting_tasks = tasks;
                }
            }
        } else if self.activity == Activity::Unknown && self.background_maybe && idle && outcome == Outcome::Completed {
            // An idle report does not lift the doubt left by an unconfirmed background wait.
        } else if self.activity == Activity::Background {
            if outcome == Outcome::Interrupted && self.wait_has_grok_work() {
                self.pending = Some(outcome);
            } else if outcome == Outcome::Completed && self.unconfirmed {
                let outcome = self.pending.unwrap_or(Outcome::Interrupted);
                self.finish_with_background_doubt(outcome, now);
            } else if outcome == Outcome::Completed
                && self.background_done
                && let Some(outcome) = self.pending
            {
                self.finish(outcome, false, now);
            } else if outcome != Outcome::Completed {
                self.requested.retain(|requested| requested.agent.is_some());
                self.finish(outcome, false, now);
            }
        } else if matches!(self.activity, Activity::NeedsYou(_))
            && self.pending.is_some()
            && outcome == Outcome::Completed
        {
            self.wait_or_finish(now);
        } else if outcome == Outcome::Completed && !self.started_background.is_empty() {
            let ids = std::mem::take(&mut self.started_background);
            self.merge_saved_wait();
            self.enter(Activity::Background, now);
            self.pending = Some(Outcome::Completed);
            for id in ids {
                if !self.waiting_tasks.contains(&id) {
                    self.waiting_tasks.push(id);
                }
            }
            self.unconfirmed = true;
            self.grace = false;
        } else if outcome == Outcome::Completed && self.wait_has_grok_work() {
            self.cancel_to_wait(Outcome::Completed, now);
        } else if outcome == Outcome::Completed && self.restore_saved(now) {
            // A newer turn ended without saying anything about the earlier background work.
        } else if outcome == Outcome::Interrupted && self.cancel_to_wait(outcome, now) {
            // A cancelled turn still has Grok background work to wait for.
        } else {
            self.requested.retain(|requested| requested.agent.is_some());
            let kept_tasks =
                (outcome == Outcome::Completed && !self.waiting_tasks.is_empty()).then(|| self.waiting_tasks.clone());
            if outcome == Outcome::Completed
                && self.turn_since_doubt
                && self.pending.is_none()
                && self.saved.is_none()
                && self.waiting_tasks.is_empty()
                && !self.wait_has_grok_work()
                && !self.doubt_unknown
                && self.source == Source::Hook
            {
                self.clear_background_doubt();
            }
            let doubt = self.background_maybe;
            self.finish(outcome, false, now);
            if doubt && let Some(tasks) = kept_tasks {
                self.waiting_tasks = tasks;
            }
        }
    }

    /// Notes a tool that began or ended, so a long tool can keep the working state that was told.
    pub fn note_tool(&mut self, change: ToolChange, call: &Call, now: Millis) {
        let is_vague = call.is_vague();
        match change {
            ToolChange::StartedIfMissing if !is_vague => {
                if self.tools.iter().any(|(open, _)| open.is_same(call)) {
                    if let Some((_, at)) = self.tools.iter_mut().find(|(open, _)| open.is_same(call)) {
                        *at = now;
                    }
                } else {
                    if self.tools.len() >= MAX_ASKED {
                        self.tools.remove(0);
                    }
                    self.tools.push((call.clone(), now));
                }
            }
            ToolChange::Started if !is_vague => {
                if call.id.is_some()
                    && let Some((_, at)) = self.tools.iter_mut().find(|(open, _)| open.is_same(call))
                {
                    *at = now;
                } else {
                    if self.tools.len() >= MAX_ASKED {
                        self.tools.remove(0);
                    }
                    self.tools.push((call.clone(), now));
                }
            }
            ToolChange::Finished if is_vague => {
                self.tools.retain(|(open, _)| open.agent != call.agent);
            }
            ToolChange::Finished if call.id.is_some() => self.tools.retain(|(open, _)| !open.is_same(call)),
            ToolChange::Finished => {
                if let Some(at) = self.tools.iter().position(|(open, _)| open.is_same(call)) {
                    self.tools.remove(at);
                }
            }
            ToolChange::Started | ToolChange::StartedIfMissing => {}
        }
    }

    /// The user has written a prompt, which they cannot while a dialog is open.
    pub fn prompted(&mut self) {
        self.asked.clear();
        self.requested.clear();
    }

    /// The title currently shows work rather than rest.
    pub fn title_shows_work(&self) -> bool {
        self.title_worked && self.title_rested.is_none() && !self.title_lost
    }

    /// The user pressed Escape or Ctrl-C in the terminal of the agent. Not every agent reports what that ended.
    pub fn interrupt(&mut self, now: Millis) {
        self.interrupt_key(now, false);
    }

    pub fn interrupt_key(&mut self, now: Millis, ctrl_c: bool) {
        self.escaped = Some(now);
        self.escaped_ctrl_c = ctrl_c;
    }

    /// A title that belonged to no agent of this terminal no longer shows that the agent works. One that rests, before
    /// or after it, still tells that the turn is over.
    pub fn forget_title_work(&mut self) {
        self.title_lost = true;
    }

    /// Ends what ended without a report. Call it now and then. `is_ours`: we see its terminal, so a question stays until
    /// it is answered there, however long that takes.
    pub fn settle(&mut self, now: Millis, is_ours: bool) -> bool {
        let long_ago = |at: Millis| now.saturating_sub(at) >= SETTLE;
        let rested = self.title_worked && self.title_rested.is_some_and(long_ago);
        let shows_work = self.title_shows_work();
        // A program tells every change through the terminal, and only changes: silence means that it goes on.
        let escaped = self.source != Source::Program && self.escaped.is_some_and(long_ago);
        if escaped && self.activity == Activity::Background {
            self.escaped = None;
            if self.escaped_ctrl_c {
                let outcome = self.pending.unwrap_or(Outcome::Interrupted);
                self.finish_with_background_doubt(outcome, now);
                return true;
            }
        }
        if escaped && self.asked.len() > 1 && long_ago(self.updated) {
            // One key closes one dialog, and they are shown in the order in which they were opened.
            self.escaped = None;
            self.asked.remove(0);
            let before = (self.activity, self.open.clone());
            self.show_need(now);
            return before != (self.activity, self.open.clone());
        }
        let is_over = match self.activity {
            Activity::Working => rested || (escaped && !shows_work),
            Activity::NeedsYou(_) => escaped,
            _ => false,
        };
        if is_over && long_ago(self.updated) {
            self.escaped = None;
            if self.activity == Activity::Working && self.pending.is_some() {
                self.wait_or_finish(now);
            } else if self.child_asked() {
                if self.pending.is_some() {
                    self.continue_work(now);
                } else if self.saved.is_some() {
                    self.enter(Activity::Working, now);
                } else if !(self.interrupt_to_wait(now) || self.interrupt_background_started(now)) {
                    self.enter(Activity::Done(Outcome::Interrupted), now);
                    self.interrupt_guess = true;
                }
            } else if self.interrupt_to_wait(now) {
                // The newer turn ended while earlier background work still runs.
            } else if !self.interrupt_background_started(now) {
                self.enter(Activity::Done(Outcome::Interrupted), now);
                self.interrupt_guess = true;
            }
            return true;
        }
        let has_tool = self.tools.iter().any(|(_, at)| now.saturating_sub(*at) < LONG_SILENCE);
        if self.activity == Activity::Background && self.grace && now.saturating_sub(self.since) >= SETTLE {
            let outcome = self.pending.unwrap_or(Outcome::Completed);
            self.finish(outcome, false, now);
            return true;
        }
        if self.activity == Activity::Background
            && self.unconfirmed
            && now.saturating_sub(self.updated.max(self.since)) >= SETTLE
        {
            let outcome = self.pending.unwrap_or(Outcome::Interrupted);
            self.finish_with_background_doubt(outcome, now);
            return true;
        }
        if self.activity == Activity::Background
            && self.background_done
            && !self.unconfirmed
            && self.background_done_at.is_some_and(|at| now.saturating_sub(at) >= SETTLE)
            && let Some(outcome) = self.pending
        {
            self.finish(outcome, false, now);
            return true;
        }
        let is_stale = match self.activity {
            Activity::Working => !shows_work && !has_tool,
            Activity::Background => now.saturating_sub(self.updated.max(self.since)) >= LONG_SILENCE,
            Activity::NeedsYou(_) => !is_ours,
            _ => false,
        };
        if is_stale && now.saturating_sub(self.updated.max(self.since)) >= STALE {
            if self.activity == Activity::Working && self.pending.is_some() {
                self.wait_or_finish(now);
            } else {
                let lost_background = self.activity == Activity::Background
                    || self.pending.is_some()
                    || self.saved.is_some()
                    || !self.started_background.is_empty()
                    || !self.waiting_tasks.is_empty()
                    || self.wait_has_grok_work();
                self.enter(Activity::Unknown, now);
                if lost_background {
                    self.note_background_doubt(true);
                }
            }
            return true;
        }
        false
    }

    /// The user looked at it.
    pub fn see(&mut self) -> bool {
        !std::mem::replace(&mut self.seen, true)
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const DONE: Signal = Signal::Finished { outcome: Outcome::Completed, background: false };
    const DONE_BUT_BUSY: Signal = Signal::Finished { outcome: Outcome::Completed, background: true };

    /// Status after reports given as (time, source, signal).
    fn after(reports: &[(Millis, Source, Signal)]) -> Status {
        let mut status = Status::found(0);
        for (now, source, signal) in reports {
            status.apply(*signal, *source, *now);
        }
        status
    }

    #[test]
    fn given_finished_turn_when_the_user_looks_then_it_no_longer_asks_for_attention() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (9, Source::Hook, DONE)]);
        let unseen = status.is_unseen();

        // When
        let changed = status.see();

        // Then
        assert!(unseen && changed && !status.is_unseen());
        assert_eq!((status.activity, status.since), (Activity::Done(Outcome::Completed), 9));
    }

    /// Reports of the agent (`""`) or of a subagent about one of its tools.
    fn told(status: &mut Status, reports: &[(Signal, &str, &str)]) {
        for (signal, agent, tool) in reports {
            let agent = (!agent.is_empty()).then(|| (*agent).to_owned());
            let call = Call { agent, tool: Some((*tool).to_owned()), ..Call::default() };
            status.apply_call(*signal, &call, Source::Hook, 1);
        }
    }

    #[rstest]
    #[case::prompt_of_the_user("", Status::prompted)]
    #[case::end_of_the_subagent("a1", |status: &mut Status| told(status, &[(Signal::ChildFinished { background: true }, "a1", "")]))]
    fn given_tool_that_never_ended_when_nobody_can_wait_for_it_any_more_then_it_keeps_no_permission_open(
        #[case] agent: &str,
        #[case] end: fn(&mut Status),
    ) {
        // Given
        let mut status = Status::found(0);
        told(&mut status, &[(Signal::Requested, agent, "ls")]);

        // When
        end(&mut status);
        told(&mut status, &[(Signal::Requested, "", "make"), (Signal::Notified, "", "")]);
        told(&mut status, &[(Signal::Working, "", "make")]);

        // Then
        assert_eq!(status.activity, Activity::Working);
    }

    #[test]
    fn given_finished_turn_when_a_subagent_begins_a_tool_then_the_turn_stays_finished() {
        // Given
        let mut status = after(&[(1, Source::Hook, DONE)]);

        // When
        told(&mut status, &[(Signal::Requested, "a1", "ls")]);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_background_work_when_the_turn_stops_then_it_is_done_only_after_the_last_child() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        status.apply(Signal::ChildWorking, Source::Hook, 3);
        status.apply(Signal::ChildFinished { background: true }, Source::Hook, 4);
        let still = status.activity;
        status.apply(Signal::ChildFinished { background: false }, Source::Hook, 5);

        // Then
        assert_eq!(still, Activity::Background);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_child_activity_after_the_end_when_applied_then_the_turn_stays_finished() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE)]);

        // When
        let changed = status.apply(Signal::ChildWorking, Source::Hook, 3);

        // Then
        assert!(!changed);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_hooks_when_the_title_disagrees_then_hooks_win_until_they_are_silent_for_long() {
        // Given
        let mut status = after(&[(0, Source::Hook, DONE)]);

        // When
        status.apply(Signal::Working, Source::Title, 1_000);
        let soon = status.activity;
        status.apply(Signal::Working, Source::Title, 121_000);

        // Then
        assert_eq!(soon, Activity::Done(Outcome::Completed));
        assert_eq!((status.activity, status.source), (Activity::Working, Source::Title));
    }

    #[test]
    fn given_finished_turn_when_the_title_rests_much_later_then_the_hooks_are_still_the_source() {
        // Given
        let mut status = Status::found(0);
        status.apply(Signal::Finished { outcome: Outcome::Completed, background: false }, Source::Hook, 0);

        // When
        let changed = status.apply(Signal::Resting, Source::Title, YIELD * 2);

        // Then
        assert_eq!((changed, status.source, status.updated), (false, Source::Hook, 0));
    }

    #[test]
    fn given_interrupt_without_a_hook_when_the_title_rests_then_the_turn_ends() {
        // Given
        let mut status = after(&[
            (0, Source::Hook, Signal::NewTurn),
            (100, Source::Title, Signal::Working),
            (5_000, Source::Title, Signal::Resting),
        ]);

        // When
        let early = status.settle(6_000, true);
        let later = status.settle(8_000, true);

        // Then
        assert_eq!((early, later), (false, true));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[test]
    fn given_title_that_never_showed_work_when_settling_then_the_turn_goes_on() {
        // Given
        let mut status = after(&[(0, Source::Hook, Signal::NewTurn), (10, Source::Title, Signal::Resting)]);

        // When
        let settled = status.settle(60_000, true);

        // Then
        assert!(!settled);
        assert_eq!(status.activity, Activity::Working);
    }

    #[test]
    fn given_only_titles_when_an_agent_works_and_rests_then_it_is_idle_first_and_done_later() {
        // Given
        let mut status = after(&[(1, Source::Title, Signal::Resting)]);
        let first = status.activity;

        // When
        status.apply(Signal::Working, Source::Title, 2);
        status.apply(Signal::Resting, Source::Title, 3);

        // Then
        assert_eq!((first, status.activity), (Activity::Idle, Activity::Done(Outcome::Completed)));
    }

    const ASKS: Signal = Signal::NeedsYou(Need::Permission);

    #[test]
    fn given_question_when_the_title_works_again_after_a_rest_then_it_was_answered() {
        // Given
        let mut status = after(&[
            (0, Source::Hook, Signal::NewTurn),
            (100, Source::Title, Signal::Working),
            (5_000, Source::Hook, ASKS),
            (5_100, Source::Title, Signal::Resting),
        ]);

        // When
        status.apply(Signal::Working, Source::Title, 5_200);
        let late_frame = status.activity;
        status.apply(Signal::Resting, Source::Title, 5_300);
        status.apply(Signal::Working, Source::Title, 9_000);

        // Then
        assert_eq!((late_frame, status.activity), (Activity::NeedsYou(Need::Permission), Activity::Working));
    }

    #[rstest]
    #[case::program_tells_only_changes(Source::Program, Signal::Working, Activity::Working)]
    #[case::program_that_asks(Source::Program, ASKS, Activity::NeedsYou(Need::Permission))]
    #[case::hooks_do_not_tell_every_end(Source::Hook, Signal::Working, Activity::Done(Outcome::Interrupted))]
    fn given_report_when_the_user_presses_escape_and_nothing_follows_then_it_ends_unless_its_end_would_be_told(
        #[case] source: Source,
        #[case] signal: Signal,
        #[case] expected: Activity,
    ) {
        // Given
        let mut status = after(&[(0, source, signal)]);

        // When
        status.interrupt(9_000);
        status.settle(12_000, true);

        // Then
        assert_eq!(status.activity, expected);
    }

    #[test]
    fn given_agent_whose_hooks_fell_silent_when_it_reports_itself_then_a_key_does_not_end_its_work() {
        // Given
        let mut status = after(&[(0, Source::Hook, Signal::NewTurn), (121_000, Source::Program, Signal::Working)]);

        // When
        status.interrupt(125_000);
        status.settle(130_000, true);

        // Then
        assert_eq!(status.activity, Activity::Working);
    }

    #[rstest]
    #[case::at_once(9_200, Outcome::Interrupted)]
    #[case::much_later(20_000, Outcome::Completed)]
    fn given_program_at_work_when_it_rests_after_a_key_then_only_soon_after_it_was_interrupted(
        #[case] rests: Millis,
        #[case] expected: Outcome,
    ) {
        // Given
        let mut status = after(&[(0, Source::Program, Signal::Working)]);
        status.interrupt(9_000);

        // When
        status.apply(Signal::Resting, Source::Program, rests);

        // Then
        assert_eq!(status.activity, Activity::Done(expected));
    }

    #[test]
    fn given_question_of_a_program_when_a_key_closes_it_then_a_moment_of_work_does_not_make_it_done() {
        // Given
        let mut status = after(&[(1_000, Source::Program, ASKS)]);
        status.interrupt(9_000);

        // When
        status.apply(Signal::Working, Source::Program, 9_050);
        status.apply(Signal::Resting, Source::Program, 9_100);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[rstest]
    #[case::work(Source::Program, Signal::Working, Activity::Unknown)]
    #[case::question(Source::Program, ASKS, Activity::Unknown)]
    #[case::result(Source::Program, Signal::Resting, Activity::Idle)]
    #[case::told_by_hooks(Source::Hook, Signal::Working, Activity::Working)]
    fn given_status_when_the_program_withdraws_its_report_then_only_what_it_had_told_becomes_unknown(
        #[case] source: Source,
        #[case] signal: Signal,
        #[case] expected: Activity,
    ) {
        // Given
        let mut status = after(&[(0, source, signal)]);

        // When
        status.apply(Signal::Withdrawn, Source::Program, 300_000);

        // Then
        assert_eq!(status.activity, expected);
    }

    #[test]
    fn given_question_when_the_user_closes_it_and_nothing_follows_then_the_turn_was_interrupted() {
        // Given
        let mut closed = after(&[(0, Source::Hook, Signal::NewTurn), (5_000, Source::Hook, ASKS)]);
        let mut goes_on = closed.clone();
        closed.interrupt(9_000);
        goes_on.interrupt(9_000);
        goes_on.apply(ASKS, Source::Hook, 9_500);

        // When
        let settled = [closed.settle(11_000, true), closed.settle(12_000, true), goes_on.settle(60_000, true)];

        // Then
        assert_eq!(settled, [false, true, false]);
        assert_eq!(closed.activity, Activity::Done(Outcome::Interrupted));
        assert_eq!(goes_on.activity, Activity::NeedsYou(Need::Permission));
    }

    #[test]
    fn given_working_agent_when_escape_only_closes_a_menu_then_its_title_keeps_it_working() {
        // Given
        let mut shown = after(&[(0, Source::Hook, Signal::NewTurn), (100, Source::Title, Signal::Working)]);
        let mut without_title = after(&[(0, Source::Hook, Signal::NewTurn)]);
        shown.interrupt(10_000);
        without_title.interrupt(10_000);

        // When
        let settled = (shown.settle(20_000, true), without_title.settle(20_000, true));

        // Then
        assert_eq!(settled, (false, true));
        assert_eq!(shown.activity, Activity::Working);
    }

    #[test]
    fn given_agent_that_is_silent_for_long_when_settling_then_only_what_we_can_still_see_is_claimed() {
        // Given
        let half_an_hour = 30 * 60 * 1000;
        let mut working = after(&[(0, Source::Hook, Signal::NewTurn)]);
        let mut asks_here = after(&[(0, Source::Hook, ASKS)]);
        let mut asks_elsewhere = asks_here.clone();

        // When
        let early = working.settle(half_an_hour - 1, true);
        let late = [working.settle(half_an_hour, true), asks_here.settle(half_an_hour, true)];
        asks_elsewhere.settle(half_an_hour, false);

        // Then
        assert_eq!((early, late), (false, [true, false]));
        assert_eq!((working.activity, asks_elsewhere.activity), (Activity::Unknown, Activity::Unknown));
        assert_eq!(asks_here.activity, Activity::NeedsYou(Need::Permission));
    }

    const PERMISSION: Signal = Signal::NeedsYou(Need::Permission);
    const QUESTION: Signal = Signal::NeedsYou(Need::Question);

    fn call(agent: &str, id: &str, input: &str) -> Call {
        let known = |text: &str| Some(text.to_owned()).filter(|text| !text.is_empty());
        Call { agent: known(agent), id: known(id), tool: None, input: known(input) }
    }

    /// Orca: `isParallelSiblingCompletionDuringQuestion` and the wait of a child in
    /// `src/shared/agent-hook-listener/providers/claude/claude-events.ts`.
    #[rstest]
    #[case::another_tool(call("", "", "bash"), Signal::Working, call("", "t-read", "read"), true)]
    #[case::another_tool_by_its_id(call("", "t-ask", "a"), Signal::Working, call("", "t-read", "a"), true)]
    #[case::the_tool_itself(call("", "", "bash"), Signal::Working, call("", "t-bash", "bash"), false)]
    #[case::answered_tool_with_another_input(call("", "t-ask", "a"), Signal::Working, call("", "t-ask", "b"), false)]
    #[case::end_of_all_tools(call("", "t-ask", "a"), Signal::Working, call("", "", ""), false)]
    #[case::another_child(call("a", "", "bash"), Signal::ChildWorking, call("b", "t-read", "read"), true)]
    #[case::the_child_itself(call("a", "", "bash"), Signal::ChildWorking, call("a", "t-bash", "bash"), false)]
    #[case::main_agent_while_a_child_asks(call("a", "", "bash"), Signal::Working, call("", "t", "x"), true)]
    #[case::end_of_another_child(call("a", "", "x"), Signal::ChildFinished { background: true }, call("b", "", ""), true)]
    #[case::end_of_the_child(call("a", "", "x"), Signal::ChildFinished { background: true }, call("a", "", ""), false)]
    #[case::end_of_the_turn_while_a_child_asks(call("a", "", "x"), DONE_BUT_BUSY, call("", "", ""), true)]
    #[case::turn_the_agent_began_itself(call("a", "", "x"), Signal::NewTurn, call("", "", ""), true)]
    #[case::turn_the_agent_began_itself_while_it_asks(call("", "", "x"), Signal::NewTurn, call("", "", ""), true)]
    #[case::end_of_everything(call("a", "", "x"), DONE, call("", "", ""), false)]
    fn given_open_question_when_something_else_is_reported_then_it_stays_open(
        #[case] asked: Call,
        #[case] signal: Signal,
        #[case] about: Call,
        #[case] is_open: bool,
    ) {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(PERMISSION, &asked, Source::Hook, 2);

        // When
        status.apply_call(signal, &about, Source::Hook, 3);

        // Then
        assert_eq!(status.activity == Activity::NeedsYou(Need::Permission), is_open, "{status:?}");
    }

    #[rstest]
    #[case::question_comes_later(PERMISSION, QUESTION, &[(Need::Permission, 3), (Need::Question, 5)])]
    #[case::permission_comes_later(QUESTION, PERMISSION, &[(Need::Permission, 4), (Need::Permission, 4)])]
    fn given_permission_and_question_when_both_are_open_then_the_permission_is_shown_until_it_is_answered(
        #[case] first: Signal,
        #[case] second: Signal,
        #[case] expected: &[(Need, Millis)],
    ) {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(first, &call("", "1", "x"), Source::Hook, 3);
        status.apply_call(second, &call("", "2", "y"), Source::Hook, 4);
        let both = (status.activity, status.since);

        // When
        status.apply_call(Signal::Working, &call("", "1", "x"), Source::Hook, 5);
        let one = (status.activity, status.since);

        // Then
        let expected: Vec<_> = expected.iter().map(|(need, since)| (Activity::NeedsYou(*need), *since)).collect();
        assert_eq!([both, one].as_slice(), expected);
    }

    #[test]
    fn given_permission_that_is_open_when_a_question_follows_then_both_are_told_with_their_own_times() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(PERMISSION, &call("", "1", "x"), Source::Hook, 3);
        let first = status.needs();

        // When
        status.apply_call(QUESTION, &call("", "2", "y"), Source::Hook, 4);
        status.apply_call(QUESTION, &call("", "3", "z"), Source::Hook, 5);
        let both = status.needs();
        status.apply_call(Signal::Working, &call("", "2", "y"), Source::Hook, 6);
        status.apply_call(Signal::Working, &call("", "3", "z"), Source::Hook, 7);

        // Then
        assert_eq!(first, [(Need::Permission, 3)]);
        assert_eq!(both, [(Need::Permission, 3), (Need::Question, 4)]);
        assert_eq!(status.needs(), [(Need::Permission, 3)]);
    }

    #[rstest]
    #[case::permission(Need::Permission)]
    #[case::question(Need::Question)]
    fn given_need_kept_by_an_older_version_when_something_else_is_reported_then_it_is_still_the_same(
        #[case] need: Need,
    ) {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(Signal::NeedsYou(need), &call("", "1", "x"), Source::Hook, 3);
        let mut kept = serde_json::to_value(&status).unwrap();
        kept.as_object_mut().unwrap().remove("open");
        kept["asked"][0].as_object_mut().unwrap().remove("need");
        let mut old: Status = serde_json::from_value(kept).unwrap();

        // When
        old.apply_call(Signal::Working, &call("", "2", "y"), Source::Hook, 4);

        // Then
        assert_eq!((old.activity, old.since), (Activity::NeedsYou(need), 3));
    }

    #[test]
    fn given_open_permission_when_a_question_without_a_name_is_reported_then_the_permission_is_still_shown() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(PERMISSION, &call("", "1", "x"), Source::Hook, 3);

        // When
        status.apply(QUESTION, Source::Hook, 4);

        // Then
        assert_eq!(status.activity, Activity::NeedsYou(Need::Permission));
    }

    #[rstest]
    #[case::question_of_the_agent((PERMISSION, call("", "1", "x")), (QUESTION, call("", "", "")))]
    #[case::question_of_a_subagent((PERMISSION, call("a", "1", "x")), (QUESTION, call("a", "", "")))]
    #[case::permission_first((PERMISSION, call("", "", "")), (QUESTION, call("", "2", "y")))]
    fn given_open_need_when_one_of_another_kind_follows_and_one_of_both_has_no_name_then_both_are_told(
        #[case] first: (Signal, Call),
        #[case] second: (Signal, Call),
    ) {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(first.0, &first.1, Source::Hook, 3);

        // When
        let has_changed = status.apply_call(second.0, &second.1, Source::Hook, 4);

        // Then
        assert!(has_changed);
        assert_eq!(status.needs(), [(Need::Permission, 3), (Need::Question, 4)]);
    }

    #[test]
    fn given_question_that_is_also_told_as_a_permission_without_a_name_when_it_is_answered_then_nothing_is_open() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(QUESTION, &call("", "1", "ask"), Source::Hook, 3);
        status.apply(PERMISSION, Source::Hook, 4);

        // When
        status.apply_call(Signal::Working, &call("", "1", "ask"), Source::Hook, 5);

        // Then
        assert_eq!((status.needs(), status.activity), (vec![], Activity::Working));
    }

    #[test]
    fn given_question_without_a_name_beside_a_permission_when_that_tool_is_done_then_the_question_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(PERMISSION, &call("", "1", "x"), Source::Hook, 3);
        status.apply(QUESTION, Source::Hook, 4);

        // When
        status.apply_call(Signal::Working, &call("", "1", "x"), Source::Hook, 5);
        let left = status.needs();
        status.apply_call(Signal::Working, &call("", "2", "y"), Source::Hook, 6);

        // Then
        assert_eq!((left, status.needs()), (vec![(Need::Question, 4)], vec![]));
    }

    #[test]
    fn given_question_before_a_permission_when_it_is_closed_with_escape_then_something_has_changed() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(QUESTION, &call("", "1", "x"), Source::Hook, 3);
        status.apply_call(PERMISSION, &call("a", "2", "y"), Source::Hook, 4);
        status.interrupt(1_000);

        // When
        let has_changed = status.settle(10_000, true);

        // Then
        assert_eq!((has_changed, status.needs()), (true, vec![(Need::Permission, 4)]));
    }

    #[test]
    fn given_two_open_questions_when_one_is_answered_then_the_other_still_needs_the_user() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply_call(PERMISSION, &call("a", "", "x"), Source::Hook, 3);
        status.apply_call(PERMISSION, &call("b", "", "y"), Source::Hook, 4);

        // When
        status.apply_call(Signal::ChildWorking, &call("a", "1", "x"), Source::Hook, 5);
        let first = status.activity;
        status.apply_call(Signal::ChildWorking, &call("b", "2", "y"), Source::Hook, 6);
        let second = status.activity;
        status.apply_call(Signal::ChildFinished { background: false }, &call("b", "", ""), Source::Hook, 7);

        // Then
        assert_eq!((first, second), (Activity::NeedsYou(Need::Permission), Activity::Background));
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_ended_turn_with_an_open_question_when_another_child_ends_then_the_turn_ends_only_after_the_answer() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply_call(PERMISSION, &call("a", "", "x"), Source::Hook, 3);

        // When
        status.apply_call(Signal::ChildFinished { background: false }, &call("b", "", ""), Source::Hook, 4);
        let asking = status.activity;
        status.apply_call(Signal::ChildFinished { background: false }, &call("a", "", ""), Source::Hook, 5);

        // Then
        assert_eq!(asking, Activity::NeedsYou(Need::Permission));
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_two_open_questions_when_escape_closes_them_then_it_waits_for_background_work() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply_call(PERMISSION, &call("a", "", "x"), Source::Hook, 3);
        status.apply_call(PERMISSION, &call("b", "", "y"), Source::Hook, 4);

        // When
        status.interrupt(1_000);
        status.settle(10_000, true);
        let first = status.activity;
        status.settle(20_000, true);
        let second = status.activity;
        status.interrupt(21_000);
        status.settle(30_000, true);

        // Then
        assert_eq!((first, second), (Activity::NeedsYou(Need::Permission), Activity::NeedsYou(Need::Permission)));
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_dismissed_question_of_a_subagent_when_the_user_writes_a_prompt_then_the_agent_works() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(PERMISSION, &call("a", "", "x"), Source::Hook, 2);

        // When
        status.prompted();
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // Then
        assert_eq!(status.activity, Activity::Working);
    }

    #[rstest]
    #[case::spinner_after_long_silence(&[(126_000, Source::Title, Signal::Working)])]
    #[case::rest_after_long_silence(&[(126_000, Source::Title, Signal::Resting)])]
    #[case::printed_report(&[(3_000, Source::Title, Signal::Resting), (5_000, Source::Program, Signal::Working)])]
    #[case::printed_report_after_long_silence(&[(126_000, Source::Program, Signal::Working)])]
    fn given_question_of_a_hook_when_a_lesser_source_differs_then_it_stays_open(
        #[case] reports: &[(Millis, Source, Signal)],
    ) {
        // Given
        let asked = [(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, PERMISSION)];

        // When
        let status = after(&[&asked, reports].concat());

        // Then
        assert_eq!(status.activity, Activity::NeedsYou(Need::Permission));
    }

    #[test]
    fn given_background_work_when_silent_for_long_then_it_waits_until_the_longest_silence() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let waiting = status.activity;

        // When / Then
        assert_eq!(waiting, Activity::Background);
        assert!(!status.settle(2 + LONG_SILENCE - 1, true));
        assert_eq!(status.activity, Activity::Background);
        assert!(status.settle(2 + LONG_SILENCE, true));
        assert_eq!(status.activity, Activity::Unknown);
    }

    #[test]
    fn given_background_work_when_a_later_turn_end_has_no_background_then_it_is_done() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let waiting = status.activity;

        // When
        let changed = status.apply(DONE, Source::Hook, 3);

        // Then
        assert_eq!(
            (waiting, changed, status.activity),
            (Activity::Background, true, Activity::Done(Outcome::Completed))
        );
    }

    #[test]
    fn given_background_work_when_the_title_rests_then_it_waits_and_ctrl_c_settles_with_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        status.apply(Signal::Resting, Source::Title, YIELD * 2);
        let rested = status.activity;
        status.interrupt_key(YIELD * 2 + 1, true);
        status.settle(YIELD * 2 + 1 + SETTLE, true);

        // Then
        assert_eq!((rested, status.activity), (Activity::Background, Activity::Done(Outcome::Completed)));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_background_work_when_its_child_question_is_answered_then_it_waits_for_the_background_work_again() {
        // Given
        let mut status = after(&[
            (1, Source::Hook, Signal::NewTurn),
            (2, Source::Title, Signal::Working),
            (3, Source::Hook, DONE_BUT_BUSY),
            (4, Source::Title, Signal::Resting),
        ]);
        let asked = call("a1", "q1", "");
        status.apply_call(PERMISSION, &asked, Source::Hook, 5);

        // When
        let changed = status.apply_call(Signal::ChildWorking, &asked, Source::Hook, 6);

        // Then
        assert!(changed);
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
        assert!(!status.settle(6 + SETTLE, true));
        assert_eq!(status.activity, Activity::Background);
    }

    #[test]
    fn given_background_work_when_the_main_agent_asks_and_is_answered_then_it_works() {
        // Given
        let mut status = after(&[
            (1, Source::Hook, Signal::NewTurn),
            (2, Source::Title, Signal::Working),
            (3, Source::Hook, DONE_BUT_BUSY),
            (4, Source::Title, Signal::Resting),
        ]);
        let asked = call("", "q1", "");
        status.apply_call(PERMISSION, &asked, Source::Hook, 5);

        // When
        let changed = status.apply_call(Signal::Working, &asked, Source::Hook, 6);

        // Then
        assert!(changed);
        assert_eq!((status.activity, status.pending), (Activity::Working, None));
    }

    #[test]
    fn given_background_work_when_the_main_agent_begins_a_tool_then_it_works_and_keeps_working_after_a_child_stops() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let tool = call("", "t1", "edit");

        // When
        let began = status.apply_call(Signal::Working, &tool, Source::Hook, 3);
        let child_stopped =
            status.apply_call(Signal::ChildFinished { background: false }, &call("a1", "", ""), Source::Hook, 4);

        // Then
        assert!(began);
        assert_eq!((status.activity, status.pending), (Activity::Working, None));
        assert!(!child_stopped);
        assert_eq!(status.activity, Activity::Working);
    }

    #[test]
    fn given_background_work_when_an_unlisted_end_arrives_then_it_keeps_waiting() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 3);
        let after_unlisted = status.activity;
        status.apply(DONE, Source::Hook, 4);

        // Then
        assert_eq!((after_unlisted, status.activity), (Activity::Background, Activity::Done(Outcome::Completed)));
    }

    #[test]
    fn given_background_work_when_only_the_title_shows_work_and_rests_then_it_keeps_waiting() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        status.apply(Signal::Working, Source::Title, 2 + YIELD + 1);
        let working = (status.activity, status.pending);
        status.apply(Signal::Resting, Source::Title, 2 + YIELD + 2);

        // Then
        assert_eq!((working.0, working.1), (Activity::Working, Some(Outcome::Completed)));
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_background_work_when_a_child_hook_precedes_a_resting_title_then_settling_returns_to_waiting() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let work = 2 + YIELD + 1;
        status.apply(Signal::Working, Source::Title, work);

        // When
        status.apply_call(Signal::ChildWorking, &call("a1", "t1", "edit"), Source::Hook, work + 1_000);
        status.apply(Signal::Resting, Source::Title, work + 2_000);
        let changed = status.settle(work + 2_000 + SETTLE, true);

        // Then
        assert!(changed);
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_title_work_with_background_work_when_an_unlisted_end_arrives_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::Working, Source::Title, 2 + YIELD + 1);

        // When
        let changed = status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 2 + YIELD + 2);

        // Then
        assert!(changed);
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_background_work_when_a_program_report_shows_work_and_rests_then_it_keeps_waiting() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        status.apply(Signal::Working, Source::Program, 2 + YIELD + 1);
        let working = (status.activity, status.pending);
        status.apply(Signal::Resting, Source::Program, 2 + YIELD + 2);

        // Then
        assert_eq!(working, (Activity::Working, Some(Outcome::Completed)));
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_background_work_when_a_resting_title_arrives_then_the_wait_is_not_extended() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        let changed = status.apply(Signal::Resting, Source::Title, 100);

        // Then
        assert!(!changed);
        assert_eq!((status.activity, status.updated), (Activity::Background, 2));
    }

    #[test]
    fn given_a_title_work_frame_without_a_hook_when_interrupted_and_resting_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let work = 2 + YIELD + 1;
        status.apply(Signal::Working, Source::Title, work);
        status.interrupt(work + 1);

        // When
        status.apply(Signal::Resting, Source::Title, work + 2);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_background_work_when_a_plugin_tool_reports_then_the_wait_is_untouched() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let plugin = Call { id: Some("toolu_plugin_1".into()), tool: Some("Read".into()), ..Call::default() };

        // When
        let changed = status.apply_call(Signal::Working, &plugin, Source::Hook, 3);

        // Then
        assert!(!changed);
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_a_working_turn_when_a_plugin_tool_reports_then_time_refreshes_but_finished_turn_is_not_reopened() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        let plugin = Call { id: Some("toolu_plugin_1".into()), ..Call::default() };

        // When
        status.apply_call(Signal::Working, &plugin, Source::Hook, 50);
        let working = (status.activity, status.updated);
        status.apply(DONE, Source::Hook, 60);
        status.apply_call(Signal::Working, &plugin, Source::Hook, 70);

        // Then
        assert_eq!(working, (Activity::Working, 50));
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_copilot_started_twice_without_an_id_when_one_ends_then_no_tool_stays_open() {
        // Given
        let mut status = after(&[(0, Source::Hook, Signal::NewTurn)]);
        let tool = call("", "", "bash");
        status.apply_call(Signal::Working, &tool, Source::Hook, 1);
        status.note_tool(ToolChange::StartedIfMissing, &tool, 1);
        status.note_tool(ToolChange::StartedIfMissing, &tool, 2);

        // When
        status.note_tool(ToolChange::Finished, &tool, 3);
        let stale = status.settle(3 + STALE, true);

        // Then
        assert_eq!(status.tools.len(), 0);
        assert!(stale);
    }

    #[test]
    fn given_background_work_when_a_terminal_report_withdraws_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::Working, Source::Program, 2 + YIELD + 1);

        // When
        status.apply(Signal::Withdrawn, Source::Program, 2 + YIELD + 2);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_a_subagent_only_wait_when_a_child_asks_and_ends_then_it_is_done() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.mark_waiting_on_subagents();
        let asked = call("a1", "q1", "");
        status.apply_call(PERMISSION, &asked, Source::Hook, 3);
        status.apply_call(Signal::ChildWorking, &asked, Source::Hook, 4);

        // When
        let changed = status.subagents_ended(5);

        // Then
        assert!(!changed);
        assert_eq!(status.activity, Activity::Background);
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 6);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_a_background_wait_when_a_plugin_question_is_answered_then_the_wait_ends_on_child_stop() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let plugin = Call { id: Some("toolu_plugin_1".into()), ..Call::default() };
        status.apply_call(Signal::NeedsYou(Need::Permission), &plugin, Source::Hook, 3);

        // When
        status.apply_call(Signal::Working, &plugin, Source::Hook, 4);
        let answered = (status.activity, status.pending);
        status.apply_call(Signal::ChildFinished { background: false }, &call("a1", "", ""), Source::Hook, 5);

        // Then
        assert_eq!(answered, (Activity::Background, Some(Outcome::Completed)));
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_a_shell_wait_when_grok_tasks_complete_then_it_waits_for_the_next_turn_report() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into(), "b2".into()], false, false);

        // When
        let first = status.grok_task_completed("b1 done", 3);
        let still = status.activity;
        let second = status.grok_task_completed("b2 done", 4);
        let after_tasks = status.activity;
        status.apply(DONE, Source::Hook, 5);

        // Then
        assert!(!first);
        assert_eq!((still, second, after_tasks), (Activity::Background, false, Activity::Background));
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_cancelled_grok_shell_wait_when_its_last_task_completes_then_it_is_interrupted() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into(), "b2".into()], false, false);
        status.apply(Signal::Unlisted { outcome: Outcome::Interrupted }, Source::Hook, 3);
        let waiting = (status.activity, status.pending);

        // When
        status.grok_task_completed("b1 done", 4);
        status.grok_task_completed("b2 done", 5);

        // Then
        assert_eq!(waiting, (Activity::Background, Some(Outcome::Interrupted)));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[test]
    fn given_new_turn_background_wait_when_child_ends_and_then_escape_then_it_is_interrupted() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.apply_call(Signal::ChildFinished { background: false }, &call("a1", "", ""), Source::Hook, 4);
        status.interrupt(5);

        // When
        status.settle(5 + SETTLE, true);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[test]
    fn given_new_turn_background_wait_when_second_prompt_and_escape_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.apply(Signal::NewTurn, Source::Hook, 4);
        status.interrupt(5);

        // When
        status.settle(5 + SETTLE, true);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Interrupted)));
    }

    #[test]
    fn given_new_turn_background_wait_when_main_question_is_closed_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.apply_call(PERMISSION, &call("", "q1", ""), Source::Hook, 4);
        status.interrupt(5);

        // When
        status.settle(5 + SETTLE, true);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Interrupted)));
    }

    #[test]
    fn given_new_turn_background_wait_when_grok_task_ends_then_escape_does_not_restore_it() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.grok_task_completed("b1 done", 4);
        status.interrupt(5);

        // When
        status.settle(5 + SETTLE, true);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[test]
    fn given_background_wait_when_child_question_is_closed_with_escape_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply_call(PERMISSION, &call("a1", "q1", ""), Source::Hook, 3);
        status.interrupt(4);

        // When
        status.settle(4 + SETTLE, true);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_started_grok_shells_when_another_prompt_starts_then_they_are_kept() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.grok_task_started("b2");
        status.apply(Signal::NewTurn, Source::Hook, 2);

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Interrupted }, Source::Hook, 3);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Interrupted)));
    }

    #[test]
    fn given_owned_prompt_when_shells_are_listed_then_it_keeps_the_running_ids() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into(), "b2".into()], false, false);
        status.grok_task_completed("b1 done", 3);
        status.apply(Signal::OwnTurn, Source::Hook, 4);

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Interrupted }, Source::Hook, 5);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Interrupted)));
        let finished = status.grok_task_completed("b2 done", 6);
        assert!(finished);
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[test]
    fn given_new_turn_after_long_silence_when_title_rests_after_escape_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        let work = 3 + YIELD + 1;
        status.apply(Signal::Working, Source::Title, work);
        status.interrupt(work + 1);

        // When
        status.apply(Signal::Resting, Source::Title, work + 2);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Interrupted)));
    }

    #[test]
    fn given_grok_child_stops_when_a_shell_remains_then_the_wait_stays_in_background() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], true, false);
        status.apply(Signal::Working, Source::Title, 2 + YIELD + 1);

        // When
        status.apply_call(
            Signal::ChildFinished { background: false },
            &call("a1", "", ""),
            Source::Hook,
            2 + YIELD + 2,
        );
        status.apply(Signal::Resting, Source::Title, 2 + 2 * YIELD + 2);

        // Then
        assert_eq!(status.activity, Activity::Background);
    }

    #[test]
    fn given_cancelled_new_turn_when_grok_shell_started_then_it_waits_for_its_completion() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.grok_task_started("b2");
        status.apply(Signal::Unlisted { outcome: Outcome::Interrupted }, Source::Hook, 2);

        // When
        let waiting = (status.activity, status.pending);
        status.grok_task_completed("b2 done", 3);

        // Then
        assert_eq!(waiting, (Activity::Background, Some(Outcome::Interrupted)));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[test]
    fn given_background_plugin_question_when_child_ends_before_answer_then_done_is_unseen() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let plugin = Call { id: Some("toolu_plugin_1".into()), ..Call::default() };
        status.apply_call(Signal::NeedsYou(Need::Question), &plugin, Source::Hook, 3);
        status.apply_call(Signal::ChildFinished { background: false }, &call("a1", "", ""), Source::Hook, 4);

        // When
        let changed = status.apply_call(Signal::Working, &plugin, Source::Hook, 5);

        // Then
        assert!(changed);
        assert_eq!((status.activity, status.since, status.seen), (Activity::Done(Outcome::Completed), 5, false));
    }

    #[test]
    fn given_background_work_when_a_new_turn_is_interrupted_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply(DONE_BUT_BUSY, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.interrupt(4);

        // When
        status.apply(Signal::Resting, Source::Title, 5);
        status.settle(5 + SETTLE, true);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Interrupted)));
    }

    #[test]
    fn given_grok_wait_when_main_question_receives_unlisted_end_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.apply_call(PERMISSION, &call("", "", ""), Source::Hook, 3);

        // When
        let changed = status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 4);

        // Then
        assert!(changed);
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_grok_task_ids_when_one_is_a_prefix_of_another_then_only_the_named_one_ends() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into(), "b10".into()], false, false);

        // When
        let changed = status.grok_task_completed("b10 done", 3);

        // Then
        assert!(!changed);
        assert_eq!(status.activity, Activity::Background);
    }

    #[test]
    fn given_title_work_with_a_grok_shell_wait_when_the_shell_ends_then_the_next_rest_finishes() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.apply(Signal::Working, Source::Title, 2 + YIELD + 1);

        // When
        status.grok_task_completed("b1 done", 2 + YIELD + 2);
        status.apply(Signal::Resting, Source::Title, 2 + YIELD + 3);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_a_background_wait_when_a_child_question_is_open_then_unlisted_end_keeps_it() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply_call(PERMISSION, &call("a1", "", ""), Source::Hook, 3);

        // When
        let changed = status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 4);

        // Then
        assert!(!changed);
        assert_eq!(status.activity, Activity::NeedsYou(Need::Permission));
    }

    #[test]
    fn given_two_open_questions_when_a_plugin_question_is_answered_then_the_other_stays_open() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        let plugin = Call { id: Some("toolu_plugin_1".into()), ..Call::default() };
        let other = call("", "q1", "");
        status.apply_call(Signal::NeedsYou(Need::Permission), &plugin, Source::Hook, 2);
        status.apply_call(Signal::NeedsYou(Need::Question), &other, Source::Hook, 3);

        // When
        let changed = status.apply_call(Signal::Working, &plugin, Source::Hook, 4);

        // Then
        assert!(changed);
        assert_eq!(status.needs(), [(Need::Question, 3)]);
    }

    #[test]
    fn given_a_subagent_only_wait_when_its_subagents_end_then_it_is_done() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.mark_waiting_on_subagents();

        // When
        let changed = status.subagents_ended(3);

        // Then
        assert!(!changed);
        assert_eq!(status.activity, Activity::Background);
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 4);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_background_work_when_an_unlisted_failure_arrives_then_it_fails() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        let changed = status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 3);

        // Then
        assert!(changed);
        assert_eq!(status.activity, Activity::Done(Outcome::Failed));
    }

    #[test]
    fn given_background_work_when_an_ignored_unlisted_end_arrives_then_the_wait_is_not_extended() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        let changed = status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 100);

        // Then
        assert!(!changed);
        assert_eq!((status.activity, status.updated), (Activity::Background, 2));
    }

    #[test]
    fn given_title_work_with_background_work_when_a_child_ends_then_it_keeps_working_until_it_rests() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let work = 2 + YIELD + 1;
        status.apply(Signal::Working, Source::Title, work);

        // When
        let changed =
            status.apply_call(Signal::ChildFinished { background: false }, &call("a1", "", ""), Source::Hook, work + 1);
        let working = (status.activity, status.pending);
        status.apply(Signal::Resting, Source::Title, work + 2);
        let rested = status.settle(work + 2 + SETTLE, true);

        // Then
        assert!(!changed);
        assert!(rested);
        assert_eq!(working, (Activity::Working, Some(Outcome::Completed)));
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_background_work_when_a_program_cancel_rests_then_it_waits_again() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        let work = 2 + YIELD + 1;
        status.apply(Signal::Working, Source::Program, work);
        status.interrupt(work + 1);

        // When
        status.apply(Signal::Resting, Source::Program, work + 10);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_background_child_that_ended_inside_a_tool_when_silent_then_it_becomes_unknown_after_the_stale_time() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        let tool = call("a1", "t1", "make");
        status.apply_call(Signal::ChildWorking, &tool, Source::Hook, 2);
        status.note_tool(ToolChange::Started, &tool, 2);

        // When
        status.apply_call(Signal::ChildFinished { background: true }, &call("a1", "", ""), Source::Hook, 3);
        let stale = status.settle(3 + STALE, true);

        // Then
        assert!(stale);
        assert_eq!(status.activity, Activity::Unknown);
    }

    #[test]
    fn given_vague_end_of_another_child_when_its_tools_close_then_the_main_agents_tool_stays_open() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        let main = call("", "t-main", "make");
        let child = call("a1", "t-child", "ls");
        status.apply_call(Signal::Working, &main, Source::Hook, 2);
        status.note_tool(ToolChange::Started, &main, 2);
        status.apply_call(Signal::ChildWorking, &child, Source::Hook, 3);
        status.note_tool(ToolChange::Started, &child, 3);

        // When
        status.note_tool(ToolChange::Finished, &call("a1", "", ""), 4);
        let stale = status.settle(4 + STALE, true);

        // Then
        assert_eq!(status.tools.len(), 1);
        assert!(!stale);
        assert_eq!(status.activity, Activity::Working);
    }

    #[test]
    fn given_working_agent_when_alive_past_the_longest_silence_then_it_becomes_unknown_after_the_stale_time() {
        // Given
        let start = 10;
        let mut status = after(&[(start, Source::Hook, Signal::NewTurn)]);
        let last_real = start;
        let end_of_turn = last_real + LONG_SILENCE;

        // When
        status.apply(Signal::Alive, Source::Hook, end_of_turn - 1);
        let still = status.settle(end_of_turn - 1, true);
        status.apply(Signal::Alive, Source::Hook, end_of_turn + STALE - 1);
        let early = status.settle(end_of_turn + STALE - 1, true);
        status.apply(Signal::Alive, Source::Hook, end_of_turn + STALE);
        let stale = status.settle(end_of_turn + STALE, true);

        // Then
        assert_eq!((still, early, stale), (false, false, true));
        assert_eq!(status.activity, Activity::Unknown);
    }

    #[test]
    fn given_lost_working_turn_when_lesser_source_reports_then_heartbeat_cap_is_not_extended() {
        // Given
        let start = 10;
        let mut status = after(&[(start, Source::Hook, Signal::NewTurn)]);
        let end_of_turn = start + LONG_SILENCE;

        // When
        status.apply(Signal::Resting, Source::Title, start + 1_000);
        status.apply(Signal::Alive, Source::Hook, end_of_turn + STALE);
        let stale = status.settle(end_of_turn + STALE, true);

        // Then
        assert!(stale);
        assert_eq!(status.activity, Activity::Unknown);
    }

    #[test]
    fn given_background_work_when_alive_then_waiting_is_not_extended_by_signs_of_life() {
        // Given
        let start = 10;
        let mut status = after(&[(start, Source::Hook, Signal::NewTurn), (start + 1, Source::Hook, DONE_BUT_BUSY)]);

        // When
        let end_of_wait = start + 1 + LONG_SILENCE;
        status.apply(Signal::Alive, Source::Hook, start + STALE);
        let early = status.settle(end_of_wait - 1, true);
        let stale = status.settle(end_of_wait, true);

        // Then
        assert_eq!((early, stale), (false, true));
        assert_eq!(status.activity, Activity::Unknown);
    }

    #[test]
    fn given_agent_that_was_never_told_when_alive_then_it_stays_unknown() {
        // Given
        let mut status = Status::found(0);

        // When
        let changed = status.apply(Signal::Alive, Source::Hook, 5_000);

        // Then
        assert_eq!((changed, status.activity, status.since, status.updated), (false, Activity::Unknown, 0, 0));
    }

    #[test]
    fn given_question_when_alive_then_it_stays_open() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, ASKS)]);

        // When
        let changed = status.apply(Signal::Alive, Source::Hook, 5_000);

        // Then
        assert_eq!((changed, status.activity), (false, Activity::NeedsYou(Need::Permission)));
        assert_eq!(status.needs(), [(Need::Permission, 2)]);
    }

    #[rstest]
    #[case::idle(Signal::Started, Activity::Idle)]
    #[case::finished(Signal::Finished { outcome: Outcome::Completed, background: false }, Activity::Done(Outcome::Completed))]
    #[case::interrupted(Signal::Finished { outcome: Outcome::Interrupted, background: false }, Activity::Done(Outcome::Interrupted))]
    fn given_idle_or_finished_agent_when_alive_then_it_stays_in_its_state(
        #[case] report: Signal,
        #[case] expected: Activity,
    ) {
        // Given
        let mut status = after(&[(1, Source::Hook, report)]);

        // When
        let changed = status.apply(Signal::Alive, Source::Hook, 5_000);

        // Then
        assert_eq!((changed, status.activity), (false, expected));
    }

    #[test]
    fn given_working_agent_when_alive_then_it_stays_working_past_the_stale_time() {
        // Given
        let mut status = after(&[(0, Source::Hook, Signal::NewTurn)]);
        status.apply(Signal::Alive, Source::Hook, 20 * 60 * 1000);
        status.apply(Signal::Alive, Source::Hook, 40 * 60 * 1000);

        // When
        let kept = status.settle(40 * 60 * 1000 + STALE - 1, true);
        let stale = status.settle(40 * 60 * 1000 + STALE, true);

        // Then
        assert_eq!((kept, stale), (false, true));
        assert_eq!(status.activity, Activity::Unknown);
    }

    #[test]
    fn given_open_tool_when_silent_when_working_then_it_stays_working_until_the_longest_silence() {
        // Given
        let mut status = after(&[(0, Source::Hook, Signal::NewTurn)]);
        let tool = Call { id: Some("t1".into()), tool: Some("Bash".into()), ..Call::default() };
        status.apply_call(Signal::Working, &tool, Source::Hook, 1);
        status.note_tool(ToolChange::Started, &tool, 1);

        // When
        let early = status.settle(LONG_SILENCE - 1, true);
        let waiting = status.activity;
        let late = status.settle(LONG_SILENCE + 1, true);

        // Then
        assert_eq!((early, waiting, late, status.activity), (false, Activity::Working, true, Activity::Unknown));
    }

    #[test]
    fn given_tool_finished_when_silent_then_it_becomes_unknown_after_the_stale_time() {
        // Given
        let mut status = after(&[(0, Source::Hook, Signal::NewTurn)]);
        let tool = Call { id: Some("t1".into()), tool: Some("Bash".into()), ..Call::default() };
        status.apply_call(Signal::Working, &tool, Source::Hook, 1);
        status.note_tool(ToolChange::Started, &tool, 1);
        status.apply_call(Signal::Working, &tool, Source::Hook, 2);
        status.note_tool(ToolChange::Finished, &tool, 2);

        // When
        let stale = status.settle(2 + STALE, true);

        // Then
        assert!(stale);
        assert_eq!(status.activity, Activity::Unknown);
    }

    #[test]
    fn given_two_alike_tools_without_an_id_when_one_ends_then_the_other_stays_open() {
        // Given
        let mut status = after(&[(0, Source::Hook, Signal::NewTurn)]);
        let tool = call("", "", "make");
        status.apply_call(Signal::Working, &tool, Source::Hook, 1);
        status.note_tool(ToolChange::Started, &tool, 1);
        status.note_tool(ToolChange::Started, &tool, 2);

        // When
        status.note_tool(ToolChange::Finished, &tool, 3);
        let stale = status.settle(3 + STALE, true);

        // Then
        assert_eq!(status.tools.len(), 1);
        assert!(!stale);
        assert_eq!(status.activity, Activity::Working);
    }

    #[test]
    fn given_open_tool_when_a_new_turn_begins_then_the_old_tool_is_forgotten() {
        // Given
        let mut status = after(&[(0, Source::Hook, Signal::NewTurn)]);
        let tool = Call { id: Some("t1".into()), tool: Some("Bash".into()), ..Call::default() };
        status.apply_call(Signal::Working, &tool, Source::Hook, 1);
        status.note_tool(ToolChange::Started, &tool, 1);

        // When
        status.apply(Signal::NewTurn, Source::Hook, 2);
        let stale = status.settle(2 + STALE, true);

        // Then
        assert!(stale);
        assert_eq!(status.activity, Activity::Unknown);
    }

    #[test]
    fn given_new_turn_background_wait_when_the_new_turn_fails_then_it_finishes_failed() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // When
        let changed = status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 4);

        // Then
        assert!(changed);
        assert_eq!(status.activity, Activity::Done(Outcome::Failed));
    }

    #[test]
    fn given_new_turn_background_wait_when_own_task_notification_comes_then_it_is_interrupted_with_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::OwnTurn, Source::Hook, 3);
        status.interrupt(4);

        // When
        status.settle(4 + SETTLE, true);
        let waiting = (status.activity, status.unconfirmed);
        status.settle(4 + 2 * SETTLE, true);

        // Then
        assert_eq!(waiting, (Activity::Background, true));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_grok_shell_started_before_other_tools_when_cancelled_then_it_still_waits_for_it() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.grok_task_started("b2");
        status.apply(Signal::Working, Source::Hook, 2);

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Interrupted }, Source::Hook, 3);
        let waiting = (status.activity, status.pending);
        status.grok_task_completed("b2 done", 4);

        // Then
        assert_eq!(waiting, (Activity::Background, Some(Outcome::Interrupted)));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[test]
    fn given_grok_wait_when_tasks_complete_and_idle_prompt_comes_then_it_is_done() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.grok_task_completed("b1 done", 3);

        // When
        let changed = status.apply(Signal::Idle, Source::Hook, 4);

        // Then
        assert!(changed);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_restored_wait_when_it_is_unconfirmed_then_idle_prompt_or_time_ends_it_with_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.interrupt(4);
        status.settle(4 + SETTLE, true);
        let restored = status.activity;

        // When
        let idle = status.apply(Signal::Idle, Source::Hook, 5 + SETTLE);

        // Then
        assert_eq!(restored, Activity::Background);
        assert!(idle);
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(status.might_have_background());

        let mut timed = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        timed.apply(Signal::NewTurn, Source::Hook, 3);
        timed.interrupt(4);
        timed.settle(4 + SETTLE, true);
        timed.settle(4 + 2 * SETTLE, true);
        assert_eq!(timed.activity, Activity::Done(Outcome::Interrupted));
        assert!(timed.might_have_background());

        let mut proved = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        proved.apply(Signal::NewTurn, Source::Hook, 3);
        proved.interrupt(4);
        proved.settle(4 + SETTLE, true);
        proved.apply_call(Signal::ChildWorking, &call("a1", "t1", "make"), Source::Hook, 5);
        proved.settle(5 + 2 * SETTLE, true);
        assert_eq!(proved.activity, Activity::Background);
    }

    #[test]
    fn given_grok_wait_when_task_completion_names_no_tracked_id_then_it_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);

        // When
        let changed = status.grok_task_completed("background task completed", 3);

        // Then
        assert!(!changed);
        assert_eq!(status.activity, Activity::Background);
    }

    #[test]
    fn given_last_task_ended_while_child_asks_when_the_question_is_answered_then_it_finishes() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        let asked = call("a1", "q1", "");
        status.apply_call(PERMISSION, &asked, Source::Hook, 3);
        status.grok_task_completed("b1 done", 4);

        // When
        let changed = status.apply_call(Signal::ChildWorking, &asked, Source::Hook, 5);

        // Then
        assert!(changed);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_started_grok_shell_and_old_wait_when_interrupted_by_title_then_both_ids_remain() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.grok_task_started("b2");
        let work = 3 + YIELD + 1;
        status.apply(Signal::Working, Source::Title, work);
        status.interrupt(work + 1);

        // When
        status.apply(Signal::Resting, Source::Title, work + 2);
        status.grok_task_completed("b1 done", work + 3);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Interrupted)));
    }

    #[test]
    fn given_background_started_this_turn_when_interrupted_then_it_is_interrupted_with_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.interrupt(2);

        // When
        status.settle(2 + SETTLE, true);
        let waiting = (status.activity, status.unconfirmed);
        status.settle(2 + 2 * SETTLE, true);

        // Then
        assert_eq!(waiting, (Activity::Background, true));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_new_turn_saved_wait_when_child_question_is_closed_with_escape_then_working_keeps_the_wait() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.apply_call(PERMISSION, &call("a1", "q1", ""), Source::Hook, 4);
        status.interrupt(5);

        // When
        status.settle(5 + SETTLE, true);

        // Then
        assert_eq!(status.activity, Activity::Working);
        assert!(status.saved.is_some());
    }

    #[test]
    fn given_grok_wait_timed_out_to_unknown_when_cancelled_then_it_does_not_restore_the_old_shell() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.settle(2 + LONG_SILENCE, true);
        let unknown = status.activity;

        // When
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.apply(Signal::Unlisted { outcome: Outcome::Interrupted }, Source::Hook, 4);

        // Then
        assert_eq!((unknown, status.activity), (Activity::Unknown, Activity::Done(Outcome::Interrupted)));
    }

    #[test]
    fn given_grok_wait_when_task_completed_recently_then_grace_runs_from_that_moment() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);

        // When
        status.grok_task_completed("b1 done", 100);
        let early = status.settle(100 + SETTLE - 1, true);
        let late = status.settle(100 + SETTLE, true);

        // Then
        assert!(!early);
        assert!(late);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_working_title_during_background_wait_when_shown_then_turn_stays_over() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        status.apply(Signal::Working, Source::Title, 2 + YIELD + 1);
        let shown = (status.activity, status.is_turn_over());

        // Then
        assert_eq!(shown, (Activity::Working, true));
    }

    #[test]
    fn given_failed_turn_with_saved_background_work_when_finished_then_it_may_still_be_open() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 4);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Failed));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_cancelled_grok_wait_when_idle_prompt_follows_finish_then_interrupted_stands() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.apply(Signal::Unlisted { outcome: Outcome::Interrupted }, Source::Hook, 3);
        status.grok_task_completed("b1 done", 4);

        // When
        status.apply(Signal::Idle, Source::Hook, 5);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
    }

    #[test]
    fn given_started_grok_shell_when_unlisted_turn_end_arrives_then_it_waits_on_the_shell() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.grok_task_started("b1");

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 2);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_background_started_then_long_silence_and_escape_when_title_rests_then_it_waits_unknown() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        let now = 1 + YIELD + 1;
        status.apply(Signal::Working, Source::Title, now);
        status.interrupt(now + 1);

        // When
        status.apply(Signal::Resting, Source::Title, now + 2);

        // Then
        assert_eq!((status.activity, status.unconfirmed), (Activity::Background, true));
    }

    #[test]
    fn given_two_started_tasks_when_one_notification_names_an_id_then_the_other_stays_tracked() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.note_background_started(Some("b2"));

        // When
        let first = status.background_ended(Some("b1"));
        let unmatched = status.background_ended(Some("b9"));
        let missing = status.background_ended(None);
        let matched = status.background_ended(Some("b2"));

        // Then
        assert!(first);
        assert!(!unmatched);
        assert!(!missing);
        assert!(matched);
        assert!(status.started_background.is_empty());
    }

    #[test]
    fn given_two_started_tasks_when_only_one_ends_before_escape_then_the_wait_keeps_the_other() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.note_background_started(Some("b2"));
        status.background_ended(Some("b1"));
        status.apply(Signal::OwnTurn, Source::Hook, 2);
        status.interrupt(3);

        // When
        status.settle(3 + SETTLE, true);
        let restored = (status.activity, status.pending, status.waiting_tasks.clone(), status.unconfirmed);
        status.settle(3 + 2 * SETTLE, true);

        // Then
        assert_eq!(restored, (Activity::Background, Some(Outcome::Interrupted), vec!["b2".to_owned()], true));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_failed_grok_turn_with_a_running_subagent_when_shell_ends_then_doubt_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], true, false);
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 4);
        let failed = (status.activity, status.might_have_background(), status.waiting_on_subagents);
        status.grok_task_completed("b1 done", 5);
        let still = status.might_have_background();
        let ended = status.subagents_ended(6);

        // Then
        assert_eq!(failed, (Activity::Done(Outcome::Failed), true, true));
        assert!(still);
        assert!(ended);
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_failed_turn_that_started_a_task_when_a_notification_names_it_then_doubt_clears() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b2"));
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 2);
        let failed = (status.activity, status.might_have_background(), status.waiting_tasks.clone());

        // When
        let other = status.background_ended(Some("b1"));
        let still = status.might_have_background();
        let matched = status.background_ended(Some("b2"));

        // Then
        assert_eq!(failed, (Activity::Done(Outcome::Failed), true, vec!["b2".to_owned()]));
        assert!(!other);
        assert!(still);
        assert!(matched);
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_working_title_during_tracked_wait_when_task_ends_then_it_is_marked_done() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_background_tasks(&["b1".into()]);
        status.apply(Signal::Working, Source::Title, 2 + YIELD + 1);
        let waiting = (status.activity, status.pending);

        // When
        let ended = status.background_ended(Some("b1"));
        let done = status.background_done;
        status.apply(Signal::OwnTurn, Source::Hook, 2 + 2 * YIELD + 2);
        status.interrupt(2 + 2 * YIELD + 3);
        status.settle(2 + 2 * YIELD + 3 + SETTLE, true);

        // Then
        assert_eq!(waiting, (Activity::Working, Some(Outcome::Completed)));
        assert!(ended);
        assert!(done);
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_failed_turn_with_tracked_task_when_successful_unlisted_turn_ends_then_doubt_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 4);
        let reported = (status.activity, status.might_have_background(), status.waiting_tasks.clone());
        let ended = status.background_ended(Some("b1"));

        // Then
        assert_eq!(reported, (Activity::Done(Outcome::Completed), true, vec!["b1".to_owned()]));
        assert!(ended);
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_grok_shell_when_title_rests_before_it_ends_then_it_keeps_waiting() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.grok_task_started("b1");
        status.apply(Signal::Working, Source::Hook, 2);

        // When
        status.apply(Signal::Resting, Source::Program, 2 + 2 * YIELD);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_started_task_when_empty_stop_arrives_then_it_waits_briefly_for_its_notification() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("a"));

        // When
        status.apply(DONE, Source::Hook, 2);
        let waiting = (status.activity, status.pending, status.waiting_tasks.clone(), status.unconfirmed);
        status.settle(2 + SETTLE, true);

        // Then
        assert_eq!(waiting, (Activity::Background, Some(Outcome::Completed), vec!["a".to_owned()], true));
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_unconfirmed_empty_stop_wait_when_child_reports_then_the_time_limit_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(DONE, Source::Hook, 2);

        // When
        status.apply_call(Signal::ChildWorking, &call("a1", "t1", "x"), Source::Hook, 3);
        let unconfirmed = status.unconfirmed;
        status.settle(2 + SETTLE, true);

        // Then
        assert!(unconfirmed);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_waiting_task_from_an_earlier_turn_when_empty_stop_arrives_then_it_waits_briefly() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply(DONE_BUT_BUSY, Source::Hook, 2);
        status.set_background_tasks(&["b1".into()]);
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // When
        status.apply(DONE, Source::Hook, 4);
        let waiting = (status.activity, status.waiting_tasks.clone(), status.unconfirmed);
        status.settle(4 + SETTLE, true);

        // Then
        assert_eq!(waiting, (Activity::Background, vec!["b1".to_owned()], true));
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_waiting_shell_when_idle_closes_main_question_after_it_ended_then_it_is_done() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.apply_call(PERMISSION, &call("", "q1", ""), Source::Hook, 3);
        status.grok_task_completed("b1 done", 4);

        // When
        status.apply(Signal::Idle, Source::Hook, 5);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_confirmed_task_end_when_escape_follows_then_no_wait_is_saved() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(DONE, Source::Hook, 2);
        let ended = status.background_ended(Some("b1"));

        // When
        status.apply(Signal::OwnTurn, Source::Hook, 3);
        status.interrupt(4);
        status.settle(4 + SETTLE, true);

        // Then
        assert!(ended);
        assert!(status.background_done || status.activity != Activity::Background);
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_failed_turn_when_real_completion_arrives_then_it_is_completed() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 2);
        let failed = status.activity;

        // When
        let changed = status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 3);

        // Then
        assert_eq!(failed, Activity::Done(Outcome::Failed));
        assert!(changed);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_failed_turn_with_a_tracked_task_when_empty_listed_failure_arrives_then_clears_it() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("s1"));
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 2);
        let tracked = status.waiting_tasks.clone();

        // When
        status.apply(Signal::Finished { outcome: Outcome::Failed, background: false }, Source::Hook, 3);

        // Then
        assert_eq!(tracked, vec!["s1".to_owned()]);
        assert_eq!(status.activity, Activity::Done(Outcome::Failed));
        assert!(!status.might_have_background());
        assert!(status.waiting_tasks.is_empty());
    }

    #[test]
    fn given_grace_wait_when_a_new_turn_saves_and_escape_restores_then_it_still_expires_without_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(DONE, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.interrupt(4);

        // When
        status.settle(4 + SETTLE, true);
        let waiting = (status.activity, status.unconfirmed);
        status.settle(4 + 2 * SETTLE, true);

        // Then
        assert_eq!(waiting, (Activity::Background, true));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_grace_wait_when_a_newer_started_task_is_interrupted_then_it_waits_as_confirmed() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(DONE, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.note_background_started(Some("b2"));
        status.interrupt(4);
        status.settle(4 + SETTLE, true);

        // When
        let waiting = (status.activity, status.waiting_tasks.clone(), status.grace, status.unconfirmed);
        status.settle(4 + 2 * SETTLE, true);
        let still = status.activity;
        status.background_ended(Some("b2"));
        status.background_ended(Some("b1"));
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 4 + 3 * SETTLE);

        // Then
        assert_eq!(waiting, (Activity::Background, vec!["b1".to_owned(), "b2".to_owned()], false, false));
        assert_eq!(still, Activity::Background);
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_working_when_a_heartbeat_arrives_after_the_long_limit_then_it_stays_unknown() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.last_real = 1;
        status.updated = 1 + LONG_SILENCE;
        status.settle(1 + LONG_SILENCE + STALE, true);
        let lost = status.activity;

        // When
        let changed = status.apply(Signal::Alive, Source::Hook, 1 + LONG_SILENCE + STALE + 1);

        // Then
        assert_eq!(lost, Activity::Unknown);
        assert!(!changed);
        assert_eq!(status.activity, Activity::Unknown);
    }

    #[test]
    fn given_lost_background_doubt_when_another_task_ends_then_doubt_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.interrupt(2);
        status.settle(2 + SETTLE, true);
        status.settle(2 + 2 * SETTLE, true);
        let lost = (status.activity, status.might_have_background());

        // When
        status.apply(Signal::NewTurn, Source::Hook, 10);
        status.note_background_started(Some("b2"));
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 11);
        let ended = status.background_ended(Some("b2"));

        // Then
        assert_eq!(lost, (Activity::Done(Outcome::Interrupted), true));
        assert!(ended);
        assert!(status.might_have_background());
    }

    #[test]
    fn given_expired_grok_wait_when_new_shell_completes_then_unknown_doubt_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 2);
        status.settle(2 + SETTLE, true);
        status.settle(2 + LONG_SILENCE + STALE, true);

        // When
        status.grok_task_started("b2");
        status.grok_task_completed("b2 done", 3 + LONG_SILENCE + STALE);

        // Then
        assert!(status.might_have_background());
        assert!(status.doubt_unknown);
    }

    #[test]
    fn given_done_doubt_when_child_stop_lists_no_work_then_doubt_clears() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply_call(Signal::ChildFinished { background: true }, &call("a1", "t1", "x"), Source::Hook, 3);
        status.interrupt(4);
        status.settle(4 + SETTLE, true);
        status.settle(4 + 2 * SETTLE, true);

        // When
        status.apply_call(Signal::ChildFinished { background: false }, &call("a1", "t1", "x"), Source::Hook, 5);

        // Then
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_done_doubt_when_child_stops_listing_running_shell_then_doubt_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("a1"));
        status.interrupt(2);
        status.settle(2 + SETTLE, true);
        status.settle(2 + 2 * SETTLE, true);

        // When
        status.set_background_tasks(&["s2".into()]);
        status.apply_call(
            Signal::ChildFinished { background: true },
            &call("a1", "t1", "x"),
            Source::Hook,
            3 + 2 * SETTLE,
        );

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert_eq!(status.waiting_tasks, ["s2"]);
        assert!(status.might_have_background());
    }

    #[test]
    fn given_ended_subagent_when_it_starts_again_then_it_is_not_owed() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(Signal::ChildFinished { background: true }, &call("a1", "t1", "x"), Source::Hook, 2);

        // When
        status.subagent_started("a1");
        status.note_background_started(Some("a1"));

        // Then
        assert!(status.ended_subagents.is_empty());
        assert_eq!(status.started_background, ["a1"]);
        assert!(status.owed_notifications.is_empty());
    }

    #[test]
    fn given_open_question_when_child_stops_with_running_shell_then_escape_waits_with_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(PERMISSION, &call("", "q1", ""), Source::Hook, 2);

        // When
        status.set_background_tasks(&["a1".into(), "sh".into()]);
        status.apply_call(Signal::ChildFinished { background: true }, &call("a1", "t1", "x"), Source::Hook, 3);
        let kept = status.started_background.clone();
        status.apply_call(Signal::Working, &call("", "q1", ""), Source::Hook, 4);
        status.interrupt(5);
        status.settle(5 + SETTLE, true);
        status.settle(5 + 2 * SETTLE, true);

        // Then
        assert_eq!(kept, ["sh"]);
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_program_question_on_background_wait_when_it_rests_then_it_returns_to_wait() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_background_tasks(&["bg".into()]);
        status.apply_call(PERMISSION, &call("", "", ""), Source::Program, 2 + YIELD);

        // When
        status.apply(Signal::Resting, Source::Program, 2 + YIELD + 1);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
    }

    #[test]
    fn given_child_stop_before_its_launch_when_started_later_then_it_is_owed_not_running() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(Signal::ChildFinished { background: true }, &call("a1", "t1", "x"), Source::Hook, 2);

        // When
        status.note_background_started(Some("a1"));
        status.interrupt(3);
        status.settle(3 + SETTLE, true);
        status.settle(3 + 2 * SETTLE, true);

        // Then
        assert!(status.started_background.is_empty());
        assert_eq!(status.owed_notifications, ["a1"]);
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_started_background_subagent_when_it_stops_before_empty_stop_then_grace_wait_owes_notification() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("a1"));

        // When
        status.apply_call(Signal::ChildFinished { background: true }, &call("a1", "t1", "x"), Source::Hook, 2);
        let stopped = (status.started_background.clone(), status.owed_notifications.clone());
        status.apply(DONE, Source::Hook, 3);

        // Then
        assert_eq!(stopped, (Vec::new(), vec!["a1".to_owned()]));
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
        assert!(status.grace);
        assert_eq!(status.waiting_tasks, ["a1"]);
    }

    #[test]
    fn given_saved_tracked_subagent_when_it_stops_before_empty_stop_then_grace_wait_owes_notification() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("a1"));
        status.apply(DONE, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // When
        status.apply_call(Signal::ChildFinished { background: true }, &call("a1", "t1", "x"), Source::Hook, 4);
        status.apply(DONE, Source::Hook, 5);

        // Then
        assert_eq!((status.activity, status.pending), (Activity::Background, Some(Outcome::Completed)));
        assert!(status.grace);
        assert_eq!(status.waiting_tasks, ["a1"]);
    }

    #[test]
    fn given_subagent_lists_running_shell_while_working_when_escaped_then_doubt_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);

        // When
        status.set_background_tasks(&["s1".into()]);
        status.apply_call(Signal::ChildFinished { background: true }, &call("a1", "t1", "x"), Source::Hook, 2);
        status.interrupt(3);
        status.settle(3 + SETTLE, true);
        let waiting = status.activity;
        status.settle(3 + 2 * SETTLE, true);

        // Then
        assert_eq!(waiting, Activity::Background);
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_background_wait_when_escape_comes_then_it_keeps_waiting() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        status.interrupt(3);
        status.settle(3 + SETTLE, true);

        // Then
        assert_eq!(status.activity, Activity::Background);
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_saved_wait_and_new_started_task_when_unlisted_end_comes_then_both_ids_remain() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_background_tasks(&["a".into()]);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.note_background_started(Some("b"));

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 4);

        // Then
        assert_eq!(status.waiting_tasks, ["a", "b"]);
    }

    #[test]
    fn given_grok_shell_wait_when_ctrl_c_and_completion_follow_then_doubt_clears() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);

        // When
        status.interrupt_key(3, true);
        status.settle(3 + SETTLE, true);
        let doubt = status.might_have_background();
        status.grok_task_completed("b1 done", 4 + SETTLE);

        // Then
        assert!(doubt);
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_background_wait_when_ctrl_c_comes_then_it_settles_with_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_background_tasks(&["k1".into()]);
        status.interrupt_key(3, true);

        // When
        status.settle(3 + SETTLE, true);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_waiting_subagent_when_it_stops_with_another_running_task_then_that_task_waits() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_background_tasks(&["a1".into()]);

        // When
        status.set_background_tasks(&["s1".into()]);
        status.apply_call(Signal::ChildFinished { background: true }, &call("a1", "t1", "x"), Source::Hook, 3);
        status.settle(3 + SETTLE, true);

        // Then
        assert_eq!(status.waiting_tasks, ["s1"]);
        assert_eq!(status.activity, Activity::Background);
    }

    #[test]
    fn given_done_with_tracked_task_when_session_starts_then_notification_still_clears_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 2);
        status.settle(2 + SETTLE, true);

        // When
        status.apply(Signal::Started, Source::Hook, 10);
        let ids = status.waiting_tasks.clone();
        let ended = status.background_ended(Some("b1"));

        // Then
        assert_eq!(ids, ["b1"]);
        assert!(ended);
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_working_turn_with_tracked_work_when_report_is_withdrawn_then_doubt_stays() {
        // Given
        let mut status = Status::found(0);
        status.note_background_started(Some("b1"));
        status.apply(Signal::Working, Source::Program, 2);

        // When
        status.apply(Signal::Withdrawn, Source::Program, 3);

        // Then
        assert_eq!(status.activity, Activity::Unknown);
        assert!(status.might_have_background());
    }

    #[test]
    fn given_done_with_tracked_doubt_when_session_starts_then_a_turn_keeps_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 2);
        status.settle(2 + SETTLE, true);

        // When
        status.apply(Signal::Started, Source::Hook, 10);
        status.apply(Signal::NewTurn, Source::Hook, 11);
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 12);

        // Then
        assert!(status.might_have_background());
        assert_eq!(status.waiting_tasks, ["b1"]);
        assert!(!status.doubt_unknown);
    }

    #[test]
    fn given_unlisted_turn_end_with_started_task_when_notification_names_it_then_doubt_clears() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 2);
        status.settle(2 + SETTLE, true);
        let doubt = (status.activity, status.might_have_background(), status.waiting_tasks.clone());

        // When
        let ended = status.background_ended(Some("b1"));

        // Then
        assert_eq!(doubt, (Activity::Done(Outcome::Completed), true, vec!["b1".to_owned()]));
        assert!(ended);
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_waiting_subagent_when_it_stops_without_a_list_then_the_wait_is_done() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_background_tasks(&["ag1".into()]);

        // When
        status.apply_call(Signal::ChildFinished { background: true }, &call("ag1", "t1", "x"), Source::Hook, 3);

        // Then
        assert!(status.background_done);
        assert!(status.background_done_at.is_some());
        assert!(status.waiting_tasks.is_empty());
        status.settle(3 + SETTLE, true);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_started_subagent_when_it_stops_then_its_id_is_forgotten() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("a1"));
        let child = call("a1", "t1", "x");

        // When
        status.apply_call(Signal::ChildFinished { background: false }, &child, Source::Hook, 2);
        status.interrupt(3);
        status.settle(3 + SETTLE, true);
        let waiting = (status.activity, status.unconfirmed);

        // Then
        assert!(status.started_background.is_empty());
        assert_eq!(waiting, (Activity::Done(Outcome::Interrupted), false));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_saved_grace_wait_with_newer_task_when_session_starts_then_doubt_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(DONE, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.note_background_started(Some("b2"));

        // When
        status.apply(Signal::Started, Source::Hook, 4);

        // Then
        assert_eq!(status.activity, Activity::Idle);
        assert!(status.might_have_background());
    }

    #[test]
    fn given_failed_grok_subagent_and_child_question_when_main_tool_reports_then_subagent_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.mark_waiting_on_subagents();
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.apply_call(PERMISSION, &call("a1", "q1", ""), Source::Hook, 4);

        // When
        status.apply_call(Signal::Working, &call("", "t1", "read"), Source::Hook, 5);

        // Then
        assert!(status.waiting_on_subagents);
        assert!(status.might_have_background());
    }

    #[test]
    fn given_saved_wait_and_subagent_listed_tasks_when_unlisted_end_restores_then_both_ids_stay() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_background_tasks(&["s1".into()]);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.set_background_tasks(&["s1".into(), "s2".into()]);

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 4);

        // Then
        assert_eq!(status.waiting_tasks, ["s1", "s2"]);
    }

    #[test]
    fn given_saved_grace_wait_when_session_starts_then_it_has_no_lasting_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(DONE, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // When
        status.apply(Signal::Started, Source::Hook, 4);

        // Then
        assert_eq!(status.activity, Activity::Idle);
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_grace_wait_when_session_starts_then_it_has_no_lasting_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(DONE, Source::Hook, 2);

        // When
        status.apply(Signal::Started, Source::Hook, 3);

        // Then
        assert_eq!(status.activity, Activity::Idle);
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_unknown_after_silence_when_heartbeat_arrives_then_working_is_restored() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.settle(1 + STALE + 1, true);
        let lost = status.activity;

        // When
        let changed = status.apply(Signal::Alive, Source::Hook, 1 + STALE + 2);

        // Then
        assert_eq!(lost, Activity::Unknown);
        assert!(changed);
        assert_eq!(status.activity, Activity::Working);
    }

    #[test]
    fn given_unknown_background_doubt_when_a_real_end_arrives_then_it_is_completed_with_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);
        status.settle(3 + STALE, true);
        let unknown = (status.activity, status.might_have_background());

        // When
        let changed = status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 3 + STALE + 1);

        // Then
        assert_eq!(unknown, (Activity::Unknown, true));
        assert!(changed);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_listed_claude_task_when_notification_ends_it_then_the_saved_wait_is_gone() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply(DONE_BUT_BUSY, Source::Hook, 2);
        status.set_background_tasks(&["b1".into()]);
        let waiting = (status.activity, status.waiting_tasks.clone());

        // When
        let ended = status.background_ended(Some("b1"));
        let after_end = (status.background_done, status.waiting_tasks.clone());
        status.apply(Signal::OwnTurn, Source::Hook, 3);
        status.interrupt(4);
        status.settle(4 + SETTLE, true);

        // Then
        assert_eq!(waiting, (Activity::Background, vec!["b1".to_owned()]));
        assert!(ended);
        assert_eq!(after_end, (true, Vec::new()));
        assert_eq!(status.activity, Activity::Done(Outcome::Interrupted));
        assert!(!status.might_have_background());
    }

    #[test]
    fn given_child_question_closed_by_escape_when_real_end_arrives_then_it_is_completed() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.apply_call(PERMISSION, &call("a1", "q1", ""), Source::Hook, 2);
        status.interrupt(3);
        status.settle(3 + SETTLE, true);
        let guessed = status.activity;

        // When
        let changed = status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 4 + SETTLE);

        // Then
        assert_eq!(guessed, Activity::Done(Outcome::Interrupted));
        assert!(changed);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_failed_grok_turn_with_subagent_when_new_turn_uses_a_tool_then_doubt_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.mark_waiting_on_subagents();
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 2);
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // When
        status.apply_call(Signal::Working, &call("", "t1", "read"), Source::Hook, 4);
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 5);

        // Then
        assert_eq!(status.activity, Activity::Background);
        assert!(status.waiting_on_subagents);
        assert!(status.might_have_background());
    }

    #[test]
    fn given_grok_completion_before_start_when_start_arrives_then_it_is_ignored() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);

        // When
        status.grok_task_completed("b2 done", 2);
        let started = status.grok_task_started("b2");

        // Then
        assert!(!started);
        assert!(status.grok_shells.is_empty());
    }

    #[test]
    fn given_failed_grok_turn_when_a_subagent_started_then_it_keeps_background_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.mark_waiting_on_subagents();

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 2);

        // Then
        assert_eq!(status.activity, Activity::Done(Outcome::Failed));
        assert!(status.might_have_background());
        assert!(status.waiting_on_subagents);
    }

    #[test]
    fn given_background_started_when_unlisted_turn_end_arrives_then_it_is_completed_with_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.note_background_started(Some("b1"));

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 2);
        let waiting = (status.activity, status.pending, status.unconfirmed);
        status.settle(2 + SETTLE, true);

        // Then
        assert_eq!(waiting, (Activity::Background, Some(Outcome::Completed), true));
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
        assert!(status.might_have_background());
    }

    #[test]
    fn given_background_wait_when_session_starts_then_idle_reports_keep_the_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply(Signal::Started, Source::Hook, 3);
        let started = (status.activity, status.might_have_background());

        // When
        status.apply(Signal::Idle, Source::Hook, 4);
        let after_idle = (status.activity, status.might_have_background());

        // Then
        assert_eq!(started, (Activity::Idle, true));
        assert_eq!(after_idle, (Activity::Done(Outcome::Completed), true));
    }

    #[test]
    fn given_expired_grok_shell_wait_when_subagents_end_then_the_doubt_stays() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.settle(2 + LONG_SILENCE + 1, true);
        let expired = (status.activity, status.might_have_background());

        // When
        let changed = status.subagents_ended(2 + LONG_SILENCE + 2);

        // Then
        assert_eq!(expired, (Activity::Unknown, true));
        assert!(!changed);
        assert!(status.might_have_background());
    }

    #[test]
    fn given_guessed_interruption_when_idle_prompt_arrives_then_only_a_real_end_changes_it() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn)]);
        status.interrupt(2);
        status.settle(2 + SETTLE, true);
        let guessed = status.activity;

        // When
        let idle = status.apply(Signal::Idle, Source::Hook, 3 + SETTLE);
        let after_idle = status.activity;
        let real = status.apply(Signal::Unlisted { outcome: Outcome::Completed }, Source::Hook, 4 + SETTLE);

        // Then
        assert_eq!(guessed, Activity::Done(Outcome::Interrupted));
        assert!(!idle);
        assert_eq!(after_idle, Activity::Done(Outcome::Interrupted));
        assert!(real);
        assert_eq!(status.activity, Activity::Done(Outcome::Completed));
    }

    #[test]
    fn given_main_work_during_child_question_when_a_wait_is_open_then_the_wait_is_saved() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.apply_call(PERMISSION, &call("a1", "q1", ""), Source::Hook, 3);

        // When
        status.apply_call(Signal::Working, &call("", "t1", "edit"), Source::Hook, 4);

        // Then
        assert!(status.saved.is_some());
        assert_eq!(status.pending, None);
    }

    #[test]
    fn given_background_wait_when_it_expires_stale_then_it_keeps_background_doubt() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);

        // When
        status.settle(2 + LONG_SILENCE + 1, true);

        // Then
        assert_eq!(status.activity, Activity::Unknown);
        assert!(status.might_have_background());
        status.apply(Signal::Resting, Source::Title, 2 + LONG_SILENCE + YIELD);
        assert!(status.might_have_background());
    }

    #[test]
    fn given_failed_grok_wait_when_the_shell_completes_then_the_doubt_clears() {
        // Given
        let mut status = after(&[(1, Source::Hook, Signal::NewTurn), (2, Source::Hook, DONE_BUT_BUSY)]);
        status.set_grok_tasks(&["b1".into()], false, false);
        status.apply(Signal::NewTurn, Source::Hook, 3);

        // When
        status.apply(Signal::Unlisted { outcome: Outcome::Failed }, Source::Hook, 4);
        let doubt = status.might_have_background();
        status.grok_task_completed("b1 done", 5);

        // Then
        assert!(doubt);
        assert!(!status.might_have_background());
    }
}
