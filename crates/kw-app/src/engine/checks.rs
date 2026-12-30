//! Runs the checks of worktrees, one after the other.

use std::time::{Duration, Instant};

use kw_core::agent::{Activity, Agent, Outcome};
use kw_core::evidence::{Card, CheckPlan, Doubt, Ending, Evidence, Swap};
use kw_core::id::{ProjectId, SessionId, WorkspaceId};
use kw_core::orchestration::Address;
use kw_core::project::{Millis, ProjectKind, Workspace};
use kw_core::session::{GridSize, Session, SessionState};

use super::Engine;
use crate::api::{Caller, Failure, FailureKind};
use crate::checks::{Job, mark_of, swap};
use crate::sessions::NewTerminal;

const LOOK: Duration = Duration::from_millis(100);
/// How long a command that was stopped may take to end.
const END: Duration = Duration::from_secs(10);
const NAME: &str = "Check";
/// Says what comes, and runs the rest in a folder. Everything is an argument, so nothing in it is read as shell syntax.
const THERE: &str = r#"printf '\n%s\n' "$1"; cd "$2" && shift 2 && exec "$@""#;

fn refused(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Conflict, message)
}

impl Engine {
    /// Only the user decides what is run without being asked again. This keeps an agent from doing it by itself, and is no
    /// wall: what runs in the account of the user can do whatever they can.
    pub(super) fn check_user(&self, caller: &Caller, what: &str) -> Result<(), Failure> {
        // One that has just started is not known yet.
        self.find_agents();
        match self.speaker(caller) {
            Address::User => Ok(()),
            _ => Err(refused(format!("only the user can {what}"))),
        }
    }

    pub(super) fn set_check(&self, caller: &Caller, plan: CheckPlan) -> Result<(), Failure> {
        self.check_user(caller, "change how a project is checked")?;
        let view = self.view();
        let project = view.projects.iter().find(|project| project.id == plan.project);
        let project = project.ok_or_else(|| Failure::new(FailureKind::NotFound, "no such project"))?;
        if project.kind != ProjectKind::Git {
            let message = format!("{} is a folder without source control", project.name);
            return Err(Failure::new(FailureKind::Invalid, message));
        }
        self.checks.set(plan)?;
        self.changes.announce();
        Ok(())
    }

    pub(super) fn unset_check(&self, caller: &Caller, project: &ProjectId) -> Result<(), Failure> {
        self.check_user(caller, "change how a project is checked")?;
        self.checks.unset(project)?;
        self.changes.announce();
        Ok(())
    }

    fn plan_of(&self, workspace: &Workspace) -> Result<CheckPlan, Failure> {
        let plan = self.checks.plan(&workspace.project);
        plan.ok_or_else(|| refused("nobody has set how this project is checked; the user can with `kw check set`"))
    }

    /// `swaps` is None for what the user has chosen for the project.
    pub(super) fn ask_check(&self, id: &WorkspaceId, swaps: Option<bool>) -> Result<Card, Failure> {
        let workspace = self.workspace(id)?;
        let plan = self.plan_of(&workspace)?;
        self.checks.ask(Job { workspace: id.clone(), swaps: swaps.unwrap_or(plan.swaps), is_automatic: false });
        self.changes.announce();
        Ok(self.checks.card(id))
    }

    pub(super) fn show_check(&self, id: &WorkspaceId) -> Result<Card, Failure> {
        let workspace = self.workspace(id)?;
        if self.checks.look(id, &workspace.path) {
            self.changes.announce();
        }
        Ok(self.checks.card(id))
    }

    /// Runs the next check to its end. False when none waits.
    pub fn work_on_checks(&self) -> bool {
        let Some(job) = self.checks.begin() else { return false };
        self.changes.announce();
        let result = self.run_check(&job);
        self.checks.end(&job.workspace, result);
        // Before the agent does more. When its turn is not noted yet, it is looked at again.
        self.note_checks();
        self.changes.announce();
        true
    }

    fn run_check(&self, job: &Job) -> Result<(), Failure> {
        let workspace = self.workspace(&job.workspace)?;
        let plan = self.plan_of(&workspace)?;
        let bench = self.checks.bench(&workspace.path)?;
        let before = bench.take(&workspace.path)?;
        let base = self.project_base(&workspace)?;
        if job.is_automatic {
            let known = self.checks.card(&workspace.id).evidence;
            let is_known = known.is_some_and(|known| known.mark.tree == before.tree && known.command == plan.command);
            if is_known || (before.commit == before.head && bench.is_in(&before.head, &base)?) {
                return Ok(());
            }
        }
        let limit = Duration::from_secs(u64::from(plan.minutes) * 60);
        let began = self.sessions.agents().now();
        let session = self.start_check(&workspace, &plan)?;
        self.checks.runs_in(session.clone());
        let ending = self.await_end(&session, limit);
        let took = self.sessions.agents().now().saturating_sub(began);
        if self.sessions.is_shut() {
            // The daemon has cut it off, and what was known before is worth more.
            return Ok(());
        }
        let after = bench.take(&workspace.path)?;
        let mut evidence = Evidence {
            workspace: workspace.id.clone(),
            session: Some(session.clone()),
            command: plan.command.clone(),
            mark: mark_of(&before),
            was_disturbed: after.tree != before.tree,
            ending,
            began,
            took,
            swap: None,
            tests: Vec::new(),
            more_tests: 0,
        };
        self.checks.keep(evidence.clone())?;
        if !job.swaps || ending != Ending::Passed || evidence.was_disturbed {
            return Ok(());
        }
        self.checks.swapping();
        let set = (plan.command.clone(), plan.setup.clone());
        self.changes.announce();
        let swapped = swap(&*bench, &base, &before, &plan, &mut |title, copy, line| {
            if self.checks.plan(&workspace.project).is_none_or(|now| (now.command, now.setup) != set) {
                return Err(refused("the command was changed meanwhile"));
            }
            let place = copy.path().to_string_lossy().into_owned();
            let step = ["/bin/sh", "-c", THERE, "sh", title, &place].map(str::to_owned);
            let step = step.into_iter().chain(self.programs.line(line)).collect();
            let path = workspace.path.as_path().to_path_buf();
            self.sessions.restart(&session, path, Some(&workspace), None, Some(step))?;
            Ok(self.await_end(&session, limit))
        });
        if self.sessions.is_shut() {
            return Ok(());
        }
        let unclear = |failure: Failure| (Swap::Unclear(Doubt::Failed(failure.message)), Vec::new());
        let (swap, tests) = swapped.unwrap_or_else(unclear);
        evidence.add_swap(swap, tests);
        self.checks.add_swap(evidence)
    }

    /// The branch everything is merged into, for this project.
    fn project_base(&self, workspace: &Workspace) -> Result<String, Failure> {
        let view = self.view();
        let project = view.projects.iter().find(|project| project.id == workspace.project);
        let project = project.ok_or_else(|| Failure::new(FailureKind::NotFound, "its project is gone"))?;
        self.base_of(workspace, project)
    }

    /// In the terminal of the last check when that is still there, so that there is one for each worktree.
    fn start_check(&self, workspace: &Workspace, plan: &CheckPlan) -> Result<SessionId, Failure> {
        let path = workspace.path.as_path().to_path_buf();
        let line = self.programs.line(&plan.command);
        let mut own = self.sessions.all().into_iter().filter(|session| !session.is_running());
        // The daemon may have ended before there was a card about it.
        let is_same = |session: &Session| {
            let name = session.name.as_deref();
            session.workspace.as_ref() == Some(&workspace.id) && name == Some(NAME) && session.command == line
        };
        if let Some(same) = own.find(is_same) {
            return Ok(self.sessions.restart(&same.id, path, Some(workspace), None, None)?.id);
        }
        if let Some((id, _)) = self.checks.session(&workspace.id) {
            let is_ours = |session: &Session| session.id == id && session.name.as_deref() == Some(NAME);
            if self.sessions.all().iter().any(is_ours) {
                // It is about another command. One that somebody has given a name or started again stays.
                let _ = self.sessions.close_terminal(&id, false);
            }
        }
        let new = NewTerminal {
            id: None,
            workspace: Some(workspace),
            dir: path,
            command: line,
            first: None,
            name: Some(NAME.into()),
            size: GridSize::DEFAULT,
        };
        Ok(self.sessions.create(new)?.id)
    }

    fn await_end(&self, session: &SessionId, limit: Duration) -> Ending {
        let has_ended = |until: Instant| {
            loop {
                match self.sessions.get(session).map(|session| session.state) {
                    Ok(SessionState::Running) if Instant::now() < until => std::thread::sleep(LOOK),
                    Ok(SessionState::Running) => return None,
                    Ok(SessionState::Exited { code, .. }) => return Some(Ending::of(code)),
                    // Somebody has closed it.
                    Ok(SessionState::Interrupted) | Err(_) => return Some(Ending::CutOff),
                }
            }
        };
        if let Some(ending) = has_ended(Instant::now() + limit) {
            return ending;
        }
        // It may have ended just now.
        let _ = self.sessions.stop(session);
        has_ended(Instant::now() + END);
        Ending::TimedOut
    }

    /// Notices when files are not the ones any more that were checked, and when an agent has finished. `since` is when
    /// the daemon has started: what was finished before that was not asked for.
    pub fn follow_checks(&self, since: Millis) {
        let view = self.view();
        let known = view.workspaces.iter().map(|w| w.id.clone()).collect();
        if self.checks.forget_others(&known, &view.projects.iter().map(|project| project.id.clone()).collect()) {
            self.changes.announce();
        }
        for plan in self.checks.plans().iter().filter(|plan| plan.is_automatic) {
            for workspace in view.workspaces.iter().filter(|w| w.project == plan.project && w.present) {
                if self.has_finished(&workspace.id, since) {
                    let (workspace, swaps) = (workspace.id.clone(), plan.swaps);
                    self.checks.ask(Job { workspace, swaps, is_automatic: true });
                }
            }
        }
        if self.changes.is_watched() {
            let there = view.workspaces.iter().filter(|w| w.present).map(|w| w.id.clone()).collect();
            let next = self.checks.next_look(&there, Instant::now());
            let next = next.and_then(|id| view.workspaces.iter().find(|w| w.id == id));
            if next.is_some_and(|workspace| self.checks.look(&workspace.id, &workspace.path)) {
                self.changes.announce();
            }
        }
    }

    /// Has an agent come to an end in a worktree since the last time, with nobody at work there now?
    fn has_finished(&self, workspace: &WorkspaceId, since: Millis) -> bool {
        let agents = self.sessions.agents().all();
        // An agent that is a part of a check would ask for the next one.
        let is_in_check = |agent: &&Agent| agent.session.as_ref().is_some_and(|id| self.checks.is_own(id));
        let own = || agents.iter().filter(|a| a.workspace.as_ref() == Some(workspace)).filter(|a| !is_in_check(a));
        let mut alive = own().filter(|agent| agent.is_alive());
        let is_busy = alive.any(|agent| {
            matches!(agent.status.activity, Activity::Working | Activity::Background | Activity::NeedsYou(_))
                || agent.status.might_have_background()
        });
        // Some end as soon as they have finished.
        let finished = own().filter(|agent| agent.status.activity == Activity::Done(Outcome::Completed));
        let finished = finished.map(|agent| agent.status.since).max();
        !is_busy && finished.is_some_and(|at| self.checks.is_news(workspace, at, since))
    }
}
