//! Runs, tasks and workers, and what may happen to them.
//!
//! Every method either does all of its work or fails before the first change, except for mail it cannot send, so callers
//! change a copy and keep it only when everything worked. Copies are cheap: records are shared until one is changed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::brief::MAX_SPEC;
use super::{Address, Decision, Letter, Mail, MailKind, Run, Task, TaskState, Worker, WorkerState};
use crate::agent::AgentKind;
use crate::id::{DecisionId, MailId, RunId, SessionId, TaskId, WorkerId, WorkspaceId};
use crate::project::Millis;

/// Workers in a row that vanish before a task fails. Source: Orca O/db/dispatch-context/dispatch-circuit-breaker.ts
const MAX_LOSSES: u32 = 3;
/// Workers of workers of workers. Source: Orca src/shared/orchestration/workers/nested-worker-depth.ts
const MAX_DEPTH: u32 = 4;
const MAX_TITLE: usize = 80;
const MAX_NOTE: usize = 500;
/// Most answers a decision offers, and the longest one.
const MAX_OPTIONS: usize = 20;
const MAX_OPTION: usize = 500;

/// Time and identifiers, which the core cannot make itself.
#[derive(Clone, Copy)]
pub struct Now<'a> {
    pub time: Millis,
    pub fresh: &'a dyn Fn() -> String,
}

impl Now<'_> {
    pub(super) fn id(&self, prefix: &str) -> String {
        format!("{prefix}_{}", (self.fresh)())
    }
}

/// Which record changed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    Run(RunId),
    Task(TaskId),
    Worker(WorkerId),
    Mail(MailId),
    Decision(DecisionId),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BoardError {
    #[error("there is no {0}")]
    NotFound(String),
    #[error("run {0} is closed")]
    Closed(RunId),
    #[error("task {task} is {state:?}, so no worker can start on it")]
    NotReady { task: TaskId, state: TaskState },
    #[error("task {task} has a worker: {worker}")]
    HasWorker { task: TaskId, worker: WorkerId },
    #[error("the terminal already works on another task: {0}")]
    Busy(WorkerId),
    #[error("a coordinator cannot be its own worker")]
    OwnWorker,
    #[error("task {0} is completed; reopen it first")]
    Finished(TaskId),
    #[error("worker {0} may do that only for the tasks and workers below its own; ask the coordinator with `kw ask`")]
    NotInCharge(WorkerId),
    #[error("{0} has more unread mail than anybody can read")]
    Full(String),
    #[error("a decision can offer at most {MAX_OPTIONS} answers")]
    TooManyOptions,
    #[error("workers may start workers only {MAX_DEPTH} levels deep")]
    TooDeep,
    #[error("worker {0} has ended")]
    WorkerEnded(WorkerId),
    #[error("worker {0} did not start in a terminal of its own; end the agent there, or abandon the worker")]
    NotOurs(WorkerId),
    #[error("worker {0} has already reported something else")]
    Reported(WorkerId),
    #[error("task {0} waits for a decision of the user")]
    Undecided(TaskId),
    #[error("{0} is already answered")]
    Answered(String),
    #[error("{0} is not a question")]
    NoQuestion(MailId),
    #[error("a task may wait only for tasks of its own run")]
    OtherRun,
    #[error("the text is empty")]
    Empty,
    #[error("the text is longer than {limit} bytes")]
    TooLong { limit: usize },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewTask {
    pub title: Option<String>,
    pub spec: String,
    pub after: Vec<TaskId>,
    pub parent: Option<TaskId>,
}

/// Who gets a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hired {
    pub kind: AgentKind,
    /// Its terminal.
    pub session: SessionId,
    /// The terminal and its agent are started for the task. False for an agent that runs already.
    pub own_terminal: bool,
    /// Terminal of whoever starts the worker.
    pub by: Option<SessionId>,
    /// Workspace of an agent that runs already.
    pub workspace: Option<WorkspaceId>,
    /// Try a failed task again.
    pub retry: bool,
}

/// What somebody wants to decide about.
#[derive(Debug, Clone, Copy)]
pub enum Charge<'a> {
    Run,
    Task(&'a TaskId),
    Worker(&'a WorkerId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reported {
    Accepted,
    /// It said the same before.
    Again,
    /// The task has moved on without it. The coordinator got the report as a message.
    TooLate,
}

#[derive(Debug, Clone, Default)]
pub struct Board {
    pub(super) runs: BTreeMap<RunId, Arc<Run>>,
    pub(super) tasks: BTreeMap<TaskId, Arc<Task>>,
    pub(super) workers: BTreeMap<WorkerId, Arc<Worker>>,
    pub(super) mail: BTreeMap<MailId, Arc<Mail>>,
    pub(super) decisions: BTreeMap<DecisionId, Arc<Decision>>,
    touched: BTreeSet<Key>,
}

fn text(value: String, limit: usize) -> Result<String, BoardError> {
    match value.trim() {
        "" => Err(BoardError::Empty),
        _ if value.len() > limit => Err(BoardError::TooLong { limit }),
        _ => Ok(value),
    }
}

/// One line of at most `limit` characters.
pub(super) fn line(value: &str, limit: usize) -> String {
    value.split_whitespace().flat_map(|word| [" ", word]).skip(1).flat_map(str::chars).take(limit).collect()
}

fn missing(id: &impl ToString) -> BoardError {
    BoardError::NotFound(id.to_string())
}

/// Reading.
impl Board {
    pub fn load(
        runs: Vec<Run>,
        tasks: Vec<Task>,
        workers: Vec<Worker>,
        mail: Vec<Mail>,
        decisions: Vec<Decision>,
    ) -> Self {
        Self {
            runs: runs.into_iter().map(|run| (run.id.clone(), Arc::new(run))).collect(),
            tasks: tasks.into_iter().map(|task| (task.id.clone(), Arc::new(task))).collect(),
            workers: workers.into_iter().map(|worker| (worker.id.clone(), Arc::new(worker))).collect(),
            mail: mail.into_iter().map(|mail| (mail.id.clone(), Arc::new(mail))).collect(),
            decisions: decisions.into_iter().map(|decision| (decision.id.clone(), Arc::new(decision))).collect(),
            touched: BTreeSet::new(),
        }
    }

    pub fn runs(&self) -> impl Iterator<Item = &Run> {
        self.runs.values().map(AsRef::as_ref)
    }

    pub fn tasks(&self) -> impl Iterator<Item = &Task> {
        self.tasks.values().map(AsRef::as_ref)
    }

    pub fn workers(&self) -> impl Iterator<Item = &Worker> {
        self.workers.values().map(AsRef::as_ref)
    }

    pub fn decisions(&self) -> impl Iterator<Item = &Decision> {
        self.decisions.values().map(AsRef::as_ref)
    }

    pub fn run(&self, id: &RunId) -> Result<&Run, BoardError> {
        self.runs.get(id).map(AsRef::as_ref).ok_or_else(|| missing(id))
    }

    pub fn task(&self, id: &TaskId) -> Result<&Task, BoardError> {
        self.tasks.get(id).map(AsRef::as_ref).ok_or_else(|| missing(id))
    }

    pub fn worker(&self, id: &WorkerId) -> Result<&Worker, BoardError> {
        self.workers.get(id).map(AsRef::as_ref).ok_or_else(|| missing(id))
    }

    pub fn decision(&self, id: &DecisionId) -> Result<&Decision, BoardError> {
        self.decisions.get(id).map(AsRef::as_ref).ok_or_else(|| missing(id))
    }

    /// The worker whose task a terminal has now.
    pub fn worker_in(&self, session: &SessionId) -> Option<&Worker> {
        self.workers().find(|worker| worker.state.is_active() && worker.session == *session)
    }

    /// The workers a terminal has had in a run. An agent stays there after its report.
    pub fn workers_in<'a>(&'a self, session: &'a SessionId, run: &'a RunId) -> impl Iterator<Item = &'a Worker> {
        self.workers().filter(move |worker| worker.session == *session && worker.run == *run)
    }

    /// Has it workers of its own that are not done yet?
    pub fn is_waiting_for_workers(&self, id: &WorkerId) -> bool {
        self.workers().any(|worker| worker.state.is_active() && worker.parent.as_ref() == Some(id))
    }

    /// Workers may not decide about what is not theirs: a mistake of one would undo the work of the others. Everybody
    /// else acts for the user.
    pub fn check_in_charge(&self, session: Option<&SessionId>, run: &RunId, of: Charge<'_>) -> Result<(), BoardError> {
        // Whoever took the run over leads it, also after a task of its own.
        if session.is_some() && self.run(run)?.coordinator.as_ref() == session {
            return Ok(());
        }
        let own: Vec<_> = session.into_iter().flat_map(|session| self.workers_in(session, run)).collect();
        let Some(last) = own.iter().max_by_key(|worker| (worker.state.is_active(), worker.started_at)) else {
            return Ok(());
        };
        let mut above = match of {
            Charge::Run => None,
            Charge::Task(id) => self.task(id)?.parent.as_ref().map(|task| (Some(task), None)),
            Charge::Worker(id) => self.worker(id)?.parent.as_ref().map(|worker| (None, Some(worker))),
        };
        // Neither tasks nor workers can be nested deeper than there are of them.
        for _ in 0..=self.tasks.len().max(self.workers.len()) {
            above = match above {
                Some((Some(task), _)) if own.iter().any(|own| own.task == *task) => return Ok(()),
                Some((_, Some(worker))) if own.iter().any(|own| own.id == *worker) => return Ok(()),
                Some((Some(task), _)) => self.task(task)?.parent.as_ref().map(|task| (Some(task), None)),
                Some((_, Some(worker))) => self.worker(worker)?.parent.as_ref().map(|worker| (None, Some(worker))),
                _ => break,
            };
        }
        Err(BoardError::NotInCharge(last.id.clone()))
    }

    pub fn coordinated_by(&self, session: &SessionId) -> Option<&Run> {
        self.runs().find(|run| run.is_open() && run.coordinator.as_ref() == Some(session))
    }

    pub(super) fn active(&self, id: &WorkerId) -> Result<&Worker, BoardError> {
        let worker = self.worker(id)?;
        if worker.state.is_active() { Ok(worker) } else { Err(BoardError::WorkerEnded(id.clone())) }
    }

    fn worker_on(&self, task: &TaskId) -> Option<&Worker> {
        self.workers().find(|worker| worker.state.is_active() && worker.task == *task)
    }

    fn open(&self, id: &RunId) -> Result<&Run, BoardError> {
        let run = self.run(id)?;
        if run.is_open() { Ok(run) } else { Err(BoardError::Closed(id.clone())) }
    }

    /// The records that changed since the last call.
    pub fn take_touched(&mut self) -> BTreeSet<Key> {
        std::mem::take(&mut self.touched)
    }

    pub(super) fn touch(&mut self, key: Key) {
        self.touched.insert(key);
    }
}

/// Runs.
impl Board {
    pub fn create_run(
        &mut self,
        objective: String,
        coordinator: Option<SessionId>,
        workspace: Option<WorkspaceId>,
        now: Now<'_>,
    ) -> Result<RunId, BoardError> {
        let objective = text(objective, MAX_SPEC)?;
        let id = RunId::new(now.id(RunId::PREFIX));
        self.release(coordinator.as_ref());
        let (created_at, closed_at) = (now.time, None);
        let run = Run { id: id.clone(), objective, coordinator, workspace, created_at, closed_at };
        self.runs.insert(id.clone(), Arc::new(run));
        self.touch(Key::Run(id.clone()));
        Ok(id)
    }

    fn change_run(&mut self, id: &RunId, change: impl FnOnce(&mut Run)) {
        if let Some(run) = self.runs.get_mut(id) {
            change(Arc::make_mut(run));
            self.touch(Key::Run(id.clone()));
        }
    }

    fn release(&mut self, coordinator: Option<&SessionId>) {
        let theirs = |run: &&Run| coordinator.is_some() && run.coordinator.as_ref() == coordinator;
        let others: Vec<_> = self.runs().filter(theirs).map(|run| run.id.clone()).collect();
        for id in others {
            self.change_run(&id, |run| run.coordinator = None);
        }
    }

    /// Makes a terminal the coordinator. Mail of the run goes there from now on.
    pub fn use_run(&mut self, id: &RunId, session: &SessionId) -> Result<(), BoardError> {
        self.open(id)?;
        if self.worker_in(session).is_some_and(|worker| worker.run == *id) {
            return Err(BoardError::OwnWorker);
        }
        self.release(Some(session));
        self.change_run(id, |run| run.coordinator = Some(session.clone()));
        Ok(())
    }

    fn check_idle(&self, id: &RunId) -> Result<(), BoardError> {
        match self.workers().find(|worker| worker.run == *id && worker.state.is_active()) {
            Some(worker) => Err(BoardError::HasWorker { task: worker.task.clone(), worker: worker.id.clone() }),
            None => Ok(()),
        }
    }

    pub fn close_run(&mut self, id: &RunId, now: Millis) -> Result<(), BoardError> {
        self.open(id)?;
        self.check_idle(id)?;
        self.change_run(id, |run| (run.closed_at, run.coordinator) = (Some(now), None));
        Ok(())
    }

    /// Deletes a run with everything in it.
    pub fn forget_run(&mut self, id: &RunId) -> Result<(), BoardError> {
        self.run(id)?;
        self.check_idle(id)?;
        let mut gone = BTreeSet::from([Key::Run(id.clone())]);
        gone.extend(self.tasks().filter(|t| t.run == *id).map(|t| Key::Task(t.id.clone())));
        gone.extend(self.workers().filter(|w| w.run == *id).map(|w| Key::Worker(w.id.clone())));
        gone.extend(self.mail.values().filter(|m| m.run == *id).map(|m| Key::Mail(m.id.clone())));
        gone.extend(self.decisions().filter(|d| d.run == *id).map(|d| Key::Decision(d.id.clone())));
        self.runs.remove(id);
        self.tasks.retain(|_, task| task.run != *id);
        self.workers.retain(|_, worker| worker.run != *id);
        self.mail.retain(|_, mail| mail.run != *id);
        self.decisions.retain(|_, decision| decision.run != *id);
        self.touched.extend(gone);
        Ok(())
    }
}

/// Tasks.
impl Board {
    pub fn add_task(&mut self, run: &RunId, new: NewTask, now: Now<'_>) -> Result<TaskId, BoardError> {
        self.open(run)?;
        let spec = text(new.spec, MAX_SPEC)?;
        for other in new.after.iter().chain(&new.parent) {
            if self.task(other)?.run != *run {
                return Err(BoardError::OtherRun);
            }
        }
        let first_line = || spec.trim().lines().next().unwrap_or_default().to_owned();
        let title = new.title.filter(|title| !title.trim().is_empty()).unwrap_or_else(first_line);
        let id = TaskId::new(now.id(TaskId::PREFIX));
        let task = Task {
            id: id.clone(),
            run: run.clone(),
            parent: new.parent,
            title: line(&title, MAX_TITLE),
            spec,
            after: new.after,
            state: TaskState::Pending,
            result: None,
            losses: 0,
            created_at: now.time,
            updated_at: now.time,
        };
        self.tasks.insert(id.clone(), Arc::new(task));
        self.reopen(&id, now.time);
        Ok(id)
    }

    fn change_task(&mut self, id: &TaskId, now: Millis, change: impl FnOnce(&mut Task)) {
        if let Some(task) = self.tasks.get_mut(id) {
            let task = Arc::make_mut(task);
            change(task);
            task.updated_at = now;
            self.touch(Key::Task(id.clone()));
        }
    }

    /// State of a task nobody works on and that is not finished.
    fn waiting_state(&self, id: &TaskId) -> TaskState {
        let done = |id: &TaskId| self.task(id).is_ok_and(|task| task.state == TaskState::Completed);
        if self.decisions().any(|decision| decision.task == *id && decision.answer.is_none()) {
            TaskState::Blocked
        } else if self.task(id).is_ok_and(|task| task.after.iter().all(done)) {
            TaskState::Ready
        } else {
            TaskState::Pending
        }
    }

    fn reopen(&mut self, id: &TaskId, now: Millis) {
        let state = self.waiting_state(id);
        self.change_task(id, now, |task| (task.state, task.result) = (state, None));
        // What comes after it has to wait again, unless somebody works on it already.
        let next: Vec<_> = self.tasks().filter(|t| t.after.contains(id) && t.state == TaskState::Ready).collect();
        let next: Vec<_> = next.into_iter().map(|task| task.id.clone()).collect();
        for next in next {
            self.change_task(&next, now, |task| task.state = TaskState::Pending);
        }
    }

    /// Would a report of a worker that has ended still say how its task went? Not when another one has tried since, or
    /// somebody has decided about it.
    fn is_awaited(&self, worker: &Worker, task: &Task) -> bool {
        let is_last = !self.workers().any(|other| other.task == task.id && other.attempt > worker.attempt);
        let is_open = matches!(task.state, TaskState::Ready | TaskState::Pending);
        is_last && (is_open || (task.state == TaskState::Failed && task.losses >= MAX_LOSSES))
    }

    fn finish(&mut self, id: &TaskId, state: TaskState, result: Option<String>, now: Millis) {
        self.change_task(id, now, |task| (task.state, task.result) = (state, result));
        let waiting = |task: &&Task| task.state == TaskState::Pending && task.after.contains(id);
        let next: Vec<_> = self.tasks().filter(waiting).map(|task| task.id.clone()).collect();
        for id in next {
            if self.waiting_state(&id) == TaskState::Ready {
                self.change_task(&id, now, |task| task.state = TaskState::Ready);
            }
        }
    }

    fn check_free(&self, id: &TaskId) -> Result<(), BoardError> {
        self.open(&self.task(id)?.run)?;
        match self.worker_on(id) {
            Some(worker) => Err(BoardError::HasWorker { task: id.clone(), worker: worker.id.clone() }),
            None => Ok(()),
        }
    }

    /// The coordinator finishes a task itself, or gives it up.
    pub fn settle_task(
        &mut self,
        id: &TaskId,
        succeeded: bool,
        result: Option<String>,
        now: Millis,
    ) -> Result<(), BoardError> {
        self.check_free(id)?;
        if self.waiting_state(id) == TaskState::Blocked {
            return Err(BoardError::Undecided(id.clone()));
        }
        self.change_task(id, now, |task| task.losses = 0);
        self.finish(id, if succeeded { TaskState::Completed } else { TaskState::Failed }, result, now);
        Ok(())
    }

    /// Opens a finished or failed task again. Its lost workers no longer count.
    pub fn reopen_task(&mut self, id: &TaskId, now: Millis) -> Result<(), BoardError> {
        self.check_free(id)?;
        self.change_task(id, now, |task| task.losses = 0);
        self.reopen(id, now);
        Ok(())
    }

    /// Asks the user. The task waits, and nobody can work on it meanwhile.
    pub fn ask_user(
        &mut self,
        task: &TaskId,
        question: String,
        options: Vec<String>,
        now: Now<'_>,
    ) -> Result<DecisionId, BoardError> {
        let question = text(question, MAX_SPEC)?;
        if options.len() > MAX_OPTIONS {
            return Err(BoardError::TooManyOptions);
        }
        let options = options.into_iter().map(|option| text(option, MAX_OPTION)).collect::<Result<Vec<_>, _>>()?;
        self.check_free(task)?;
        if self.task(task)?.state == TaskState::Completed {
            return Err(BoardError::Finished(task.clone()));
        }
        let run = self.task(task)?.run.clone();
        let id = DecisionId::new(now.id(DecisionId::PREFIX));
        let (answer, asked_at, answered_at) = (None, now.time, None);
        let decision =
            Decision { id: id.clone(), run, task: task.clone(), question, options, answer, asked_at, answered_at };
        self.decisions.insert(id.clone(), Arc::new(decision));
        self.touch(Key::Decision(id.clone()));
        self.reopen(task, now.time);
        Ok(id)
    }

    /// The first answer stays. The task goes on once nothing about it is undecided.
    pub fn decide(&mut self, id: &DecisionId, answer: String, now: Now<'_>) -> Result<(), BoardError> {
        let answer = text(answer, MAX_SPEC)?;
        let decision = self.decision(id)?.clone();
        match &decision.answer {
            Some(old) if *old == answer => return Ok(()),
            Some(_) => return Err(BoardError::Answered(id.to_string())),
            None => {}
        }
        let to = Address::Run(decision.run.clone());
        let body = format!("The user decided for task {}: {}\n> {}", decision.task, answer, decision.question);
        self.send(Letter { from: Address::User, to, kind: MailKind::Answer, body, reply_to: None }, now)?;
        if let Some(decision) = self.decisions.get_mut(id) {
            let decision = Arc::make_mut(decision);
            (decision.answer, decision.answered_at) = (Some(answer), Some(now.time));
        }
        self.touch(Key::Decision(id.clone()));
        if self.task(&decision.task)?.state == TaskState::Blocked {
            self.reopen(&decision.task, now.time);
        }
        Ok(())
    }
}

/// Workers.
impl Board {
    fn change_worker(&mut self, id: &WorkerId, change: impl FnOnce(&mut Worker)) {
        if let Some(worker) = self.workers.get_mut(id) {
            change(Arc::make_mut(worker));
            self.touch(Key::Worker(id.clone()));
        }
    }

    /// Reserves a task for a worker that is about to start.
    pub fn hire(&mut self, task: &TaskId, hired: Hired, now: Now<'_>) -> Result<WorkerId, BoardError> {
        self.check_free(task)?;
        let found = self.task(task)?.clone();
        let may_start = found.state == TaskState::Ready || (hired.retry && found.state == TaskState::Failed);
        if !may_start || self.waiting_state(task) != TaskState::Ready {
            return Err(BoardError::NotReady { task: task.clone(), state: found.state });
        }
        if let Some(other) = self.worker_in(&hired.session) {
            return Err(BoardError::Busy(other.id.clone()));
        }
        if self.run(&found.run)?.coordinator.as_ref() == Some(&hired.session) {
            return Err(BoardError::OwnWorker);
        }
        let parent = hired.by.as_ref().and_then(|by| self.worker_in(by));
        let depth = 1 + parent.map_or(0, |worker| worker.depth);
        // One that works for another run belongs to that run, and coordinates this one.
        let parent = parent.filter(|worker| worker.run == found.run).map(|worker| worker.id.clone());
        if depth > MAX_DEPTH {
            return Err(BoardError::TooDeep);
        }
        let id = WorkerId::new(now.id(WorkerId::PREFIX));
        let earlier = self.workers().filter(|worker| worker.task == *task).map(|worker| worker.attempt).max();
        let worker = Worker {
            attempt: earlier.unwrap_or(0) + 1,
            id: id.clone(),
            run: found.run,
            task: task.clone(),
            kind: hired.kind,
            own_terminal: hired.own_terminal,
            session: hired.session,
            workspace: hired.workspace,
            parent,
            depth,
            state: WorkerState::Starting,
            note: None,
            outcome: None,
            unheard: false,
            reported: None,
            stalled: false,
            started_at: now.time,
            opened_at: (!hired.own_terminal).then_some(now.time),
            ended_at: None,
        };
        self.workers.insert(id.clone(), Arc::new(worker));
        self.touch(Key::Worker(id.clone()));
        self.change_task(task, now.time, |task| {
            (task.state, task.result) = (TaskState::Running, None);
            task.losses = if hired.retry { 0 } else { task.losses };
        });
        Ok(id)
    }

    /// The terminal of the worker exists. False when nobody wants it any more, so that it has to be ended.
    pub fn opened(&mut self, id: &WorkerId, workspace: Option<WorkspaceId>, now: Millis) -> bool {
        let Ok(worker) = self.worker(id) else { return false };
        // A quick one may have reported by now.
        let is_wanted = match worker.state {
            WorkerState::Succeeded | WorkerState::Failed => true,
            WorkerState::Stopping => false,
            state => state.is_active(),
        };
        self.change_worker(id, |worker| (worker.workspace, worker.opened_at) = (workspace, Some(now)));
        is_wanted
    }

    fn end(&mut self, id: &WorkerId, state: WorkerState, outcome: Option<String>, unheard: bool, now: Now<'_>) {
        self.change_worker(id, |worker| {
            (worker.state, worker.outcome, worker.unheard) = (state, outcome, unheard);
            (worker.note, worker.ended_at) = (None, Some(now.time));
        });
        self.return_mail(id, now);
    }

    /// It could not even be started, which trying again rarely changes.
    pub fn start_failed(&mut self, id: &WorkerId, reason: &str, now: Now<'_>) -> Result<(), BoardError> {
        let worker = self.active(id)?;
        let (task, was_stopped) = (worker.task.clone(), worker.state == WorkerState::Stopping);
        if was_stopped {
            self.end(id, WorkerState::Stopped, None, false, now);
            self.reopen(&task, now.time);
            return Ok(());
        }
        self.end(id, WorkerState::Failed, Some(reason.to_owned()), false, now);
        self.finish(&task, TaskState::Failed, Some(format!("the worker could not start: {reason}")), now.time);
        Ok(())
    }

    /// Another agent goes on in this terminal. It has got the task with the conversation.
    pub fn handed_over(&mut self, session: &SessionId, kind: AgentKind, now: Now<'_>) {
        let own = self.workers.values().filter(|worker| worker.state.is_active() && worker.session == *session);
        for id in own.map(|worker| worker.id.clone()).collect::<Vec<_>>() {
            self.change_worker(&id, |worker| {
                worker.kind = kind;
                // The one before it has ended by now, and must not be taken for this one.
                (worker.started_at, worker.opened_at) = (now.time + 1, Some(now.time + 1));
                if worker.state != WorkerState::Stopping {
                    (worker.state, worker.stalled) = (WorkerState::Starting, false);
                }
            });
        }
    }

    /// Something shows that the agent works on the task.
    pub fn confirmed(&mut self, id: &WorkerId) {
        use WorkerState::{CutOff, Starting, Unconfirmed};
        if self.worker(id).is_ok_and(|worker| matches!(worker.state, Starting | Unconfirmed | CutOff)) {
            self.change_worker(id, |worker| worker.state = WorkerState::Working);
        }
        if self.worker(id).is_ok_and(|worker| worker.stalled) {
            self.change_worker(id, |worker| worker.stalled = false);
        }
    }

    /// Time passed without a sign. That proves nothing, so the task stays with the worker.
    pub fn unconfirmed(&mut self, id: &WorkerId, now: Now<'_>) -> Result<(), BoardError> {
        let worker = self.active(id)?.clone();
        if worker.state != WorkerState::Starting {
            return Ok(());
        }
        self.change_worker(id, |worker| worker.state = WorkerState::Unconfirmed);
        let body = format!("Worker {id} was started, but nothing shows that it took its task. Look at its terminal.");
        self.alert(self.boss(&worker), body, now)
    }

    /// The agent rests without having reported or asked. Told once.
    pub fn stalled(&mut self, id: &WorkerId, now: Now<'_>) -> Result<(), BoardError> {
        let worker = self.active(id)?.clone();
        if worker.stalled || worker.state != WorkerState::Working {
            return Ok(());
        }
        self.change_worker(id, |worker| worker.stalled = true);
        let body = format!("Worker {id} ended its turn without a report. Send it a message, or look at its terminal.");
        self.alert(self.boss(&worker), body, now)
    }

    pub fn note(&mut self, id: &WorkerId, note: &str) -> Result<(), BoardError> {
        self.active(id)?;
        self.confirmed(id);
        self.change_worker(id, |worker| worker.note = Some(line(note, MAX_NOTE)));
        Ok(())
    }

    /// The worker says how it went. Only its own terminal can say that. `named` is who it says it is: an agent that has
    /// had several tasks may repeat an earlier report.
    pub fn report(
        &mut self,
        session: &SessionId,
        named: Option<&WorkerId>,
        succeeded: bool,
        report: String,
        now: Now<'_>,
    ) -> Result<(WorkerId, Reported), BoardError> {
        let report = text(report, MAX_SPEC)?;
        let own = self.workers().filter(|w| w.session == *session && named.is_none_or(|named| w.id == *named));
        let last = own.max_by_key(|worker| (worker.state.is_active(), worker.started_at, worker.id.clone()));
        let worker = last.cloned().ok_or_else(|| BoardError::NotFound("task of this terminal".into()))?;
        let state = if succeeded { WorkerState::Succeeded } else { WorkerState::Failed };
        let id = worker.id.clone();
        if let Some(before) = worker.reported {
            return if before == succeeded { Ok((id, Reported::Again)) } else { Err(BoardError::Reported(id)) };
        }
        let task = self.task(&worker.task)?;
        let (from, to) = (Address::Worker(id.clone()), self.boss(&worker));
        // Whoever stopped it or gave it up has decided about the task already.
        if !worker.state.is_active() && !(worker.unheard && self.is_awaited(&worker, task)) {
            let body = format!("Worker {id} reported late on task {}, which has moved on:\n{report}", worker.task);
            self.send(Letter { from, to, kind: MailKind::Note, body, reply_to: None }, now)?;
            self.change_worker(&id, |worker| worker.reported = Some(succeeded));
            return Ok((id, Reported::TooLate));
        }
        let verb = if succeeded { "finished" } else { "could not finish" };
        let body = format!("Worker {id} {verb} task {} ({}):\n{report}", worker.task, task.title);
        self.send(Letter { from, to, kind: MailKind::Report, body, reply_to: None }, now)?;
        self.change_worker(&id, |worker| worker.reported = Some(succeeded));
        self.end(&id, state, Some(report.clone()), false, now);
        self.change_task(&worker.task, now.time, |task| task.losses = 0);
        let outcome = if succeeded { TaskState::Completed } else { TaskState::Failed };
        self.finish(&worker.task, outcome, Some(report), now.time);
        Ok((id, Reported::Accepted))
    }

    /// The agent is gone. When nobody asked it to go, the coordinator hears about it, and the task is free again.
    pub fn vanished(&mut self, id: &WorkerId, now: Now<'_>) -> Result<(), BoardError> {
        let worker = self.active(id)?.clone();
        if worker.state == WorkerState::Stopping {
            self.end(id, WorkerState::Stopped, None, false, now);
            self.reopen(&worker.task, now.time);
            return Ok(());
        }
        self.end(id, WorkerState::Abandoned, Some("the agent ended without a report".into()), true, now);
        let losses = self.task(&worker.task)?.losses + 1;
        self.change_task(&worker.task, now.time, |task| task.losses = losses);
        let next = if losses >= MAX_LOSSES {
            let result = format!("{losses} workers in a row ended without a report");
            self.finish(&worker.task, TaskState::Failed, Some(result), now.time);
            "The task has failed."
        } else {
            self.reopen(&worker.task, now.time);
            "The task is free again."
        };
        self.alert(self.boss(&worker), format!("Worker {id} ended without a report. {next}"), now)
    }

    /// The terminal to end for a worker that shall stop. The record changes when the agent is gone.
    pub fn stop(&mut self, id: &WorkerId) -> Result<Worker, BoardError> {
        let worker = self.active(id)?.clone();
        if !worker.own_terminal {
            return Err(BoardError::NotOurs(id.clone()));
        }
        self.change_worker(id, |worker| worker.state = WorkerState::Stopping);
        Ok(worker)
    }

    /// Takes the task away without ending the agent.
    pub fn abandon(&mut self, id: &WorkerId, now: Now<'_>) -> Result<(), BoardError> {
        let task = self.active(id)?.task.clone();
        self.end(id, WorkerState::Abandoned, Some("given up by the coordinator".into()), false, now);
        self.reopen(&task, now.time);
        Ok(())
    }

    /// After a start of the daemon: every terminal is gone, but conversations can go on. `is_known` tells whether there is
    /// still a record of a terminal.
    pub fn cut_off(&mut self, is_known: impl Fn(&SessionId) -> bool, now: Now<'_>) -> Result<(), BoardError> {
        let active: Vec<_> = self.workers().filter(|worker| worker.state.is_active()).cloned().collect();
        for worker in active {
            match (worker.state, is_known(&worker.session)) {
                (WorkerState::CutOff, true) => {}
                (WorkerState::Stopping, _) => self.vanished(&worker.id, now)?,
                (_, true) => {
                    self.change_worker(&worker.id, |worker| worker.state = WorkerState::CutOff);
                    let body = format!(
                        "killerwhale was restarted while worker {} worked. Restart its terminal to go on, or abandon it.",
                        worker.id
                    );
                    self.alert(self.boss(&worker), body, now)?;
                }
                // It never got its terminal, or that was removed.
                (_, false) => {
                    self.end(&worker.id, WorkerState::Abandoned, Some("its terminal is gone".into()), false, now);
                    self.reopen(&worker.task, now.time);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
