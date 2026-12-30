//! Lets another agent, or another model of the same one, go on in the terminal of an agent.

use std::path::PathBuf;

use kw_core::agent::{Activity, Agent, AgentKind, LaunchOptions};
use kw_core::handover::{Talk, brief_of_screen};
use kw_core::id::{AgentId, SessionId};
use kw_core::path::one_line;
use kw_core::session::Session;

use super::Engine;
use crate::api::{Accepted, Caller, Failure, FailureKind, Successor};
use crate::prompts::Manner;

/// Bytes of one argument that Linux takes, with some room.
const LONGEST: usize = 120_000;

fn blocked(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Blocked, message)
}

impl Engine {
    /// Ends an agent and starts the next one in its terminal, when nothing is lost by that but what the user has accepted to.
    pub(super) fn hand_over(
        &self,
        caller: &Caller,
        id: &AgentId,
        next: Successor,
        accepted: &Accepted,
    ) -> Result<Session, Failure> {
        self.check_user(caller, "let another agent take over")?;
        let agent = self.sessions.agents().get(id)?;
        let conflict = |message: &str| Failure::new(FailureKind::Conflict, message);
        let session = agent.session.clone().ok_or_else(|| conflict("it runs in another terminal application"))?;
        let is_same = next.kind == agent.kind;
        if is_same && next.model.is_none() {
            return Err(Failure::new(FailureKind::Invalid, "choose another agent, or another model for this one"));
        }
        if !self.programs.installed().contains(&next.kind) {
            return Err(Failure::new(FailureKind::NotFound, format!("{} is not installed", next.kind.label())));
        }
        // Read before anything ends, so that a failure costs nothing.
        let command = self.succession(&agent, next)?;
        let folder: PathBuf = agent.cwd.clone();
        if !self.files.is_dir(&folder) {
            return Err(conflict("the folder it was started in is gone"));
        }
        let workspace = self.current_owner_of(&folder)?;
        // Its worker is not lost while nothing runs in the terminal.
        let _held = self.teams.hold(&session);
        if self.sessions.get(&session)?.is_running() {
            let losses = if *accepted == Accepted::Everything { Vec::new() } else { self.losses(id, &session)? };
            let is_known = |loss: &String| matches!(accepted, Accepted::To(known) if known.contains(loss));
            if let Some(loss) = losses.into_iter().find(|loss| !is_known(loss)) {
                return Err(blocked(loss));
            }
            self.sessions.stop_and_wait(&session)?;
            // So that it is known as ended before the next one begins.
            self.find_agents();
        }
        let kind = command.0;
        let started = self.sessions.restart(&session, folder, workspace.as_ref(), None, Some(command.1))?;
        self.teams.handed_over(&session, kind)?;
        self.assign();
        Ok(started)
    }

    /// What is lost by ending it and all else in its terminal.
    fn losses(&self, id: &AgentId, session: &SessionId) -> Result<Vec<String>, Failure> {
        let agent = self.sessions.agents().get(id)?;
        let name = agent.kind.label();
        if !agent.is_alive() {
            return Ok(vec!["it has ended, but its terminal still runs and would be ended".into()]);
        }
        let mut losses = Vec::new();
        match agent.status.activity {
            Activity::Working => losses.push(format!("{name} works, and its turn would be cut off")),
            Activity::Background => losses.push(format!("{name} has work in the background, which would be cut off")),
            Activity::NeedsYou(_) => losses.push(format!("{name} asks something, which would be lost")),
            Activity::Unknown => losses.push(format!("nobody can tell whether {name} is at work")),
            Activity::Idle | Activity::Done(_) => {
                if agent.status.might_have_background() {
                    losses.push(format!("{name} may still have work in the background, which would be cut off"));
                }
                let unready = self.prompts.check(&self.sessions, id, Manner::Resting).err();
                losses.extend(unready.map(|failure| failure.message));
            }
        }
        if agent.crew.alive() > 0 {
            losses.push(format!("{name} has subagents at work, which would be ended"));
        }
        match self.sessions.beside(session, agent.pid) {
            Some(others) if others.is_empty() => {}
            Some(others) => {
                losses.push(format!("{} runs in its terminal, too, and would be ended", one_line(&others.join(", "))));
            }
            None => losses.push("nobody can tell what else runs in its terminal, and it would be ended".into()),
        }
        Ok(losses)
    }

    /// The kind of the next one, and how it is started.
    fn succession(&self, agent: &Agent, next: Successor) -> Result<(AgentKind, Vec<String>), Failure> {
        let Successor { kind, model, more } = next;
        let (prompt, resume) = if kind == agent.kind {
            let conversation = agent.conversation.clone();
            let conversation = conversation
                .ok_or_else(|| Failure::new(FailureKind::Conflict, "it has not told which conversation it has"))?;
            (more, Some(self.programs.resuming(kind, &conversation, &agent.cwd)))
        } else {
            (Some(self.brief_of(agent, more.as_deref())?), None)
        };
        let options = LaunchOptions { prompt, model, resume, extra: self.programs.reporting(kind) };
        let command = kind.launch(&options);
        let command = command.ok_or_else(|| Failure::new(FailureKind::Invalid, "a model cannot begin with a dash"))?;
        let command = self.programs.in_shell(&command);
        // The system would refuse it, and the old one would have ended for nothing.
        if command.iter().any(|argument| argument.len() > LONGEST || argument.contains('\0')) {
            let message = "what the next one would be told is too long, or has characters that cannot be passed on";
            return Err(Failure::new(FailureKind::Invalid, message));
        }
        Ok((kind, command))
    }

    fn brief_of(&self, agent: &Agent, more: Option<&str>) -> Result<String, Failure> {
        let mut talk = Talk::default();
        if let Some(conversation) = &agent.conversation {
            // What is on the screen has to do when it cannot be read.
            let _ = self.programs.transcript(agent.kind, conversation, false, &mut |entry| talk.add(entry));
        }
        if !talk.is_empty() {
            return Ok(talk.brief(agent.kind, more));
        }
        let screen = agent.session.as_ref().map(|session| self.sessions.text(session)).transpose()?;
        let screen = screen.filter(|screen| !screen.trim().is_empty());
        let nothing = || Failure::new(FailureKind::Conflict, "nothing is known about what it was asked");
        Ok(brief_of_screen(agent.kind, &screen.ok_or_else(nothing)?, more))
    }
}
