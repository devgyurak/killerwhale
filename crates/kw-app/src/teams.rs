//! Runs of agents that work together: keeps the board, watches the workers, and tells agents about their mail.
//!
//! The board only changes together with the store, so nobody is told about something a restart would forget.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::agent::{Activity, Agent, AgentKind, Outcome};
use kw_core::id::{DecisionId, MailId, RunId, SessionId, WorkerId};
use kw_core::orchestration::{
    Address, Board, BoardError, Charge, Key, Letter, Mail, MailKind, Now, Overview, Run, Worker, WorkerState, pointer,
};
use kw_core::project::Millis;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::api::{Failure, FailureKind, Recipient, RunDetails};
use crate::changes::Changes;
use crate::ports::{Change, Clock, Ids, Store, StoreError};
use crate::prompts::{Manner, Prompts};
use crate::sessions::Sessions;

const RUN: &str = "run";
const TASK: &str = "task";
const WORKER: &str = "worker";
const MAIL: &str = "mail";
const DECISION: &str = "decision";

/// A worker without a sign of work for this long is reported. Source: Orca
/// src/shared/orchestration/orchestration-timing-budgets.ts
const START_PATIENCE: Millis = 60_000;
/// How long it may take until a worker has its terminal. A large worktree and its setup come first.
const OPEN_PATIENCE: Millis = 30 * 60_000;
/// Agents rest for a moment between two steps, too.
const REST: Millis = 15_000;
/// An agent that did not read its mail is told again.
const REMIND: Millis = 10 * 60_000;

pub struct TeamPorts {
    pub store: Arc<dyn Store>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn Ids>,
}

/// What an agent was told about its mail.
struct Told {
    mail: HashSet<MailId>,
    at: Millis,
}

pub struct Teams {
    ports: TeamPorts,
    changes: Arc<Changes>,
    board: Mutex<Arc<Board>>,
    told: Mutex<HashMap<SessionId, Told>>,
    /// Terminals in which nothing runs for a moment, because another agent takes over.
    held: Mutex<HashSet<SessionId>>,
}

/// For as long as it is there, a worker without a program is not given up.
pub struct Held<'a> {
    teams: &'a Teams,
    session: SessionId,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.teams.held.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.session);
    }
}

impl From<BoardError> for Failure {
    fn from(e: BoardError) -> Self {
        use BoardError as E;
        let kind = match &e {
            E::NotFound(_) => FailureKind::NotFound,
            E::NoQuestion(_) | E::OtherRun | E::Empty | E::TooLong { .. } | E::TooDeep | E::TooManyOptions => {
                FailureKind::Invalid
            }
            _ => FailureKind::Conflict,
        };
        Self::new(kind, e.to_string())
    }
}

fn stored(e: StoreError) -> Failure {
    Failure::new(FailureKind::Unavailable, e.to_string())
}

fn load<T: DeserializeOwned>(store: &dyn Store, kind: &str) -> Result<Vec<T>, Failure> {
    let read = |(id, json): (String, String)| {
        let unreadable = |e| Failure::new(FailureKind::Unavailable, format!("stored {kind} {id} is unreadable: {e}"));
        serde_json::from_str(&json).map_err(unreadable)
    };
    store.load(kind).map_err(stored)?.into_iter().map(read).collect()
}

fn change<T: Serialize>(kind: &'static str, id: &impl ToString, record: Option<&T>) -> Result<Change, Failure> {
    let id = id.to_string();
    let Some(record) = record else { return Ok(Change::Delete { kind, id }) };
    let json = serde_json::to_string(record).map_err(|e| Failure::new(FailureKind::Unavailable, e.to_string()))?;
    Ok(Change::Put { kind, id, json })
}

fn update(board: &Board, key: &Key) -> Result<Change, Failure> {
    match key {
        Key::Run(id) => change(RUN, id, board.run(id).ok()),
        Key::Task(id) => change(TASK, id, board.task(id).ok()),
        Key::Worker(id) => change(WORKER, id, board.worker(id).ok()),
        Key::Mail(id) => change(MAIL, id, board.mail(id).ok().map(AsRef::as_ref)),
        Key::Decision(id) => change(DECISION, id, board.decision(id).ok()),
    }
}

/// What the terminal of a worker shows about it.
enum Seen {
    /// The terminal was removed.
    Removed,
    /// Its agent, or its terminal, has ended.
    Gone,
    Works,
    /// Waiting for background work; mail can reach it, but it is not stalled.
    Waits {
        since: Millis,
    },
    Rests {
        since: Millis,
        /// It has finished a turn.
        done: bool,
    },
    /// Its agent is there, and does not tell more.
    Alive,
    /// Nothing that proves anything.
    Nothing,
}

fn look(sessions: &Sessions, agents: &[Agent], worker: &Worker) -> Seen {
    let session = &worker.session;
    // Agents that ended before belong to an earlier use of the terminal.
    let since = worker.opened_at.unwrap_or(worker.started_at);
    let own = agents
        .iter()
        .filter(|agent| agent.session.as_ref() == Some(session) && agent.ended_at.is_none_or(|end| end >= since));
    let (own, others): (Vec<_>, Vec<_>) = own.partition(|agent| agent.kind == worker.kind);
    match sessions.get(session) {
        Ok(session) if session.is_running() => {}
        Ok(_) => return Seen::Gone,
        // Whoever starts the worker is about to make it.
        Err(_) if worker.own_terminal && worker.opened_at.is_none() => return Seen::Nothing,
        Err(_) => return Seen::Removed,
    }
    match own.into_iter().max_by_key(|agent| (agent.is_alive(), agent.started_at)) {
        Some(agent) if !agent.is_alive() => Seen::Gone,
        Some(agent) => match agent.status.activity {
            Activity::Working => Seen::Works,
            Activity::Background => Seen::Waits { since: agent.status.since },
            Activity::Done(Outcome::Completed) if agent.status.might_have_background() => Seen::Alive,
            Activity::Done(_) => Seen::Rests { since: agent.status.since, done: true },
            Activity::Idle => Seen::Rests { since: agent.status.since, done: false },
            Activity::NeedsYou(_) | Activity::Unknown => Seen::Alive,
        },
        // A helper it had started has outlived it, and took its place in the terminal.
        None if worker.state == WorkerState::Working && others.iter().any(|agent| agent.is_alive()) => Seen::Gone,
        None => Seen::Nothing,
    }
}

impl Teams {
    /// Workers of an earlier daemon are cut off: their terminals are gone.
    pub fn open(ports: TeamPorts, changes: Arc<Changes>, sessions: &Sessions) -> Result<Self, Failure> {
        let store = ports.store.as_ref();
        let board = Board::load(
            load(store, RUN)?,
            load(store, TASK)?,
            load(store, WORKER)?,
            load(store, MAIL)?,
            load(store, DECISION)?,
        );
        let teams =
            Self { ports, changes, board: Mutex::new(Arc::new(board)), told: Mutex::default(), held: Mutex::default() };
        teams.change(|board, now| board.cut_off(|session| sessions.get(session).is_ok(), now))?;
        Ok(teams)
    }

    fn lock(&self) -> MutexGuard<'_, Arc<Board>> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// As it is now. Later changes do not show in it.
    pub fn board(&self) -> Arc<Board> {
        self.lock().clone()
    }

    pub fn overview(&self) -> Overview {
        self.board().overview()
    }

    /// All of a change happens and is stored, or none of it.
    pub fn change<T>(&self, run: impl FnOnce(&mut Board, Now<'_>) -> Result<T, BoardError>) -> Result<T, Failure> {
        let fresh = || self.ports.ids.fresh();
        let mut board = self.lock();
        let mut next = Board::clone(&board);
        let result = run(&mut next, Now { time: self.ports.clock.now(), fresh: &fresh })?;
        let updates = next.take_touched().iter().map(|key| update(&next, key)).collect::<Result<Vec<_>, _>>()?;
        if updates.is_empty() {
            return Ok(result);
        }
        self.ports.store.commit(&updates).map_err(stored)?;
        *board = Arc::new(next);
        drop(board);
        self.changes.announce();
        Ok(result)
    }

    pub fn hold(&self, session: &SessionId) -> Held<'_> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner).insert(session.clone());
        Held { teams: self, session: session.clone() }
    }

    /// Another agent does the work of the one in this terminal now.
    pub fn handed_over(&self, session: &SessionId, kind: AgentKind) -> Result<(), Failure> {
        self.change(|board, now| {
            board.handed_over(session, kind, now);
            Ok(())
        })
    }

    /// Compares every worker with what its terminal shows. `agents` must have been looked at just before.
    pub fn observe(&self, sessions: &Sessions) {
        let board = self.board();
        let now = self.ports.clock.now();
        let active: Vec<_> = board.workers().filter(|worker| worker.state.is_active()).collect();
        if active.is_empty() {
            return;
        }
        let agents = sessions.agents().all();
        for worker in active {
            let id = &worker.id;
            let seen = look(sessions, &agents, worker);
            let confirm = || {
                self.change(|board, _| {
                    board.confirmed(id);
                    Ok(())
                })
            };
            let is_new = matches!(worker.state, WorkerState::Starting | WorkerState::Unconfirmed);
            // Asked after looking. All terminals end with the daemon, and those workers are cut off, not lost.
            if sessions.is_shut() {
                return;
            }
            if self.held.lock().unwrap_or_else(PoisonError::into_inner).contains(&worker.session) {
                continue;
            }
            // Whoever changed it meanwhile knows better, so a refused change is not repeated here.
            let _ = match seen {
                // Its terminal ended together with the daemon, and can be started again.
                Seen::Gone if worker.state == WorkerState::CutOff => Ok(()),
                Seen::Gone | Seen::Removed => self.change(|board, now| board.vanished(id, now)),
                Seen::Works if worker.stalled || worker.state != WorkerState::Working => confirm(),
                Seen::Waits { since }
                    if (!is_new || worker.own_terminal || since >= worker.started_at)
                        && (worker.stalled || worker.state != WorkerState::Working) =>
                {
                    confirm()
                }
                // Its terminal was restarted.
                Seen::Rests { .. } | Seen::Alive if worker.state == WorkerState::CutOff => confirm(),
                // A quick turn can begin and end between two looks. One of an agent that ran before may be older.
                Seen::Rests { since, done: true } if is_new && (worker.own_terminal || since >= worker.started_at) => {
                    confirm()
                }
                Seen::Rests { since, .. }
                    if worker.state == WorkerState::Working
                        && !worker.stalled
                        && now.saturating_sub(since) >= REST
                        && !board.is_asking(id)
                        && !board.is_waiting_for_workers(id) =>
                {
                    self.change(|board, now| board.stalled(id, now))
                }
                Seen::Rests { .. } | Seen::Alive | Seen::Nothing | Seen::Works | Seen::Waits { .. } => {
                    let (since, patience) =
                        worker.opened_at.map_or((worker.started_at, OPEN_PATIENCE), |opened| (opened, START_PATIENCE));
                    if now.saturating_sub(since) >= patience && worker.state == WorkerState::Starting {
                        self.change(|board, now| board.unconfirmed(id, now))
                    } else {
                        Ok(())
                    }
                }
            };
        }
    }

    /// Agents that rest and have mail they were not told about.
    fn due(&self, sessions: &Sessions) -> Vec<(Agent, SessionId, HashSet<MailId>)> {
        let board = self.board();
        let now = self.ports.clock.now();
        let told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        let is_resting =
            |agent: &Agent| matches!(agent.status.activity, Activity::Idle | Activity::Background | Activity::Done(_));
        let mut due = Vec::new();
        for agent in sessions.agents().all().into_iter().filter(|agent| agent.is_alive() && is_resting(agent)) {
            let Some(session) = agent.session.clone() else { continue };
            let unread = board.unread(&board.mailboxes(&session));
            let is_told = |told: &Told| {
                now.saturating_sub(told.at) < REMIND && unread.iter().all(|mail| told.mail.contains(&mail.id))
            };
            if !unread.is_empty() && !told.get(&session).is_some_and(is_told) && !sessions.has_draft(&session) {
                due.push((agent, session, unread.iter().map(|mail| mail.id.clone()).collect()));
            }
        }
        due
    }

    /// Wakes resting agents that have mail. Can take a while, because it waits for the agents to react.
    pub fn deliver(&self, sessions: &Arc<Sessions>, prompts: &Prompts) {
        for (agent, session, mail) in self.due(sessions) {
            if sessions.is_shut() {
                return;
            }
            let sent = prompts.send(sessions, &agent.id, &pointer(mail.len()), Manner::Resting);
            // An agent that cannot be reached now is tried again on the next call. Its mail stays unread. When the text
            // is on the line without having been submitted, another one would only make it longer.
            if sent.is_ok() || sent.is_err_and(|unsent| unsent.is_typed()) {
                let told = Told { mail, at: self.ports.clock.now() };
                self.told.lock().unwrap_or_else(PoisonError::into_inner).insert(session, told);
            }
        }
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        told.retain(|session, _| sessions.get(session).is_ok());
    }

    /// What waits in the mailboxes of a terminal, at most as much as is read at once.
    pub fn next_mail(&self, session: &SessionId) -> Vec<Arc<Mail>> {
        let board = self.board();
        board.next_mail(&board.mailboxes(session))
    }

    /// The reader in a terminal has got these.
    pub fn mark_read(&self, session: &SessionId, mail: &[MailId]) -> Result<(), Failure> {
        self.change(|board, now| {
            board.mark_read(mail, &board.mailboxes(session), now.time);
            Ok(())
        })
    }

    /// The answer to a question of the worker in a terminal, if there is one.
    pub fn answer_to(&self, session: Option<&SessionId>, question: &MailId) -> Result<Option<Arc<Mail>>, Failure> {
        let own = self.own_worker(session)?;
        let board = self.board();
        if board.mail(question)?.from != Address::Worker(own.id) {
            return Err(Failure::new(FailureKind::Conflict, "another worker asked that"));
        }
        Ok(board.answer_to(question)?.cloned())
    }

    /// Refuses what the worker in a terminal may not decide.
    pub fn check_in_charge(&self, session: Option<&SessionId>, run: &RunId, of: Charge<'_>) -> Result<(), Failure> {
        Ok(self.board().check_in_charge(session, run, of)?)
    }

    /// Agents of a run may not answer for the user.
    pub fn check_may_decide(&self, session: Option<&SessionId>, decision: &DecisionId) -> Result<(), Failure> {
        let board = self.board();
        let run = &board.decision(decision)?.run;
        let is_of_run = session.is_some_and(|session| {
            let coordinates = board.coordinated_by(session).is_some_and(|own| own.id == *run);
            coordinates || board.workers_in(session, run).next().is_some()
        });
        if is_of_run {
            let message = "this question is for the user, who answers it outside of the terminals of this run";
            return Err(Failure::new(FailureKind::Conflict, message));
        }
        Ok(())
    }

    /// The run a caller means: the one named, or the one it coordinates or works for.
    pub fn run_of(&self, session: Option<&SessionId>, named: Option<RunId>) -> Result<RunId, Failure> {
        let board = self.board();
        if let Some(run) = named {
            return Ok(board.run(&run)?.id.clone());
        }
        let own = session.and_then(|session| {
            let worker = || board.worker_in(session).map(|worker| worker.run.clone());
            board.coordinated_by(session).map(|run| run.id.clone()).or_else(worker)
        });
        let mut open = board.runs().filter(|run| run.is_open());
        let only = open.next().filter(|_| open.next().is_none()).map(|run| run.id.clone());
        own.or(only).ok_or_else(|| Failure::new(FailureKind::Invalid, "this terminal has no run; name one with --run"))
    }

    pub fn details(&self, id: &RunId) -> Result<RunDetails, Failure> {
        let board = self.board();
        let run = board.run(id)?.clone();
        let mut tasks: Vec<_> = board.tasks().filter(|task| task.run == *id).cloned().collect();
        let mut workers: Vec<_> = board.workers().filter(|worker| worker.run == *id).cloned().collect();
        let mut decisions: Vec<_> = board.decisions().filter(|decision| decision.run == *id).cloned().collect();
        tasks.sort_by_key(|task| task.created_at);
        workers.sort_by_key(|worker| worker.started_at);
        decisions.sort_by_key(|decision| decision.asked_at);
        let mail = board.mail_of(id).iter().map(|mail| Mail::clone(mail)).collect();
        Ok(RunDetails { run, tasks, workers, decisions, mail })
    }

    pub fn runs(&self) -> Vec<Run> {
        let mut runs: Vec<_> = self.board().runs().cloned().collect();
        runs.sort_by_key(|run| run.created_at);
        runs
    }

    /// The terminal that reports. Its worker may be over already, so only the board can judge that.
    pub fn reporter<'a>(&self, session: Option<&'a SessionId>) -> Result<&'a SessionId, Failure> {
        session.ok_or_else(|| Failure::new(FailureKind::Invalid, "this is no terminal of a worker"))
    }

    /// The worker whose task the terminal of the caller has.
    pub fn own_worker(&self, session: Option<&SessionId>) -> Result<Worker, Failure> {
        let board = self.board();
        let own = session.and_then(|session| board.worker_in(session)).cloned();
        own.ok_or_else(|| Failure::new(FailureKind::Invalid, "this terminal has no task of a run"))
    }

    /// Who somebody in this terminal is to a run. `other` is who it is when it has nothing to do with it.
    fn sender(board: &Board, session: Option<&SessionId>, run: &RunId, other: Address) -> Address {
        let boxes = session.map(|session| board.mailboxes(session)).unwrap_or_default();
        boxes.into_iter().find(|address| board.run_of(address).as_ref() == Some(run)).unwrap_or(other)
    }

    /// Returns to how many.
    pub fn send(
        &self,
        session: Option<&SessionId>,
        other: Address,
        run: &RunId,
        to: &Recipient,
        body: &str,
    ) -> Result<usize, Failure> {
        self.change(|board, now| {
            let from = Self::sender(board, session, run, other);
            let all: Vec<_> = match to {
                Recipient::Coordinator => vec![Address::Run(board.run(run)?.id.clone())],
                Recipient::Worker(id) => vec![Address::Worker(id.clone())],
                Recipient::Workers => {
                    let active = board.workers().filter(|worker| worker.run == *run && worker.state.is_active());
                    active.map(|worker| Address::Worker(worker.id.clone())).collect()
                }
            };
            let others: Vec<_> = all.into_iter().filter(|to| *to != from).collect();
            for to in &others {
                let (from, to, body) = (from.clone(), to.clone(), body.to_owned());
                board.send(Letter { from, to, kind: MailKind::Note, body, reply_to: None }, now)?;
            }
            Ok(others.len())
        })
    }

    pub fn answer(
        &self,
        session: Option<&SessionId>,
        other: Address,
        id: &MailId,
        text: String,
    ) -> Result<(), Failure> {
        self.change(|board, now| {
            let question = board.mail(id)?;
            let (run, from) = (question.run.clone(), question.from.clone());
            let of = if let Address::Worker(worker) = &from { Charge::Worker(worker) } else { Charge::Run };
            board.check_in_charge(session, &run, of)?;
            board.answer(id, Self::sender(board, session, &run, other), text, now)
        })
    }

    pub fn worker(&self, id: &WorkerId) -> Result<Worker, Failure> {
        Ok(self.board().worker(id)?.clone())
    }
}
