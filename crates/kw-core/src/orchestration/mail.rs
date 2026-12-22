//! Mailboxes and questions.

use std::sync::Arc;

use super::board::{Board, BoardError, Key, Now};
use super::{Address, Mail, MailKind};
use crate::id::{MailId, RunId, SessionId, WorkerId};
use crate::project::Millis;

/// Mail of a run that is kept once it was read.
const KEPT: usize = 2_000;
/// Longest message.
const MAX_BODY: usize = 64 * 1024;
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

impl Board {
    fn run_of(&self, address: &Address) -> Option<RunId> {
        match address {
            Address::Run(run) => self.runs.contains_key(run).then(|| run.clone()),
            Address::Worker(worker) => self.workers.get(worker).map(|worker| worker.run.clone()),
            Address::User | Address::System => None,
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

    /// From killerwhale to the coordinator. A run without one still shows it.
    pub(super) fn alert(&mut self, run: &RunId, body: String, now: Now<'_>) -> Result<(), BoardError> {
        let to = Address::Run(run.clone());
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

    /// Same, and they count as read. At most `BATCH`; the rest stays unread.
    pub fn take_mail(&mut self, boxes: &[Address], now: Millis) -> Vec<Arc<Mail>> {
        let mut taken = self.unread(boxes);
        taken.truncate(BATCH);
        for mail in &taken {
            if let Some(mail) = self.mail.get_mut(&mail.id) {
                Arc::make_mut(mail).read_at = Some(now);
            }
            self.touch(Key::Mail(mail.id.clone()));
        }
        taken
    }

    pub fn ask(&mut self, worker: &WorkerId, question: String, now: Now<'_>) -> Result<MailId, BoardError> {
        let run = self.active(worker)?.run.clone();
        let (from, to) = (Address::Worker(worker.clone()), Address::Run(run));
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

    /// The answer to a question, if there is one. The letter that brings it counts as read then.
    pub fn take_answer(&mut self, id: &MailId, now: Millis) -> Result<Option<String>, BoardError> {
        let question = self.mail(id)?;
        if question.kind != MailKind::Question {
            return Err(BoardError::NoQuestion(id.clone()));
        }
        let Some(answer) = question.answer.clone() else { return Ok(None) };
        let letter = self.mail.values_mut().find(|mail| mail.reply_to.as_ref() == Some(id) && mail.read_at.is_none());
        if let Some(letter) = letter {
            Arc::make_mut(letter).read_at = Some(now);
            let key = Key::Mail(letter.id.clone());
            self.touch(key);
        }
        Ok(Some(answer))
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
