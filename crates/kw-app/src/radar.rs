//! Looks which worktrees of a project would conflict, before anybody merges them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::path::{CanonicalPath, FileName};
use kw_core::project::Millis;
use kw_core::radar::{
    Blind, Candidate, Clash, Conflict, Findings, Listener, MergeOrder, Missing, News, RadarMode, Tidings, order,
};

use crate::api::{Failure, FailureKind};
use crate::pace::Pace;
use crate::ports::{Change, GitError, Rehearsal, Rehearsals, Store, Taken};

const KIND: &str = "radar";
const ID: &str = "mode";
/// Shortest time between two looks at a project.
const PAUSE: Duration = Duration::from_secs(15);
/// More worktrees than anybody works in at once. Every pair has to be tried.
const MOST_WORKTREES: usize = 40;

/// A worktree to look at.
#[derive(Debug, Clone)]
pub struct Side {
    pub workspace: WorkspaceId,
    pub path: CanonicalPath,
    /// Is its folder where it was? Its branch may still have work.
    pub is_there: bool,
    /// An agent works in it.
    pub is_busy: bool,
    pub created_at: Millis,
}

/// A project to look at.
#[derive(Debug, Clone)]
pub struct Field {
    pub project: ProjectId,
    pub repo: CanonicalPath,
    pub base: String,
    pub sides: Vec<Side>,
    /// The files that have passed the check of the project, by worktree. None when it has no check.
    pub passed: Option<HashMap<WorkspaceId, String>>,
}

/// Two states that were merged, and what came of it.
struct Tried {
    states: (String, String),
    files: Vec<PathBuf>,
}

/// By the two sides. The base is None.
type Results = HashMap<(WorkspaceId, Option<WorkspaceId>), Tried>;

#[derive(Default)]
struct Seen {
    findings: Option<Findings>,
    tried: Results,
}

struct Inner {
    mode: RadarMode,
    projects: BTreeMap<ProjectId, Seen>,
    pace: Pace<ProjectId>,
    tidings: Tidings,
}

pub struct Radar {
    git: Arc<dyn Rehearsals>,
    store: Arc<dyn Store>,
    inner: Mutex<Inner>,
    /// One look at a time: each uses the disk and the processor.
    looking: Mutex<()>,
}

/// What a worktree has, for a merge.
struct Work {
    workspace: WorkspaceId,
    taken: Taken,
    side: Side,
}

fn state_of(taken: &Taken) -> String {
    format!("{} {}", taken.head, taken.tree)
}

fn conflict_of(files: &[PathBuf]) -> Option<Conflict> {
    Conflict::of(files.iter().cloned().map(FileName).collect())
}

struct Gathered {
    /// As a commit.
    base: String,
    /// The worktrees with work of their own.
    works: Vec<Work>,
    blind: Vec<Blind>,
}

fn gather(bench: &dyn Rehearsal, field: &Field) -> Result<Gathered, GitError> {
    let base = bench.commit_of(&field.base)?;
    let base = base.ok_or_else(|| GitError::Refused(format!("there is no {}", field.base)))?;
    let (mut works, mut blind) = (Vec::new(), Vec::new());
    for side in &field.sides {
        let taken = if !side.is_there {
            Err(GitError::Refused("its folder is not there".into()))
        } else if works.len() < MOST_WORKTREES {
            bench.take(&side.path)
        } else {
            Err(GitError::Refused("there are too many worktrees".into()))
        };
        let own = taken.and_then(|taken| {
            let has_none = taken.commit == taken.head && bench.is_in(&taken.head, &base)?;
            Ok((!has_none).then_some(taken))
        });
        match own {
            Ok(Some(taken)) => works.push(Work { workspace: side.workspace.clone(), taken, side: side.clone() }),
            Ok(None) => {}
            Err(e) => blind.push(Blind::new(side.workspace.clone(), &e.to_string())),
        }
    }
    Ok(Gathered { base, works, blind })
}

/// Merges each with the base, and then every pair, except those that are as they were when they are `known`. A merge that
/// cannot be tried makes only its worktrees unknown.
fn try_out(
    bench: &dyn Rehearsal,
    field: &Field,
    gathered: &mut Gathered,
    mut known: Results,
    now: Millis,
) -> (Findings, Results) {
    let Gathered { base, works, blind } = gathered;
    let (mut tried, mut clashes) = (HashMap::new(), Vec::new());
    let mut merge = |one: &Work, other: Option<&Work>| {
        let (state, commit) = other.map_or_else(|| (base.clone(), &*base), |w| (state_of(&w.taken), &w.taken.commit));
        let sides = (one.workspace.clone(), other.map(|other| other.workspace.clone()));
        let states = (state_of(&one.taken), state);
        // Nothing has changed since they were merged the last time.
        let result = match known.remove(&sides).filter(|before| before.states == states) {
            Some(before) => before,
            None => Tried { states, files: bench.merge(commit, &one.taken.commit)?.err().unwrap_or_default() },
        };
        if let Some(conflict) = conflict_of(&result.files) {
            clashes.push(Clash { one: sides.0.clone(), other: sides.1.clone(), conflict, since: now });
        }
        tried.insert(sides, result);
        Ok::<_, GitError>(())
    };
    works.retain(|work| {
        let result = merge(work, None);
        blind.extend(result.err().map(|e| Blind::new(work.workspace.clone(), &e.to_string())));
        blind.last().is_none_or(|last| last.workspace != work.workspace)
    });
    for (at, one) in works.iter().enumerate() {
        for other in &works[at + 1..] {
            let Err(e) = merge(one, Some(other)) else { continue };
            for own in [one, other].map(|work| &work.workspace) {
                if !blind.iter().any(|known| known.workspace == *own) {
                    blind.push(Blind::new(own.clone(), &format!("not every merge could be tried: {e}")));
                }
            }
        }
    }
    let looked_at = works.iter().map(|work| work.workspace.clone()).collect();
    let (project, base) = (field.project.clone(), field.base.clone());
    (Findings { project, base, looked_at, clashes, blind: blind.clone() }, tried)
}

/// Nothing is known about any worktree.
fn all_blind(field: &Field, why: &str) -> Findings {
    let blind = field.sides.iter().map(|side| Blind::new(side.workspace.clone(), why));
    let (project, base, blind) = (field.project.clone(), field.base.clone(), blind.collect());
    Findings { project, base, looked_at: Vec::new(), clashes: Vec::new(), blind }
}

impl Radar {
    pub fn open(git: Arc<dyn Rehearsals>, store: Arc<dyn Store>) -> Self {
        let stored = store.load(KIND).unwrap_or_default();
        let mode = stored.iter().find(|(id, _)| id == ID).and_then(|(_, json)| serde_json::from_str(json).ok());
        let inner = Inner {
            mode: mode.unwrap_or_default(),
            projects: BTreeMap::new(),
            pace: Pace::new(PAUSE),
            tidings: Tidings::default(),
        };
        Self { git, store, inner: Mutex::new(inner), looking: Mutex::new(()) }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn mode(&self) -> RadarMode {
        self.inner().mode
    }

    pub fn set(&self, mode: RadarMode) -> Result<(), Failure> {
        let failed = |e: String| Failure::new(FailureKind::Unavailable, format!("cannot save the setting: {e}"));
        let json = serde_json::to_string(&mode).map_err(|e| failed(e.to_string()))?;
        let mut inner = self.inner();
        self.store.commit(&[Change::Put { kind: KIND, id: ID.into(), json }]).map_err(|e| failed(e.to_string()))?;
        inner.mode = mode;
        if mode == RadarMode::Off {
            // What is not looked at any more would be shown for ever.
            inner.projects.clear();
        }
        Ok(())
    }

    pub fn findings(&self) -> Vec<Findings> {
        self.inner().projects.values().filter_map(|seen| seen.findings.clone()).collect()
    }

    /// Forgets projects that are not there any more. True when one was shown.
    pub fn keep(&self, known: &HashSet<ProjectId>) -> bool {
        let mut inner = self.inner();
        inner.pace.keep(|project| known.contains(project));
        let before = inner.projects.len();
        inner.projects.retain(|project, _| known.contains(project));
        inner.projects.len() != before
    }

    /// The one of these projects that is looked at now.
    pub fn next(&self, projects: Vec<ProjectId>, now: Instant) -> Option<ProjectId> {
        let inner = self.inner();
        if inner.mode == RadarMode::Off { None } else { inner.pace.next(projects, now) }
    }

    /// Something was done for a project since `started`, whatever came of it.
    pub fn looked(&self, project: &ProjectId, started: Instant) {
        self.inner().pace.looked(project, started.elapsed(), Instant::now());
    }

    /// A project cannot be looked at. What was true before may not be true any more.
    pub fn lose(&self, field: &Field, why: &str) {
        let mut inner = self.inner();
        let is_kept = inner.mode != RadarMode::Off;
        inner.projects.entry(field.project.clone()).or_default().findings = is_kept.then(|| all_blind(field, why));
    }

    /// Looks at a project now. Answers what was found and what is news for the agents, which nobody has told them yet.
    pub fn look(&self, field: &Field, listeners: &[Listener], now: Millis) -> Result<(Findings, Vec<News>), Failure> {
        let _one = self.looking.lock().unwrap_or_else(PoisonError::into_inner);
        let known = self.known(&field.project);
        let looked = self.git.open(&field.repo).and_then(|bench| {
            let mut gathered = gather(&*bench, field)?;
            Ok(try_out(&*bench, field, &mut gathered, known, now))
        });
        // Agents elsewhere would seem to have nothing to do with a clash any more.
        let is_here = |listener: &&Listener| field.sides.iter().any(|side| side.workspace == listener.workspace);
        let listeners: Vec<_> = listeners.iter().filter(is_here).cloned().collect();
        let (findings, tried) = looked.inspect_err(|e| self.lose(field, &e.to_string()))?;
        let mut inner = self.inner();
        let is_kept = inner.mode != RadarMode::Off;
        let Inner { projects, tidings, .. } = &mut *inner;
        let seen = projects.entry(field.project.clone()).or_default();
        let findings = findings.after(seen.findings.as_ref());
        let news = tidings.due(seen.findings.as_ref(), &findings, &listeners, now);
        seen.tried = tried;
        if is_kept {
            seen.findings = Some(findings.clone());
        }
        Ok((findings, news))
    }

    /// An agent has got the news.
    pub fn told(&self, news: &News, now: Millis) {
        self.inner().tidings.told(news, now);
    }

    /// What was tried at the last look.
    fn known(&self, project: &ProjectId) -> Results {
        self.inner().projects.get_mut(project).map(|seen| std::mem::take(&mut seen.tried)).unwrap_or_default()
    }

    /// The order to merge the worktrees of a project in. Every merge is tried out after the ones before it.
    pub fn merge_order(&self, field: &Field, now: Millis) -> Result<MergeOrder, Failure> {
        let _one = self.looking.lock().unwrap_or_else(PoisonError::into_inner);
        let bench = self.git.open(&field.repo)?;
        let mut gathered = gather(&*bench, field)?;
        let (findings, tried) = try_out(&*bench, field, &mut gathered, self.known(&field.project), now);
        if let Some(seen) = self.inner().projects.get_mut(&field.project) {
            seen.tried = tried;
        }
        let Gathered { base, works, mut blind } = gathered;
        let mut merged = base.clone();
        let mut waiting = Vec::new();
        let has_to_pass = |workspace: &WorkspaceId, tree: &String| {
            field.passed.as_ref().is_some_and(|passed| passed.get(workspace) != Some(tree))
        };
        for work in &works {
            let missing = [
                work.side.is_busy.then_some(Missing::Rest),
                (work.taken.commit != work.taken.head).then_some(Missing::Commit),
                has_to_pass(&work.workspace, &work.taken.tree).then_some(Missing::Check),
            ];
            waiting.push(Candidate {
                workspace: work.workspace.clone(),
                missing: missing.into_iter().flatten().collect(),
                files: u32::try_from(bench.changes(&base, &work.taken.commit)?.len()).unwrap_or(u32::MAX),
                created_at: work.side.created_at,
            });
        }
        let (steps, failed) = order(waiting, &findings, |workspace| -> Result<_, GitError> {
            let Some(work) = works.iter().find(|work| work.workspace == *workspace) else { return Ok(None) };
            Ok(match bench.merge(&merged, &work.taken.commit)? {
                Ok(next) => {
                    merged = next;
                    None
                }
                Err(files) => conflict_of(&files),
            })
        });
        blind.extend(failed.into_iter().map(|(workspace, e)| Blind::new(workspace, &e.to_string())));
        Ok(MergeOrder { base: field.base.clone(), steps, blind })
    }
}
