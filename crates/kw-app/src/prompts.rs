//! Types prompts into the terminals of agents.
//!
//! What is typed goes to whatever is in front, and Enter confirms whatever is selected. So a prompt is typed only while
//! the agent itself is in front and is not asking anything, and that is checked again before every Enter.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kw_core::agent::{Activity, Agent, may_be_asking};
use kw_core::id::{AgentId, SessionId};
use kw_core::session::{Draft, paste, pasted};

use crate::api::{Failure, FailureKind};
use crate::ports::TerminalError;
use crate::sessions::{Paste, Sessions, Target, TerminalInput, WorktreeCheck, terminal_failure};

/// Some agents take an Enter that comes together with the paste for a part of it.
const PASTE_PAUSE: Duration = Duration::from_millis(50);
const LOOK_AGAIN: Duration = Duration::from_millis(20);
/// How long a prompt waits for the one before it.
const PATIENCE: Duration = Duration::from_secs(30);

/// Where the text of a prompt is that was not submitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Text {
    NotTyped,
    /// The program has not read all of it, or its screen has not come to rest, for so long that nobody waits any more.
    Unread,
    Typed,
}

/// A prompt that was not submitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsent {
    pub failure: Failure,
    pub text: Text,
}

impl Unsent {
    /// Another one would only be in the way of its text.
    pub fn is_typed(&self) -> bool {
        self.text != Text::NotTyped
    }
}

impl From<Unsent> for Failure {
    fn from(unsent: Unsent) -> Self {
        let message = if unsent.is_typed() { "the text was typed but not submitted: " } else { "" };
        let failure = unsent.failure;
        Self { message: format!("{message}{}", failure.message), ..failure }
    }
}

#[derive(Default)]
pub struct Prompts {
    /// Terminals a prompt is being typed into.
    busy: Mutex<HashSet<SessionId>>,
}

/// Whom a prompt may be typed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manner {
    /// Only somebody who asks nothing.
    Careful,
    /// Also somebody who may be asking something.
    Unsure,
    /// Only somebody who rests, and on whose input line nothing is written.
    Resting,
    /// The same after a look at the screen: nothing new may be on it when Enter is pressed.
    Seen,
    /// Only somebody who works and takes prompts for later meanwhile, and on whose input line nothing is written.
    Working,
    /// A review note: like `Careful`, and on an input line where nothing is written.
    Review,
    /// A review note when the user explicitly says the agent may be asking something, still on an empty line.
    ReviewUnsure,
}

impl Manner {
    /// Must the input line be empty? Nobody asked for the prompt, so it must not get into what the user writes.
    fn needs_free_line(self) -> bool {
        matches!(self, Self::Resting | Self::Seen | Self::Working | Self::Review | Self::ReviewUnsure)
    }
}

/// The worktree a review note belongs to, and how the current folder of a live process is resolved to its owner.
pub type Where = WorktreeCheck;

fn target<'a>(id: &'a AgentId, front: u32, place: Option<Where>, manner: Manner) -> Target<'a> {
    Target {
        agent: id,
        front,
        worktree: place,
        checks_asking: !matches!(manner, Manner::Unsure | Manner::ReviewUnsure),
        needs_paste: matches!(manner, Manner::Review | Manner::ReviewUnsure),
    }
}

const UNWANTED: &str = "it is not wanted any more";
const TAKEN_BACK_TYPED: &str =
    "the notes were taken back after some of their text reached the terminal; look at its terminal";

struct Turn<'a> {
    prompts: &'a Prompts,
    session: SessionId,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.prompts.busy.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.session);
    }
}

/// The agent and its terminal, if a prompt would reach it now.
fn ready(
    sessions: &Arc<Sessions>,
    id: &AgentId,
    manner: Manner,
    place: Option<Where>,
) -> Result<(Agent, TerminalInput, u32), Failure> {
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
        _ if !matches!(manner, Manner::Unsure | Manner::ReviewUnsure) && may_be_asking(&agent) => {
            return Err(conflict("has not told what it is doing, so it may be asking something; look at its terminal")
                .retryable()
                .waiting_for_activity());
        }
        _ => {}
    }
    if sessions.input_unknown(&session) {
        return Err(conflict("has a partial paste on its input line; look at its terminal"));
    }
    if let Some(place) = place {
        let cwd = agents.live_cwd(&agent).ok_or_else(|| conflict("cannot tell where it works yet").retryable())?;
        match place.owner.owner(&cwd) {
            Some(workspace) if workspace == place.workspace => {}
            Some(_) => return Err(conflict("belongs to another worktree now")),
            None => return Err(conflict("belongs to no verifiable worktree now").retryable()),
        }
    }
    // What was looked at and what is typed into is the same run of the terminal, also if somebody restarts it now.
    let input = sessions.input(&session)?;
    let front = input.foreground();
    if !agents.is_in_front(&agent, front) {
        return Err(conflict("is not in front in its terminal; it may be suspended").retryable());
    }
    let front = front.ok_or_else(|| conflict("is not in front in its terminal; it may be suspended").retryable())?;
    Ok((agent, input, front))
}

/// Same, before anything is typed.
fn free(
    sessions: &Arc<Sessions>,
    id: &AgentId,
    manner: Manner,
    place: Option<Where>,
) -> Result<(Agent, TerminalInput, u32), Failure> {
    let (agent, input, front) = ready(sessions, id, manner, place)?;
    let rests = matches!(agent.status.activity, Activity::Idle | Activity::Background | Activity::Done(_));
    let is_wrong = match manner {
        Manner::Resting | Manner::Seen => !rests,
        Manner::Working => {
            agent.status.activity != Activity::Working || agent.status.is_turn_over() || !agent.kind.keeps_prompts()
        }
        Manner::Careful | Manner::Unsure | Manner::Review | Manner::ReviewUnsure => false,
    };
    if is_wrong || manner.needs_free_line() && sessions.has_draft(input.session()) {
        let state = if manner == Manner::Working { "does not work" } else { "is busy" };
        return Err(
            Failure::new(FailureKind::Conflict, format!("agent {id} {state}, or somebody is typing there")).retryable()
        );
    }
    Ok((agent, input, front))
}

impl Prompts {
    /// One prompt at a time in each terminal.
    fn turn(&self, session: &SessionId, stop: &dyn Fn() -> bool) -> Result<Turn<'_>, Failure> {
        let until = Instant::now() + PATIENCE;
        while !self.busy.lock().unwrap_or_else(PoisonError::into_inner).insert(session.clone()) {
            if stop() {
                return Err(Failure::new(FailureKind::Conflict, UNWANTED));
            }
            if Instant::now() >= until {
                return Err(Failure::new(FailureKind::Conflict, "another prompt is still being typed there"));
            }
            std::thread::sleep(LOOK_AGAIN);
        }
        Ok(Turn { prompts: self, session: session.clone() })
    }

    /// Would a prompt be typed now?
    pub fn check(&self, sessions: &Arc<Sessions>, id: &AgentId, manner: Manner) -> Result<(), Failure> {
        free(sessions, id, manner, None).map(drop)
    }

    /// Types a prompt and submits it.
    pub fn send(&self, sessions: &Arc<Sessions>, id: &AgentId, text: &str, manner: Manner) -> Result<(), Unsent> {
        self.send_while(sessions, id, text, manner, || Some(()))
    }

    /// Types a review note only into an agent whose live folder is still in its worktree and on an empty input line.
    pub fn send_review(
        &self,
        sessions: &Arc<Sessions>,
        id: &AgentId,
        text: &str,
        place: Option<Where>,
        unsure: bool,
    ) -> Result<(), Unsent> {
        let manner = if unsure { Manner::ReviewUnsure } else { Manner::Review };
        self.send_while_where(sessions, id, text, manner, place, || Some(()))
    }

    /// The same as `send_review`, stopping before any key when `stop` says so.
    pub fn send_review_when(
        &self,
        sessions: &Arc<Sessions>,
        id: &AgentId,
        text: &str,
        place: Option<Where>,
        unsure: bool,
        stop: impl Fn() -> bool,
    ) -> Result<(), Unsent> {
        let manner = if unsure { Manner::ReviewUnsure } else { Manner::Review };
        self.send_while_where_when(sessions, id, text, manner, place, || Some(()), &stop)
    }

    /// The same for one that the user may not want any more while it waits for its turn or is typed. What `wanted` gives
    /// is held while the text is typed and while Enter is pressed, so that nobody can say no between a look and what
    /// follows; without a worktree check it is released once the paste is queued while its writer answers.
    pub fn send_while<W>(
        &self,
        sessions: &Arc<Sessions>,
        id: &AgentId,
        text: &str,
        manner: Manner,
        wanted: impl Fn() -> Option<W>,
    ) -> Result<(), Unsent> {
        self.send_while_where(sessions, id, text, manner, None, wanted)
    }

    fn send_while_where<W>(
        &self,
        sessions: &Arc<Sessions>,
        id: &AgentId,
        text: &str,
        manner: Manner,
        place: Option<Where>,
        wanted: impl Fn() -> Option<W>,
    ) -> Result<(), Unsent> {
        self.send_while_where_when(sessions, id, text, manner, place, wanted, &|| false)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "sessions, agent, text, manner, worktree place, permit, and cancellation check"
    )]
    fn send_while_where_when<W>(
        &self,
        sessions: &Arc<Sessions>,
        id: &AgentId,
        text: &str,
        manner: Manner,
        place: Option<Where>,
        wanted: impl Fn() -> Option<W>,
        stop: &dyn Fn() -> bool,
    ) -> Result<(), Unsent> {
        let not_typed = |failure| Unsent { failure, text: Text::NotTyped };
        let taken_back = || Failure::new(FailureKind::Conflict, UNWANTED);
        let _turn = self
            .turn(free(sessions, id, manner, place.clone()).map_err(not_typed)?.1.session(), stop)
            .map_err(not_typed)?;
        if stop() {
            return Err(not_typed(taken_back()));
        }
        let bytes = paste(text);
        let mut own = Draft::default();
        own.type_in(&bytes);
        let Some(permit) = wanted() else { return Err(not_typed(taken_back())) };
        if stop() {
            return Err(not_typed(taken_back()));
        }
        // After `wanted`, which can take long: the agent may ask something since.
        let (_, input, front) = free(sessions, id, manner, place.clone()).map_err(not_typed)?;
        if matches!(manner, Manner::Review | Manner::ReviewUnsure) && !input.bracketed_paste().map_err(not_typed)? {
            return Err(not_typed(
                Failure::new(
                    FailureKind::Conflict,
                    format!("agent {id} does not take bracketed paste, so a review note cannot be sent safely"),
                )
                .retryable(),
            ));
        }
        if stop() {
            return Err(not_typed(taken_back()));
        }
        let untouched = input.typing_count() + 1;
        let mut permit = Some(permit);
        // A queue that is full means that the program does not read, so there is no waiting for it.
        if manner.needs_free_line() {
            let target = target(id, front, place.clone(), manner);
            let status = if place.is_none() {
                // A prompt without a worktree check lets the user say no while its paste waits for the program.
                let held = permit.take();
                input.paste_untouched_status_when(&target, untouched - 1, &bytes, move || drop(held), stop)
            } else {
                input.paste_untouched_status_when(&target, untouched - 1, &bytes, || {}, stop)
            };
            match status.map_err(not_typed)? {
                Paste::All => {}
                Paste::Rejected => {
                    return Err(not_typed(
                        Failure::new(FailureKind::Conflict, format!("agent {id} is busy, or somebody is typing there"))
                            .retryable(),
                    ));
                }
                Paste::Partial => {
                    return Err(Unsent {
                        failure: Failure::new(
                            FailureKind::Conflict,
                            format!("only part of the text may have reached agent {id}; look at its terminal"),
                        ),
                        text: Text::Typed,
                    });
                }
            }
        } else {
            input.write_whole(&bytes).map_err(not_typed)?;
        }
        // Not while the program takes it in: a "no" has to be heard meanwhile.
        drop(permit);
        sessions.wait(PASTE_PAUSE);
        let typed = |failure| Unsent { failure, text: Text::Typed };
        let conflict = |message: &str| typed(Failure::new(FailureKind::Conflict, message));
        // What somebody typed after the paste is not ours to submit. For one that rests the line was empty before, so
        // anything more on it is somebody else's, too.
        let is_ours = |line: &Draft| !manner.needs_free_line() || line.len() == own.len();
        // A list can open between a look at the screen and Enter, before the agent tells of it.
        let has_news = |shown: u64| manner == Manner::Seen && input.output_count() != shown;
        let until = Instant::now() + PATIENCE;
        let agent = loop {
            if stop() {
                return Err(conflict(TAKEN_BACK_TYPED));
            }
            let shown = input.output_count();
            let Some(permit) = wanted() else { return Err(conflict(UNWANTED)) };
            let (agent, now, front) = ready(sessions, id, manner, place.clone()).map_err(typed)?;
            if !now.is_same_run(&input) {
                return Err(conflict("the terminal was restarted"));
            }
            // Enter would begin a turn that nobody has asked for.
            if manner == Manner::Working && (agent.status.activity != Activity::Working || agent.status.is_turn_over())
            {
                return Err(conflict("the agent has finished meanwhile"));
            }
            if stop() {
                return Err(conflict(TAKEN_BACK_TYPED));
            }
            let target = target(id, front, place.clone(), manner);
            match input.submit_untouched(&target, untouched, |line| !has_news(shown) && is_ours(line)) {
                Ok(true) => break agent,
                Ok(false) if has_news(shown) && Instant::now() < until => drop(permit),
                Ok(false) if has_news(shown) => {
                    let failure = Failure::new(FailureKind::Conflict, "its screen does not come to rest");
                    return Err(Unsent { failure, text: Text::Unread });
                }
                Ok(false) => {
                    // It may have begun to ask something just now, or moved to another process.
                    ready(sessions, id, manner, place.clone()).map_err(typed)?;
                    return Err(conflict("somebody is typing there, too, or the agent is no longer in front"));
                }
                // It has not read all of the text yet. An Enter that waits behind it could not be taken back.
                Err(TerminalError::InputFull) if Instant::now() < until => drop(permit),
                Err(e @ TerminalError::InputFull) => {
                    return Err(Unsent { failure: terminal_failure(e), text: Text::Unread });
                }
                Err(e) => return Err(typed(terminal_failure(e))),
            }
            std::thread::sleep(LOOK_AGAIN);
        };
        // One that works puts the prompt in its queue and tells nothing about it.
        // A command such as `/model` tells nothing either, and may have opened a list whose first entry Enter would take.
        let may_be_lost = agent.status.activity != Activity::Working && !pasted(text).trim_start().starts_with('/');
        let Some(wait) = agent.kind.submits_again_after().filter(|_| may_be_lost) else { return Ok(()) };
        let is_silent = || sessions.agents().get(id).is_ok_and(|now| now.status == agent.status);
        let until = Instant::now() + wait;
        while is_silent() && Instant::now() < until {
            std::thread::sleep(LOOK_AGAIN);
        }
        let until = Instant::now() + PATIENCE;
        // On an empty input line another Enter does nothing.
        let shown = Cell::new(0);
        let look = || {
            shown.set(input.output_count());
            if stop() { None } else { wanted() }
        };
        while let Some(permit) = is_silent().then(look).flatten()
            && is_silent()
        {
            let Ok((_, now, front)) = ready(sessions, id, manner, place.clone()) else { break };
            if !now.is_same_run(&input) {
                break;
            }
            let target = target(id, front, place.clone(), manner);
            match input.submit_untouched(&target, untouched, |line| !has_news(shown.get()) && line.len() == Some(0)) {
                Ok(false) if has_news(shown.get()) && Instant::now() < until => drop(permit),
                // The program has not read since, so it has not lost the first one either.
                Err(TerminalError::InputFull) if Instant::now() < until => drop(permit),
                Ok(_) | Err(TerminalError::InputFull) => break,
                Err(e) => return Err(typed(terminal_failure(e))),
            }
            std::thread::sleep(LOOK_AGAIN);
        }
        Ok(())
    }
}
