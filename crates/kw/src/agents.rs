//! `kw agent`, `kw hooks` and `kw limits`.

use std::collections::HashMap;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use clap::{Subcommand, ValueEnum};
use kw_agents::{Hooks, LoginShell, Programs, Theirs};
use kw_app::api::{Accepted, FailureKind, NewAgent, Reply, Request, State, Successor};
use kw_app::ports::AgentPrograms;
use kw_core::agent::{Activity, Agent, AgentKind, HookState, HookWord, Need, Outcome};
use kw_core::comeback::Comeback;
use kw_core::project::Millis;
use kw_core::session::Session;
use kw_ipc::{Client, ClientError, Endpoint};

use crate::hook::{now, windows};
use crate::rewind::Keep;
use crate::{App, Result, TIMED_OUT, attach, caller, daemon, print, select, session_line};

/// Longer than startup files of a shell usually take.
const START_PATIENCE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub struct Kind(pub AgentKind);

impl ValueEnum for Kind {
    fn value_variants<'a>() -> &'a [Self] {
        const ALL: [Kind; AgentKind::ALL.len()] = {
            let mut all = [Kind(AgentKind::Claude); AgentKind::ALL.len()];
            let mut at = 0;
            while at < all.len() {
                all[at] = Kind(AgentKind::ALL[at]);
                at += 1;
            }
            all
        };
        &ALL
    }

    fn to_possible_value(&self) -> Option<clap::builder::PossibleValue> {
        let value = clap::builder::PossibleValue::new(self.0.id());
        // Scripts may still have the name that it had up to version 0.1.1.
        Some(if self.0 == AgentKind::Grok { value.alias("cursor") } else { value })
    }
}

#[derive(Subcommand)]
pub enum AgentCommand {
    /// Agents that run now or can be resumed, also ones you started yourself in another terminal.
    List,
    /// Who works for whom: runs, coordinators, workers, and subagents.
    Tree {
        /// Only what somebody in this project does.
        #[arg(long)]
        project: Option<String>,
    },
    /// Which agents are installed.
    Kinds,
    /// Start an agent in a new terminal, in the current folder or in a worktree.
    Start {
        kind: Kind,
        /// First prompt. `-` reads it from standard input.
        #[arg(allow_hyphen_values = true)]
        prompt: Option<String>,
        /// Id, branch, folder name or path of a worktree.
        #[arg(long)]
        worktree: Option<String>,
        #[arg(long, conflicts_with = "worktree")]
        dir: Option<PathBuf>,
        /// Name of the terminal.
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Id of a conversation to continue, as the agent calls it.
        #[arg(long)]
        resume: Option<String>,
    },
    /// Type a prompt and submit it. Reads standard input when no text is given.
    Send {
        /// Id of the agent or its terminal, name of the terminal, or the kind when only one runs.
        agent: String,
        #[arg(allow_hyphen_values = true)]
        text: Option<String>,
        /// Send also when nothing tells what the agent is doing. If it is asking something, Enter answers that.
        #[arg(long)]
        unsure: bool,
        /// It is a review of what the agent has changed. `kw score` counts what is changed after it.
        #[arg(long)]
        review: bool,
        /// Wait until the agent is done with it or needs you; background doubt is named in the result.
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// Wait until an agent is done or needs you. Exits with 75 when the time is up.
    Wait {
        agent: String,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// Continue the conversation of an ended agent in a new terminal.
    Resume { agent: String },
    /// Let another agent, or another model of the same one, go on in its terminal. It is told what was said so far.
    Replace {
        agent: String,
        by: Kind,
        /// What you want to add. `-` reads it from standard input.
        #[arg(allow_hyphen_values = true)]
        prompt: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Also when it works or asks something, which is lost then.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Clone, Copy, Subcommand)]
pub enum HooksCommand {
    /// Show where hooks are installed.
    Status { agent: Option<Kind> },
    /// Let agents you start yourself report to killerwhale, too. Adds entries to the settings of the agents.
    Install {
        /// Defaults to every installed agent.
        agent: Option<Kind>,
    },
    /// Take those entries out again.
    Remove { agent: Option<Kind> },
    /// Add none without being asked, and take out those that are there.
    Off,
}

pub fn ago(since: Millis) -> String {
    ago_of(now().saturating_sub(since))
}

fn ago_of(time: Millis) -> String {
    let seconds = time / 1000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

fn describe(agent: &Agent) -> &'static str {
    if !agent.is_alive() {
        return if agent.cut_off { "cut off" } else { "ended" };
    }
    match agent.status.activity {
        Activity::Unknown => "running",
        Activity::Idle => "idle",
        Activity::Background => "in background",
        Activity::Working => "working",
        Activity::NeedsYou(Need::Permission) => "needs permission",
        Activity::NeedsYou(Need::Question) => "has a question",
        Activity::Done(Outcome::Completed) if agent.status.might_have_background() => "done, background unknown",
        Activity::Done(Outcome::Completed) => "done",
        Activity::Done(Outcome::Interrupted) => "interrupted",
        Activity::Done(Outcome::Failed) => "failed",
    }
}

fn agent_line(agent: &Agent) -> String {
    let place = agent.session.as_ref().map_or_else(|| "another terminal".into(), ToString::to_string);
    let state = format!("{} {}", describe(agent), ago(agent.ended_at.unwrap_or(agent.status.since)));
    format!("{}  {:<8}  {state:<20}  {place}  {}", agent.id, agent.kind.id(), agent.cwd.display())
}

fn is_over(agent: &Agent) -> bool {
    !agent.is_alive() || matches!(agent.status.activity, Activity::NeedsYou(_) | Activity::Done(_))
}

pub fn piped(text: Option<String>) -> Result<Option<String>> {
    if text.as_deref() != Some("-") {
        return Ok(text);
    }
    let mut piped = String::new();
    std::io::stdin().read_to_string(&mut piped)?;
    Ok(Some(piped))
}

/// What to wait for.
enum Awaited {
    /// This agent, once its status is no longer the given one.
    Agent(kw_core::id::AgentId, Option<Millis>),
    /// The agent that is about to appear in this terminal.
    In(kw_core::id::SessionId),
}

impl Awaited {
    /// None while there is nothing to tell.
    fn check(&self, state: &State) -> Option<Result<Agent, String>> {
        let (agent, before) = match self {
            Self::Agent(id, before) => (state.agents.iter().find(|agent| agent.id == *id), *before),
            Self::In(session) => {
                let own = state.agents.iter().filter(|agent| agent.session.as_ref() == Some(session));
                (own.max_by_key(|agent| agent.started_at), None)
            }
        };
        match (agent, self) {
            (Some(agent), _) => {
                let is_new = !agent.is_alive() || before != Some(agent.status.since);
                (is_over(agent) && is_new).then(|| Ok(agent.clone()))
            }
            (None, Self::In(id)) if state.sessions.iter().any(|s| s.id == *id && s.is_running()) => None,
            (None, _) => Some(Err("the agent is gone".into())),
        }
    }
}

const ABOUT_HOOKS: &str = "\
killerwhale adds hooks to the settings of your installed agents, so that they can tell when they need you or are done.
Everything else in these files stays. `kw hooks status` shows them, and `kw hooks off` leaves them off.
";

impl App {
    /// Once, before agents get hooks by themselves. What the user has asked for matters more, so nothing fails here.
    pub fn tell_about_hooks(&mut self) {
        let is_untold = |state: State| state.adds_hooks && state.hook_word != HookWord::Told;
        if self.state().is_ok_and(is_untold) && write!(std::io::stderr(), "{ABOUT_HOOKS}").is_ok() {
            // It is said again the next time.
            let _ = self.ask(&Request::AnswerHooks { wanted: true });
        }
    }

    pub fn agent_named(&mut self, wanted: &str) -> Result<Agent> {
        self.ask(&Request::FindAgents)?;
        Ok(select::agent(&self.state()?, wanted)?.clone())
    }

    fn start_agent(&mut self, new: NewAgent) -> Result<Session> {
        match self.ask(&Request::StartAgent(new))? {
            Reply::Session(session) => Ok(session),
            other => Err(format!("unexpected answer: {other:?}").into()),
        }
    }

    /// Startup files of a shell may replace it, `exec tmux` for example. Then the agent and its prompt are lost.
    fn until_found(&mut self, session: &Session) -> Result<()> {
        let until = Instant::now() + START_PATIENCE;
        while Instant::now() < until {
            self.ask(&Request::FindAgents)?;
            let state = self.state()?;
            // Those before it in the same terminal are listed, too.
            let is_there =
                |agent: &Agent| agent.session.as_ref() == Some(&session.id) && agent.started_at >= session.started_at;
            let is_over = !state.sessions.iter().any(|s| s.id == session.id && s.is_running());
            if is_over || state.agents.iter().any(is_there) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        eprintln!(
            "warning: no agent has started in this terminal yet; a startup file of your shell may have replaced the \
             shell. Look at it with `kw terminal attach {}`",
            session.id
        );
        Ok(())
    }

    pub fn agent(mut self, command: AgentCommand) -> Result<ExitCode> {
        match command {
            AgentCommand::List => {
                self.ask(&Request::FindAgents)?;
                let agents = self.state()?.agents;
                self.show(&agents, || agents.iter().map(agent_line).collect::<Vec<_>>().join("\n"))?;
            }
            AgentCommand::Tree { project } => self.tree(project.as_deref())?,
            AgentCommand::Kinds => {
                let Reply::Installed(kinds) = self.ask(&Request::InstalledAgents)? else {
                    return Err("unexpected answer".into());
                };
                let line = |kind: &AgentKind| format!("{:<9} {}", kind.id(), kind.label());
                self.show(&kinds, || kinds.iter().map(line).collect::<Vec<_>>().join("\n"))?;
            }
            AgentCommand::Start { kind, prompt, worktree, dir, name, model, resume } => {
                let (dir, workspace) = self.place(worktree, dir)?;
                let prompt = piped(prompt)?;
                let size = attach::window_size();
                let new = NewAgent { kind: kind.0, dir, workspace, prompt, model, resume, name, size };
                let session = self.start_agent(new)?;
                self.until_found(&session)?;
                self.show(&session, || session_line(&session))?;
            }
            AgentCommand::Replace { agent, by, prompt, model, force } => {
                let agent = self.agent_named(&agent)?.id;
                let to = Successor { kind: by.0, model, more: piped(prompt)? };
                let accepted = if force { Accepted::Everything } else { Accepted::Nothing };
                let session = match self.ask(&Request::HandOver { agent, to, accepted }) {
                    Ok(Reply::Session(session)) => session,
                    Ok(other) => return Err(format!("unexpected answer: {other:?}").into()),
                    Err(e) => {
                        let refused = e.downcast_ref::<ClientError>();
                        let is_choice =
                            matches!(refused, Some(ClientError::Refused(f)) if f.kind == FailureKind::Blocked);
                        return Err(if is_choice { format!("{e}; --force does it all the same").into() } else { e });
                    }
                };
                self.until_found(&session)?;
                self.show(&session, || session_line(&session))?;
            }
            AgentCommand::Send { agent, text, unsure, review, wait, timeout } => {
                let agent = self.agent_named(&agent)?;
                let text = piped(text.or_else(|| Some("-".into())))?.unwrap_or_default();
                if text.trim().is_empty() {
                    return Err("nothing to send: the text is empty".into());
                }
                let request = if review {
                    let Some(workspace) = agent.workspace.clone() else {
                        return Err("the agent is in no worktree, so no review note can be sent".into());
                    };
                    Request::ReviewAgent { agent: agent.id.clone(), text, unsure, workspace: Some(workspace) }
                } else {
                    Request::PromptAgent { agent: agent.id.clone(), text, unsure, is_review: false }
                };
                self.ask(&request)?;
                if wait {
                    return self.await_agent(Awaited::Agent(agent.id, Some(agent.status.since)), timeout);
                }
                self.show(&agent.id, || "sent".into())?;
            }
            AgentCommand::Wait { agent: wanted, timeout } => {
                let awaited = match self.agent_named(&wanted) {
                    Ok(agent) => Awaited::Agent(agent.id, None),
                    // It takes a moment until an agent that was just started is found.
                    Err(e) => match self.session(&wanted) {
                        Ok(session) if session.is_running() => Awaited::In(session.id),
                        _ => return Err(e),
                    },
                };
                return self.await_agent(awaited, timeout);
            }
            AgentCommand::Resume { agent } => {
                let agent = self.agent_named(&agent)?;
                if agent.is_alive() {
                    return Err("it is still running".into());
                }
                let resume = Some(agent.conversation.ok_or("it did not tell which conversation it had")?);
                let (kind, dir, size) = (agent.kind, Some(agent.cwd), attach::window_size());
                let new = NewAgent { kind, dir, workspace: None, prompt: None, model: None, resume, name: None, size };
                let session = self.start_agent(new)?;
                self.until_found(&session)?;
                self.show(&session, || session_line(&session))?;
            }
        }
        Ok(ExitCode::SUCCESS)
    }

    fn await_agent(self, awaited: Awaited, timeout: u64) -> Result<ExitCode> {
        let Self { client, json } = self;
        let (sender, found) = std::sync::mpsc::channel();
        let mut states = client.subscribe()?;
        std::thread::spawn(move || {
            let result = loop {
                match states.recv() {
                    Ok(state) => {
                        if let Some(result) = awaited.check(&state) {
                            break result;
                        }
                    }
                    Err(e) => break Err(e.to_string()),
                }
            };
            // Nobody listens any more once the time is up.
            let _ = sender.send(result);
        });
        match found.recv_timeout(Duration::from_secs(timeout)) {
            Ok(agent) => {
                let agent = agent?;
                crate::show(json, &agent, || agent_line(&agent))?;
                Ok(ExitCode::SUCCESS)
            }
            Err(RecvTimeoutError::Timeout) => {
                eprintln!("not done after {timeout} seconds");
                Ok(ExitCode::from(TIMED_OUT))
            }
            Err(RecvTimeoutError::Disconnected) => Err("the connection was lost".into()),
        }
    }

    pub fn limits(&mut self, refresh: bool, resume: Option<Keep>) -> Result<()> {
        if let Some(resume) = resume {
            return self.perform(&Request::TurnComebacks { is_on: matches!(resume, Keep::On) });
        }
        if refresh {
            self.ask(&Request::RefreshLimits)?;
        }
        let state = self.state()?;
        let (limits, untold, comebacks) = (state.limits, state.untold_limits, state.comebacks);
        let unasked = state.unasked_comebacks;
        let value = serde_json::json!({"limits": limits, "untold": untold, "comebacks": comebacks, "unasked": unasked});
        self.show(&value, || {
            if limits.is_empty() && untold.is_empty() && comebacks.is_empty() && unasked.is_empty() {
                return "nothing known yet; agents tell while they work, or try --refresh".into();
            }
            let line = |l: &kw_core::limits::Limits| {
                let plan = l.plan.as_ref().map(|plan| format!(" ({plan})")).unwrap_or_default();
                format!("{}{plan}  {}  {} ago", l.kind.label(), windows(l), ago(l.updated))
            };
            let why = |u: &kw_core::limits::Untold| format!("{}  not asked anew: {}", u.kind.label(), u.why);
            let comeback = |comeback: &Comeback| match &comeback.trouble {
                Some(why) => format!("{}  should go on, but {why}", comeback.agent),
                None => format!("{}  goes on in {}", comeback.agent, ago_of(comeback.at.saturating_sub(now()))),
            };
            let waits = |one: &Comeback| match one.at.saturating_sub(now()) {
                0 => format!("{}  was stopped by a limit that is over", one.agent),
                left => format!("{}  was stopped by a limit that ends in {}", one.agent, ago_of(left)),
            };
            let hint =
                "`kw limits --resume on` lets agents go on by themselves then, which uses your plan; `off` does not";
            let hint = (!unasked.is_empty()).then(|| hint.to_owned());
            let lines = limits.iter().map(line).chain(untold.iter().map(why)).chain(comebacks.iter().map(comeback));
            let lines = lines.chain(unasked.iter().map(waits)).chain(hint);
            lines.collect::<Vec<_>>().join("\n")
        })
    }
}

fn leave_hooks_off(data: &Path) -> Result<()> {
    let endpoint = Endpoint::new(data);
    let mut client = match Client::connect(&endpoint, caller()) {
        Err(ClientError::NotRunning) => daemon::start(&endpoint, &caller())?,
        other => other?,
    };
    client.request(&Request::AnswerHooks { wanted: false })?;
    print(
        "no agent gets hooks by itself any more, and those that were added are gone; the ones you installed yourself stay",
    );
    Ok(())
}

/// Runs without the daemon where it can: the settings belong to the user who types this.
pub fn hooks(command: HooksCommand, data: &Path, json: bool) -> Result<()> {
    let home = std::env::home_dir().ok_or("cannot find the home folder")?;
    // By one name, however it was started.
    let cli = std::env::current_exe().and_then(|own| own.canonicalize().or(Ok(own)))?;
    let hooks = Hooks::of(|name| std::env::var_os(name), &home, &cli, data);
    let (wanted, change) = match command {
        HooksCommand::Status { agent } => (agent, None),
        HooksCommand::Install { agent } => (agent, Some(true)),
        HooksCommand::Remove { agent } => (agent, Some(false)),
        HooksCommand::Off => return leave_hooks_off(data),
    };
    let kinds = match wanted {
        Some(Kind(kind)) => vec![kind],
        None if change == Some(true) => {
            Programs { cli, home: data.to_path_buf(), shell: LoginShell::of_user(), theirs: Theirs::default() }
                .installed()
        }
        None => Hooks::SUPPORTED.to_vec(),
    };
    let mut lines = Vec::new();
    let mut states = HashMap::new();
    let mut failed = false;
    for kind in kinds {
        let result = change.map_or(Ok(()), |installed| hooks.set(kind, installed).map(drop));
        let line = match result.and_then(|()| Ok((hooks.state(kind)?, hooks.file(kind)))) {
            Ok((state, file)) => {
                let text = match state {
                    HookState::Installed => "installed",
                    HookState::Outdated => "outdated; install again",
                    HookState::Missing => "not installed",
                };
                states.insert(kind.id(), text.to_owned());
                let trust = kind == AgentKind::Codex && change == Some(true);
                let hint =
                    if trust { "\n          Codex runs them once you trust them: type /hooks in Codex" } else { "" };
                format!("{:<8}  {text}  {}{hint}", kind.id(), file.display())
            }
            Err(e) => {
                failed = true;
                states.insert(kind.id(), e.to_string());
                format!("{:<8}  {e}", kind.id())
            }
        };
        lines.push(line);
    }
    crate::show(json, &states, || lines.join("\n"))?;
    if failed { Err("not every agent could be handled".into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_name_of_an_earlier_version_when_reading_the_kind_of_an_agent_then_it_is_grok() {
        // Given
        let name = "cursor";

        // When
        let kind = Kind::from_str(name, false).unwrap();

        // Then
        assert_eq!(kind.0, AgentKind::Grok);
    }
}
