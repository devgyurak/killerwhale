//! Mailboxes and questions.

use std::sync::Arc;

use super::board::{Board, BoardError, Key, Now};
use super::{Address, MAX_SPEC, Mail, MailKind, Worker};
use crate::id::{MailId, RunId, SessionId, WorkerId};
use crate::project::Millis;

/// Mail of a run that is kept once it was read.
const KEPT: usize = 2_000;
/// Most unread messages in a mailbox. Reports and alerts are always taken, since there are only as many as workers.
const MAX_UNREAD: usize = 1_000;
/// Longest message: a question and its answer, and who says it.
const MAX_BODY: usize = 2 * MAX_SPEC + 1024;
/// Most messages handed out at once.
const BATCH: usize = 50;

/// A message to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter {
    pub from: Address,
    pub to: Address,
    pub kind: MailKind,
    pub body: String,
    pub reply_to: Option<MailId>,
}

fn names(ids: &[MailId]) -> String {
    ids.iter().take(10).map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

impl Board {
    pub fn run_of(&self, address: &Address) -> Option<RunId> {
        match address {
            Address::Run(run) => self.runs.contains_key(run).then(|| run.clone()),
            Address::Worker(worker) => self.workers.get(worker).map(|worker| worker.run.clone()),
            Address::Agent(_) | Address::User | Address::System => None,
        }
    }

    /// Everything a terminal gets mail for: the task it works on, and the runs it coordinates.
    pub fn mailboxes(&self, session: &SessionId) -> Vec<Address> {
        let worker = self.worker_in(session).map(|worker| Address::Worker(worker.id.clone()));
        let run = self.coordinated_by(session).map(|run| Address::Run(run.id.clone()));
        worker.into_iter().chain(run).collect()
    }

    pub fn send(&mut self, letter: Letter, now: Now<'_>) -> Result<MailId, BoardError> {
        if letter.body.len() > MAX_BODY {
            return Err(BoardError::TooLong { limit: MAX_BODY });
        }
        if letter.body.trim().is_empty() {
            return Err(BoardError::Empty);
        }
        let run = self.run_of(&letter.to).or_else(|| self.run_of(&letter.from));
        let run = run.ok_or_else(|| BoardError::NotFound(letter.to.to_string()))?;
        if let Address::Worker(id) = &letter.to
            && !self.worker(id)?.state.is_active()
        {
            return Err(BoardError::WorkerEnded(id.clone()));
        }
        let is_text = matches!(letter.kind, MailKind::Note | MailKind::Question);
        if is_text
            && self.mail.values().filter(|mail| mail.read_at.is_none() && mail.to == letter.to).count() >= MAX_UNREAD
        {
            return Err(BoardError::Full(letter.to.to_string()));
        }
        let id = MailId::new(now.id(MailId::PREFIX));
        let number = self.mail.values().map(|mail| mail.number).max().unwrap_or(0) + 1;
        let Letter { from, to, kind, body, reply_to } = letter;
        let mail = Mail {
            id: id.clone(),
            number,
            run: run.clone(),
            from,
            to,
            kind,
            body,
            reply_to,
            answer: None,
            sent_at: now.time,
            read_at: None,
        };
        self.mail.insert(id.clone(), Arc::new(mail));
        self.touch(Key::Mail(id.clone()));
        self.forget_old_mail(&run);
        Ok(id)
    }

    /// From killerwhale to whoever started a worker. A run without a coordinator still shows it.
    pub(super) fn alert(&mut self, to: Address, body: String, now: Now<'_>) -> Result<(), BoardError> {
        self.send(Letter { from: Address::System, to, kind: MailKind::Alert, body, reply_to: None }, now).map(drop)
    }

    fn forget_old_mail(&mut self, run: &RunId) {
        let open = |mail: &Mail| mail.kind == MailKind::Question && mail.answer.is_none();
        let mut done: Vec<_> =
            self.mail.values().filter(|m| m.run == *run && m.read_at.is_some() && !open(m)).cloned().collect();
        done.sort_by_key(|mail| mail.number);
        for mail in done.iter().rev().skip(KEPT) {
            self.mail.remove(&mail.id);
            self.touch(Key::Mail(mail.id.clone()));
        }
    }

    /// Unread mail, the oldest first.
    pub fn unread(&self, boxes: &[Address]) -> Vec<Arc<Mail>> {
        let mut unread: Vec<_> =
            self.mail.values().filter(|mail| mail.read_at.is_none() && boxes.contains(&mail.to)).cloned().collect();
        unread.sort_by_key(|mail| mail.number);
        unread
    }

    /// What is handed out at once. It stays unread until the reader says that it has arrived.
    pub fn next_mail(&self, boxes: &[Address]) -> Vec<Arc<Mail>> {
        let mut next = self.unread(boxes);
        next.truncate(BATCH);
        next
    }

    /// Mail in these mailboxes has arrived. Others keep theirs.
    pub fn mark_read(&mut self, ids: &[MailId], boxes: &[Address], now: Millis) {
        for id in ids {
            if let Some(mail) = self.mail.get_mut(id).filter(|mail| mail.read_at.is_none() && boxes.contains(&mail.to))
            {
                Arc::make_mut(mail).read_at = Some(now);
                self.touch(Key::Mail(id.clone()));
            }
        }
    }

    /// Who hears from a worker: the one that started it, as long as it works itself, and else the coordinator.
    /// Source: Orca O/db/dispatch-context, where reports go to the terminal that gave the task.
    pub(super) fn boss(&self, worker: &Worker) -> Address {
        let parent = |id: &WorkerId| self.workers.get(id).and_then(|worker| worker.parent.clone());
        let above = std::iter::successors(worker.parent.clone(), parent).take(self.workers.len());
        let active = above.into_iter().find(|id| self.worker(id).is_ok_and(|worker| worker.state.is_active()));
        active.map_or_else(|| Address::Run(worker.run.clone()), Address::Worker)
    }

    /// Nobody reads the mail of a worker that has ended. What its own workers told it is for the next one above, who
    /// also hears what never reached it.
    pub(super) fn return_mail(&mut self, worker: &WorkerId, now: Now<'_>) {
        let own = [Address::Worker(worker.clone())];
        let Ok(boss) = self.worker(worker).map(|worker| self.boss(worker)) else { return };
        let is_open = |mail: &Mail| mail.kind == MailKind::Question && mail.answer.is_none();
        let is_news = |mail: &Mail| {
            mail.read_at.is_none() && matches!(mail.kind, MailKind::Report | MailKind::Alert | MailKind::Question)
        };
        let to_boss = |mail: &&Arc<Mail>| own.contains(&mail.to) && (is_open(mail) || is_news(mail));
        let moved: Vec<_> = self.mail.values().filter(to_boss).map(|mail| mail.id.clone()).collect();
        for id in moved {
            if let Some(mail) = self.mail.get_mut(&id) {
                let mail = Arc::make_mut(mail);
                (mail.to, mail.read_at) = (boss.clone(), None);
                self.touch(Key::Mail(id));
            }
        }
        let unread: Vec<_> = self.unread(&own).iter().map(|mail| mail.id.clone()).collect();
        if unread.is_empty() {
            return;
        }
        self.mark_read(&unread, &own, now.time);
        let count = unread.len();
        let body = format!("Worker {worker} ended before it read {count} of your messages: {}", names(&unread));
        // The text is short and the run exists.
        let _ = self.alert(boss, body, now);
    }

    pub fn ask(&mut self, worker: &WorkerId, question: String, now: Now<'_>) -> Result<MailId, BoardError> {
        let to = self.boss(self.active(worker)?);
        let from = Address::Worker(worker.clone());
        self.send(Letter { from, to, kind: MailKind::Question, body: question, reply_to: None }, now)
    }

    /// Is the worker waiting for an answer?
    pub fn is_asking(&self, worker: &WorkerId) -> bool {
        let from = Address::Worker(worker.clone());
        self.mail.values().any(|m| m.kind == MailKind::Question && m.answer.is_none() && m.from == from)
    }

    /// Answers a question. The first answer stays; repeating it changes nothing.
    pub fn answer(&mut self, id: &MailId, by: Address, text: String, now: Now<'_>) -> Result<(), BoardError> {
        let question = self.mail(id)?.clone();
        if question.kind != MailKind::Question {
            return Err(BoardError::NoQuestion(id.clone()));
        }
        match &question.answer {
            Some(answer) if *answer == text => return Ok(()),
            Some(_) => return Err(BoardError::Answered(id.to_string())),
            None => {}
        }
        let reply_to = Some(id.clone());
        let to = question.from.clone();
        self.send(Letter { from: by, to, kind: MailKind::Answer, body: text.clone(), reply_to }, now)?;
        if let Some(mail) = self.mail.get_mut(id) {
            let mail = Arc::make_mut(mail);
            mail.answer = Some(text);
            mail.read_at = mail.read_at.or(Some(now.time));
        }
        self.touch(Key::Mail(id.clone()));
        Ok(())
    }

    /// The letter that answers a question, if there is one.
    pub fn answer_to(&self, id: &MailId) -> Result<Option<&Arc<Mail>>, BoardError> {
        if self.mail(id)?.kind != MailKind::Question {
            return Err(BoardError::NoQuestion(id.clone()));
        }
        Ok(self.mail.values().find(|mail| mail.kind == MailKind::Answer && mail.reply_to.as_ref() == Some(id)))
    }

    pub fn mail(&self, id: &MailId) -> Result<&Arc<Mail>, BoardError> {
        self.mail.get(id).ok_or_else(|| BoardError::NotFound(id.to_string()))
    }

    /// All mail of a run in order.
    pub fn mail_of(&self, run: &RunId) -> Vec<Arc<Mail>> {
        let mut all: Vec<_> = self.mail.values().filter(|mail| mail.run == *run).cloned().collect();
        all.sort_by_key(|mail| mail.number);
        all
    }
}
