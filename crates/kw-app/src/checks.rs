//! Checks of worktrees that the daemon runs itself, so that nobody has to believe what an agent says.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kw_core::evidence::{Card, Changed, CheckPlan, Ending, Evidence, Mark, Stage, Standing, Swap, Trial, swapped};
use kw_core::id::{ProjectId, SessionId, WorkspaceId};
use kw_core::path::{CanonicalPath, FileName, one_line};
use kw_core::project::Millis;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::api::{Failure, FailureKind};
use crate::pace::Pace;
use crate::ports::{Change, GitError, Rehearsal, Rehearsals, Store, Taken, WorkCopy};

const PLAN: &str = "check";
const EVIDENCE: &str = "evidence";
/// Between two looks whether the files of a worktree are still the ones that were checked.
const PAUSE: Duration = Duration::from_secs(5);

/// A worktree that waits for its check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub workspace: WorkspaceId,
    pub swaps: bool,
    /// Nobody has asked for it, so it is left out when it would tell nothing new.
    pub is_automatic: bool,
}

struct Inner {
    plans: BTreeMap<ProjectId, CheckPlan>,
    evidence: BTreeMap<WorkspaceId, Evidence>,
    /// As of the last look.
    standing: HashMap<WorkspaceId, Standing>,
    waiting: VecDeque<Job>,
    running: Option<(WorkspaceId, Stage)>,
    /// Terminals that checks have run in. Agents in them were started by a check.
    sessions: HashSet<SessionId>,
    /// Up to which time the ends of agents have been taken into account.
    considered: HashMap<WorkspaceId, Millis>,
    /// Why the last check of a worktree did not run.
    trouble: BTreeMap<WorkspaceId, String>,
    pace: Pace<WorkspaceId>,
}

pub struct Checks {
    git: Arc<dyn Rehearsals>,
    store: Arc<dyn Store>,
    inner: Mutex<Inner>,
}

pub(crate) fn mark_of(taken: &Taken) -> Mark {
    Mark { head: taken.head.clone(), tree: taken.tree.clone() }
}

fn unsaved(e: impl ToString) -> Failure {
    Failure::new(FailureKind::Unavailable, format!("cannot save what is known about checks: {}", e.to_string()))
}

fn put(kind: &'static str, id: &impl ToString, value: &impl Serialize) -> Result<Change, Failure> {
    Ok(Change::Put { kind, id: id.to_string(), json: serde_json::to_string(value).map_err(unsaved)? })
}

/// What cannot be read any more is as if it had never been there: a check is easy to repeat.
fn stored<T: DeserializeOwned>(store: &dyn Store, kind: &str) -> Vec<T> {
    let all = store.load(kind).unwrap_or_default();
    all.iter().filter_map(|(_, json)| serde_json::from_str(json).ok()).collect()
}

impl Checks {
    pub fn open(git: Arc<dyn Rehearsals>, store: Arc<dyn Store>) -> Self {
        let plans = stored::<CheckPlan>(&*store, PLAN).into_iter().map(|plan| (plan.project.clone(), plan));
        let evidence = stored::<Evidence>(&*store, EVIDENCE).into_iter().map(|one| (one.workspace.clone(), one));
        let inner = Inner {
            plans: plans.collect(),
            evidence: evidence.collect(),
            standing: HashMap::new(),
            waiting: VecDeque::new(),
            running: None,
            sessions: HashSet::new(),
            considered: HashMap::new(),
            trouble: BTreeMap::new(),
            pace: Pace::new(PAUSE),
        };
        Self { git, store, inner: Mutex::new(inner) }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn plans(&self) -> Vec<CheckPlan> {
        self.inner().plans.values().cloned().collect()
    }

    pub fn plan(&self, project: &ProjectId) -> Option<CheckPlan> {
        self.inner().plans.get(project).cloned()
    }

    pub fn set(&self, plan: CheckPlan) -> Result<(), Failure> {
        let plan = plan.checked().map_err(|e| Failure::new(FailureKind::Invalid, e.to_string()))?;
        let mut inner = self.inner();
        self.store.commit(&[put(PLAN, &plan.project, &plan)?]).map_err(unsaved)?;
        inner.plans.insert(plan.project.clone(), plan);
        Ok(())
    }

    /// What was shown stays: it was true for the files of that time.
    pub fn unset(&self, project: &ProjectId) -> Result<(), Failure> {
        let mut inner = self.inner();
        self.store.commit(&[Change::Delete { kind: PLAN, id: project.to_string() }]).map_err(unsaved)?;
        inner.plans.remove(project);
        Ok(())
    }

    pub fn cards(&self) -> Vec<Card> {
        let inner = self.inner();
        let of_stage = inner.waiting.iter().map(|job| &job.workspace).chain(inner.running.iter().map(|(id, _)| id));
        let all: BTreeSet<_> = inner.evidence.keys().chain(inner.trouble.keys()).chain(of_stage).collect();
        all.into_iter().map(|id| inner.card(id)).collect()
    }

    pub fn finished(&self) -> Vec<Evidence> {
        self.inner().evidence.values().cloned().collect()
    }

    pub fn card(&self, workspace: &WorkspaceId) -> Card {
        self.inner().card(workspace)
    }

    /// Puts it at the end of the line. One that waits already takes over what this one wants, too.
    pub fn ask(&self, job: Job) {
        let mut inner = self.inner();
        match inner.waiting.iter_mut().find(|waiting| waiting.workspace == job.workspace) {
            Some(waiting) => {
                waiting.swaps |= job.swaps;
                waiting.is_automatic &= job.is_automatic;
            }
            None => inner.waiting.push_back(job),
        }
    }

    /// Whether agents that have finished at `finished` are news. The first time it is, unless that was before `since`.
    pub fn is_news(&self, workspace: &WorkspaceId, finished: Millis, since: Millis) -> bool {
        let mut inner = self.inner();
        let known = inner.considered.entry(workspace.clone()).or_insert(since);
        let is_new = finished > *known;
        *known = finished.max(*known);
        is_new
    }

    /// The next one, whose turn begins with this.
    pub fn begin(&self) -> Option<Job> {
        let mut inner = self.inner();
        let job = inner.waiting.pop_front()?;
        inner.running = Some((job.workspace.clone(), Stage::Checking));
        inner.trouble.remove(&job.workspace);
        Some(job)
    }

    /// The files of each worktree that have passed the check of a project as it is set now. None without one.
    pub fn passed(&self, project: &ProjectId) -> Option<HashMap<WorkspaceId, String>> {
        let inner = self.inner();
        let plan = inner.plans.get(project)?;
        let passed = inner.evidence.values().filter(|evidence| {
            evidence.ending == Ending::Passed && !evidence.was_disturbed && evidence.command == plan.command
        });
        Some(passed.map(|evidence| (evidence.workspace.clone(), evidence.mark.tree.clone())).collect())
    }

    pub fn swapping(&self) {
        if let Some((_, stage)) = &mut self.inner().running {
            *stage = Stage::Swapping;
        }
    }

    pub fn end(&self, workspace: &WorkspaceId, result: Result<(), Failure>) {
        let mut inner = self.inner();
        inner.running = None;
        if let Err(failure) = result {
            inner.trouble.insert(workspace.clone(), one_line(&failure.message));
        }
    }

    /// Where an earlier check of a worktree has run.
    pub fn session(&self, workspace: &WorkspaceId) -> Option<(SessionId, String)> {
        let inner = self.inner();
        let evidence = inner.evidence.get(workspace)?;
        Some((evidence.session.clone()?, evidence.command.clone()))
    }

    pub fn runs_in(&self, session: SessionId) {
        self.inner().sessions.insert(session);
    }

    pub fn is_own(&self, session: &SessionId) -> bool {
        let inner = self.inner();
        inner.sessions.contains(session) || inner.evidence.values().any(|one| one.session.as_ref() == Some(session))
    }

    /// Adds what the swap has shown. How the card stands is another matter: files may have changed meanwhile.
    pub fn add_swap(&self, evidence: Evidence) -> Result<(), Failure> {
        let mut inner = self.inner();
        let change = put(EVIDENCE, &evidence.workspace, &evidence);
        inner.evidence.insert(evidence.workspace.clone(), evidence);
        self.store.commit(&[change?]).map_err(unsaved)
    }

    pub fn keep(&self, evidence: Evidence) -> Result<(), Failure> {
        let mut inner = self.inner();
        let standing = if evidence.was_disturbed { Standing::Stale } else { Standing::Fresh };
        inner.standing.insert(evidence.workspace.clone(), standing);
        let change = put(EVIDENCE, &evidence.workspace, &evidence);
        inner.evidence.insert(evidence.workspace.clone(), evidence);
        self.store.commit(&[change?]).map_err(unsaved)
    }

    /// Drops what belongs to worktrees and projects that are gone. True when something was shown.
    pub fn forget_others(&self, workspaces: &HashSet<WorkspaceId>, projects: &HashSet<ProjectId>) -> bool {
        let mut inner = self.inner();
        let gone: Vec<_> = inner.evidence.keys().filter(|id| !workspaces.contains(*id)).cloned().collect();
        let plans: Vec<_> = inner.plans.keys().filter(|id| !projects.contains(*id)).cloned().collect();
        let changes = gone.iter().map(|id| Change::Delete { kind: EVIDENCE, id: id.to_string() });
        let changes = changes.chain(plans.iter().map(|id| Change::Delete { kind: PLAN, id: id.to_string() }));
        let changes: Vec<_> = changes.collect();
        let before = (inner.waiting.len(), inner.trouble.len());
        inner.waiting.retain(|job| workspaces.contains(&job.workspace));
        inner.standing.retain(|id, _| workspaces.contains(id));
        inner.considered.retain(|id, _| workspaces.contains(id));
        inner.trouble.retain(|id, _| workspaces.contains(id));
        inner.pace.keep(|id| workspaces.contains(id));
        let is_other = before != (inner.waiting.len(), inner.trouble.len());
        // Tried again the next time.
        if changes.is_empty() || self.store.commit(&changes).is_err() {
            return is_other;
        }
        gone.iter().for_each(|id| drop(inner.evidence.remove(id)));
        plans.iter().for_each(|id| drop(inner.plans.remove(id)));
        true
    }

    /// The worktree whose files are compared now with those that were checked.
    pub fn next_look(&self, there: &HashSet<WorkspaceId>, now: Instant) -> Option<WorkspaceId> {
        let inner = self.inner();
        inner.pace.next(inner.evidence.keys().filter(|id| there.contains(*id)).cloned().collect(), now)
    }

    /// Compares them. True when the card stands otherwise than before.
    pub fn look(&self, workspace: &WorkspaceId, path: &CanonicalPath) -> bool {
        let started = Instant::now();
        let now = self.git.open(path).and_then(|bench| bench.take(path)).ok().map(|taken| mark_of(&taken));
        let mut inner = self.inner();
        inner.pace.looked(workspace, started.elapsed(), Instant::now());
        let Some(evidence) = inner.evidence.get(workspace) else { return false };
        let standing = evidence.standing(now.as_ref());
        inner.standing.insert(workspace.clone(), standing) != Some(standing)
    }

    pub fn bench(&self, repo: &CanonicalPath) -> Result<Box<dyn Rehearsal + '_>, GitError> {
        self.git.open(repo)
    }
}

impl Inner {
    fn card(&self, workspace: &WorkspaceId) -> Card {
        let evidence = self.evidence.get(workspace).cloned();
        let standing = self.standing.get(workspace).copied().filter(|_| evidence.is_some());
        let running = self.running.as_ref().filter(|(id, _)| id == workspace).map(|(_, stage)| *stage);
        let waits = self.waiting.iter().any(|job| job.workspace == *workspace).then_some(Stage::Waiting);
        Card {
            workspace: workspace.clone(),
            evidence,
            standing: standing.unwrap_or(Standing::Unknown),
            stage: running.or(waits),
            trouble: self.trouble.get(workspace).cloned(),
        }
    }
}

/// Runs one step, and tells how it has ended. The first part is said to whoever watches.
pub type Run<'a> = &'a mut dyn FnMut(&str, &dyn WorkCopy, &str) -> Result<Ending, Failure>;

/// Tries the new tests of a worktree with the code as it was before. Also tells which files were taken for tests.
pub fn swap(
    bench: &dyn Rehearsal,
    base: &str,
    taken: &Taken,
    plan: &CheckPlan,
    run: Run<'_>,
) -> Result<(Swap, Vec<FileName>), Failure> {
    let Some(fork) = bench.fork_of(base, &taken.commit)? else {
        return Err(Failure::new(FailureKind::Conflict, "it has no commit in common with its base"));
    };
    let all = bench.changes(&fork, &taken.commit)?;
    let tests = match swapped(all.clone()) {
        Ok(tests) => tests,
        Err(nothing) => return Ok((nothing, Vec::new())),
    };
    let copy = bench.copy(&fork)?;
    let result = kw_core::evidence::judged(|trial| {
        let (title, files): (_, &[Changed]) = match trial {
            Trial::Old => ("killerwhale: the old code with its own tests", &[]),
            Trial::NewTests => ("killerwhale: the old code with the new tests, which should fail", &tests),
            Trial::New => ("killerwhale: the new code in the same copy, which should pass", &all),
        };
        copy.take(&taken.commit, files).map_err(|e| e.to_string())?;
        // The new code can need other packages than the old one.
        if let Some(setup) = plan.setup.as_ref().filter(|_| trial != Trial::NewTests) {
            let ending = run("killerwhale: preparing the copy", &*copy, setup).map_err(|failure| failure.message)?;
            if ending != Ending::Passed {
                return Err("the command that prepares a copy did not succeed".to_owned());
            }
        }
        run(title, &*copy, &plan.command).map_err(|failure| failure.message)
    });
    Ok((result, tests.into_iter().map(|test| test.path).collect()))
}
