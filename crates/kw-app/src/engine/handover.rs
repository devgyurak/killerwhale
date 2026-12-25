//! Lets another agent, or another model of the same one, go on in the terminal of an agent.

use std::path::PathBuf;

use kw_core::agent::{Activity, Agent, AgentKind, LaunchOptions};
use kw_core::handover::{Talk, brief_of_screen};
use kw_core::id::AgentId;
use kw_core::session::Session;

use super::Engine;
use crate::api::{Caller, Failure, FailureKind, Successor};
use crate::prompts::Manner;

fn blocked(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Blocked, message)
}

impl Engine {
    /// Ends an agent and starts the next one in its terminal. Without `is_sure` only when nothing is lost by that.
    pub(super) fn hand_over(
        &self,
        caller: &Caller,
        id: &AgentId,
        next: Successor,
        is_sure: bool,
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
            if !is_sure {
                self.check_rest(id)?;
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

    /// Would ending it lose something?
    fn check_rest(&self, id: &AgentId) -> Result<(), Failure> {
        let agent = self.sessions.agents().get(id)?;
        let name = agent.kind.label();
        if !agent.is_alive() {
            return Err(blocked("it has ended, but its terminal still runs and would be ended"));
        }
        match agent.status.activity {
            Activity::Working => return Err(blocked(format!("{name} works, and its turn would be cut off"))),
            Activity::NeedsYou(_) => return Err(blocked(format!("{name} asks something, which would be lost"))),
            Activity::Unknown => return Err(blocked(format!("nobody can tell whether {name} is at work"))),
            Activity::Idle | Activity::Done(_) => {}
        }
        if agent.crew.alive() > 0 {
            return Err(blocked(format!("{name} has subagents at work, which would be ended")));
        }
        self.prompts.check(&self.sessions, id, Manner::Resting).map_err(|failure| blocked(failure.message))
    }

    /// The kind of the next one, and how it is started.
    fn succession(&self, agent: &Agent, next: Successor) -> Result<(AgentKind, Vec<String>), Failure> {
        let Successor { kind, model, more } = next;
        let (prompt, resume) = if kind == agent.kind {
            let conversation = agent.conversation.clone();
            let conversation = conversation
                .ok_or_else(|| Failure::new(FailureKind::Conflict, "it has not told which conversation it has"))?;
            (more, Some(conversation))
        } else {
            (Some(self.brief_of(agent, more.as_deref())?), None)
        };
        let options = LaunchOptions { prompt, model, resume, extra: self.programs.reporting(kind) };
        let command = kind.launch(&options);
        let command = command.ok_or_else(|| Failure::new(FailureKind::Invalid, "a model cannot begin with a dash"))?;
        Ok((kind, self.programs.in_shell(&command)))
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
