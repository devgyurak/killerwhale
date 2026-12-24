//! Types prompts into the terminals of agents.
//!
//! What is typed goes to whatever is in front, and Enter confirms whatever is selected. So a prompt is typed only while
//! the agent itself is in front and is not asking anything, and that is checked again before every Enter.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kw_core::agent::{Activity, Agent, Source, title_shows_questions, title_shows_rest};
use kw_core::id::{AgentId, SessionId};
use kw_core::session::{paste, pasted};

use crate::api::{Failure, FailureKind};
use crate::sessions::{Sessions, TerminalInput};

/// Some agents take an Enter that comes together with the paste for a part of it.
const PASTE_PAUSE: Duration = Duration::from_millis(50);
const LOOK_AGAIN: Duration = Duration::from_millis(20);
/// How long a prompt waits for the one before it.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Prompts {
    /// Terminals a prompt is being typed into.
    busy: Mutex<HashSet<SessionId>>,
}

struct Turn<'a> {
    prompts: &'a Prompts,
    session: SessionId,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.prompts.busy.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.session);
    }
}

/// Can it be asking something without us knowing?
fn may_be_asking(agent: &Agent) -> bool {
    match agent.status.source {
        Source::Hook => agent.status.activity == Activity::Unknown,
        // Anything that is printed in the terminal can contain such a report.
        Source::Program | Source::Process => true,
        // Hooks are silent during a long tool call. A question would have ended the spinner, and they would have told.
        Source::Title
            if agent.status.hooked && agent.status.activity == Activity::Working && title_shows_rest(agent.kind) =>
        {
            false
        }
        Source::Title => !title_shows_questions(agent.kind),
    }
}

/// The agent and its terminal, if a prompt would reach it now. `unsure` accepts one that may be asking something.
fn ready(sessions: &Arc<Sessions>, id: &AgentId, unsure: bool) -> Result<(Agent, TerminalInput), Failure> {
    let agents = sessions.agents();
    let agent = agents.get(id)?;
    let conflict = |message: &str| Failure::new(FailureKind::Conflict, format!("agent {id} {message}"));
    if !agent.is_alive() {
        return Err(conflict("has ended"));
    }
    let session = agent.session.clone().ok_or_else(|| conflict("runs in another terminal application"))?;
    match agent.status.activity {
        // Enter would answer the question, and may allow something nobody has read.
        Activity::NeedsYou(_) => return Err(conflict("is waiting for an answer in its terminal")),
        _ if !unsure && may_be_asking(&agent) => {
            return Err(conflict("has not told what it is doing, so it may be asking something; look at its terminal"));
        }
        _ => {}
    }
    // What was looked at and what is typed into is the same run of the terminal, also if somebody restarts it now.
    let input = sessions.input(&session)?;
    if !agents.is_in_front(&agent, input.foreground()) {
        return Err(conflict("is not in front in its terminal; it may be suspended"));
    }
    Ok((agent, input))
}

impl Prompts {
    /// One prompt at a time in each terminal.
    fn turn(&self, session: &SessionId) -> Result<Turn<'_>, Failure> {
        let until = Instant::now() + PATIENCE;
        while !self.busy.lock().unwrap_or_else(PoisonError::into_inner).insert(session.clone()) {
            if Instant::now() >= until {
                return Err(Failure::new(FailureKind::Conflict, "another prompt is still being typed there"));
            }
            std::thread::sleep(LOOK_AGAIN);
        }
        Ok(Turn { prompts: self, session: session.clone() })
    }

    /// Types a prompt and submits it. An error tells whether the text is already in the terminal.
    pub fn send(&self, sessions: &Arc<Sessions>, id: &AgentId, text: &str, unsure: bool) -> Result<(), Failure> {
        let _turn = self.turn(ready(sessions, id, unsure)?.1.session())?;
        let (_, input) = ready(sessions, id, unsure)?;
        let untouched = input.typing_count() + 1;
        // A queue that is full means that the program does not read, so there is no waiting for it.
        input.write_whole(&paste(text))?;
        sessions.wait(PASTE_PAUSE);
        let unsent = |failure: Failure| Failure {
            message: format!("the text was typed but not submitted: {}", failure.message),
            ..failure
        };
        let (agent, now) = ready(sessions, id, unsure).map_err(unsent)?;
        if !now.is_same_run(&input) {
            return Err(unsent(Failure::new(FailureKind::Conflict, "the terminal was restarted")));
        }
        // What somebody typed after the paste is not ours to submit.
        if !input.submit_untouched(untouched).map_err(unsent)? {
            return Err(unsent(Failure::new(FailureKind::Conflict, "somebody typed something there")));
        }
        // One that works puts the prompt in its queue and tells nothing about it.
        // A command such as `/model` tells nothing either, and may have opened a list whose first entry Enter would take.
        let may_be_lost = agent.status.activity != Activity::Working && !pasted(text).trim_start().starts_with('/');
        let Some(wait) = agent.kind.submits_again_after().filter(|_| may_be_lost) else { return Ok(()) };
        let is_silent = || sessions.agents().get(id).is_ok_and(|now| now.status == agent.status);
        let until = Instant::now() + wait;
        while is_silent() && Instant::now() < until {
            std::thread::sleep(LOOK_AGAIN);
        }
        // On an empty input line another Enter does nothing.
        if is_silent() && ready(sessions, id, unsure).is_ok_and(|(_, now)| now.is_same_run(&input)) {
            input.submit_untouched(untouched)?;
        }
        Ok(())
    }
}
