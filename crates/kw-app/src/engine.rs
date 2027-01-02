//! Answers client requests. Holds everything the daemon knows.

mod backup;
mod checks;
mod comebacks;
mod conflicts;
mod handover;
mod ledger;
mod news;
mod rewind;
mod settings;

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, TryLockError, mpsc};
use std::time::{Duration, Instant};

use kw_core::agent::{Agent, AgentHooks, AgentKind, HookState, HookWord, LaunchOptions, has_settled};
use kw_core::archive::Archive;
use kw_core::id::{AgentId, ProjectId, SessionId, TaskId, WorkerId, WorkspaceId};
use kw_core::limits::Turns;
use kw_core::orchestration::{Address, Charge, Hired, Mail, Reported, Worker, brief};
use kw_core::path::CanonicalPath;
use kw_core::project::{self, Project, ProjectKind, Workspace};
use kw_core::removal::{Blocker, Known};
use kw_core::session::{GridSize, Session};
use kw_core::source_control::Exchange;

use crate::agents::Owner;
use crate::api::{
    Caller, Candidate, Edit, Failure, FailureKind, Look, NewAgent, NewSession, NewWorker, Recipient, Reply, Request,
    State, WorkPlace,
};
use crate::awake::{Wakefulness, is_at_work};
use crate::backup::Backups;
use crate::changes::Changes;
use crate::checks::Checks;
use crate::chronicle::Chronicler;
use crate::comebacks::Comebacks;
use crate::files::{self as work_files, WorkFiles};
use crate::hook_turns::HookTurns;
use crate::hook_word::Word;
use crate::ledger::Ledger;
use crate::ports::{
    AgentPrograms, Attachment, ComputerUse, Files, Git, GitError, WatchError, WatchPaths, Watched, Watches,
};
use crate::prompts::{Manner, Prompts, Where};
use crate::radar::Radar;
use crate::rewinds::Rewinds;
use crate::sessions::{Move, NewTerminal, Sessions, TerminalInput, WorkspaceOracle};
use crate::settings::Preferences;
use crate::teams::Teams;
use crate::ui::Window;
use crate::working_trees::{self, PullWish, WorkingTrees};
use crate::workspaces::{CreateWorktree, WorkspaceError, Workspaces, project_of};

/// Longer than it takes to end a program by force.
const END_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the end of the daemon waits for a last look at the agents. It takes milliseconds, except on a computer with
/// far too much to do.
const LAST_LOOK: Duration = Duration::from_secs(10);
/// The shortest time between two looks for a new agent that waits for the user before it can take notes.
const START_LOOK: Duration = Duration::from_millis(500);

/// Workspaces as of the last change. Reading it never waits for a running git command.
#[derive(Default)]
struct View {
    projects: Vec<Project>,
    workspaces: Vec<Workspace>,
    archives: Vec<Archive>,
}

/// Read-only, git-aware live-folder ownership bound to the engine's current workspace list.
struct LiveOwner {
    view: Arc<RwLock<Arc<View>>>,
    git: Arc<dyn Git>,
    files: Arc<dyn Files>,
}

/// Deepest workspace holding `real`, with present workspaces winning a tie.
fn owner_in(workspaces: &[Workspace], files: &dyn Files, real: &CanonicalPath) -> Option<Workspace> {
    let is_respelled = |workspace: &&Workspace| {
        workspace.present
            && !workspace.path.contains(real)
            && workspace.path.may_have_contained(real, workspace.ignores_case)
            && files.canonicalize(workspace.path.as_path()).is_ok_and(|now| now.contains(real))
    };
    let found = workspaces.iter().filter(is_respelled).chain(project::owner(real, workspaces));
    found.max_by_key(|workspace| (workspace.present, workspace.path.as_path().components().count())).cloned()
}

/// The workspace id when its folder is present and still has the recorded identity.
fn verified_owner(workspace: Option<&Workspace>, files: &dyn Files) -> Option<WorkspaceId> {
    let workspace = workspace?;
    if !workspace.present {
        return None;
    }
    let was = workspace.identity.as_deref()?;
    let now = files.identity(workspace.path.as_path())?;
    (now == was).then(|| workspace.id.clone())
}

/// Cheap ownership from the cached workspace list, with no git command, for the terminal writer.
fn cached_owner_in(view: &View, files: &dyn Files, dir: &Path) -> Option<WorkspaceId> {
    let real = files.canonicalize_lossy(dir).ok()?;
    let owner = owner_in(&view.workspaces, files, &real)?;
    verified_owner(Some(&owner), files)
}

/// A fresh agent can report that it is not asking only when its hooks or injected reporting extension can tell.
/// OpenCode does not report from its home screen before a conversation exists. Codex shows it with its title.
fn reports_idle_at_start(kind: AgentKind, reporting: bool, hooked: bool) -> bool {
    kind == AgentKind::Codex || kind != AgentKind::Opencode && (reporting || hooked)
}

impl WorkspaceOracle for LiveOwner {
    fn owner(&self, dir: &Path) -> Option<WorkspaceId> {
        let real = self.files.canonicalize_lossy(dir).ok()?;
        let view = self.view.read().unwrap_or_else(PoisonError::into_inner).clone();
        let known = owner_in(&view.workspaces, &*self.files, &real);
        let is_plain = |workspace: &Workspace| {
            view.projects.iter().any(|p| p.id == workspace.project && p.kind != ProjectKind::Git)
        };
        let place = match self.git.locate(&real) {
            Ok(place) => place,
            Err(GitError::NotARepository(_)) => {
                return verified_owner(known.as_ref().filter(|workspace| is_plain(workspace)), &*self.files);
            }
            Err(_) => return None,
        };
        let Some(top) = place.toplevel.clone() else {
            return verified_owner(known.as_ref(), &*self.files);
        };
        let is_git = |id: &ProjectId| view.projects.iter().any(|p| p.id == *id && p.kind == ProjectKind::Git);
        let found_project = project_of(&*self.git, &*self.files, &view.projects, &place);
        let is_other_folder = |workspace: &Workspace| {
            let now = self.files.identity(workspace.path.as_path());
            now.is_some() && workspace.identity.is_some() && now != workspace.identity
        };
        let is_of_other = |workspace: &Workspace| found_project.is_some_and(|project| project.id != workspace.project);
        let is_replaced = |workspace: &Workspace| {
            workspace.path.may_have_been(&top, workspace.ignores_case)
                && (is_of_other(workspace) || is_other_folder(workspace))
        };
        let is_part = |workspace: &Workspace| {
            top.may_have_contained(&workspace.path, workspace.ignores_case)
                && !workspace.path.may_have_been(&top, workspace.ignores_case)
        };
        let is_stale = |workspace: &&Workspace| {
            workspace.present && is_git(&workspace.project) && (is_part(workspace) || is_replaced(workspace))
        };
        let stale: Vec<_> = view
            .workspaces
            .iter()
            .filter(|workspace| workspace.path.may_have_contained(&real, workspace.ignores_case))
            .filter(is_stale)
            .collect();
        // Also when only the letter case of a name on the way was changed since the last look.
        let is_top = |workspace: &Workspace| {
            workspace.path == top
                || workspace.path.may_have_been(&top, workspace.ignores_case)
                    && self.files.canonicalize(workspace.path.as_path()).is_ok_and(|now| now == top)
        };
        let is_listed = |id: &ProjectId| {
            view.workspaces.iter().any(|workspace| workspace.present && workspace.project == *id && is_top(workspace))
        };
        let unlisted = found_project.map(|project| &project.id).is_some_and(|id| !is_listed(id));
        if !stale.is_empty() || unlisted {
            return None;
        }
        let workspace = owner_in(&view.workspaces, &*self.files, &real)?;
        verified_owner(Some(&workspace), &*self.files)
    }

    fn still_owner(&self, workspace: &WorkspaceId, dir: &Path) -> bool {
        let view = self.view.read().unwrap_or_else(PoisonError::into_inner).clone();
        cached_owner_in(&view, &*self.files, dir).as_ref() == Some(workspace)
    }
}

/// A program that may not keep the computer awake has ended by then.
const REFUSED_BY: Duration = Duration::from_millis(100);
/// Every how many ticks agents are looked at when nobody follows them.
const RARELY: u32 = 30;

/// What an engine is made of.
pub struct Parts {
    pub workspaces: Workspaces,
    pub sessions: Arc<Sessions>,
    pub teams: Teams,
    pub window: Arc<Window>,
    pub preferences: Preferences,
    pub backups: Backups,
    pub hook_word: Word,
    pub awake: Wakefulness,
    pub files: Arc<dyn Files>,
    pub git: Arc<dyn Git>,
    pub working_trees: WorkingTrees,
    pub work_files: WorkFiles,
    pub radar: Radar,
    pub checks: Checks,
    pub rewinds: Rewinds,
    pub comebacks: Comebacks,
    pub ledger: Ledger,
    pub chronicler: Chronicler,
    pub programs: Arc<dyn AgentPrograms>,
    pub computer: Arc<dyn ComputerUse>,
    pub changes: Arc<Changes>,
    pub watches: Arc<dyn Watches>,
    pub version: String,
}

/// Notes on their way to the agent of a terminal.
#[derive(Debug, Clone, Copy, Default)]
struct NoteStart {
    /// The terminal was started for them, so without its agent it is of no use.
    is_for_notes: bool,
    is_cancelled: bool,
    /// Those that wait now. Two clients may have some for the same terminal.
    deliveries: usize,
}

pub struct Engine {
    /// Held during git commands, so changes happen one at a time.
    workspaces: Mutex<Workspaces>,
    /// New-agent note deliveries that the user took back.
    note_starts: Mutex<HashMap<SessionId, NoteStart>>,
    view: Arc<RwLock<Arc<View>>>,
    sessions: Arc<Sessions>,
    prompts: Prompts,
    teams: Teams,
    window: Arc<Window>,
    preferences: Preferences,
    backups: Backups,
    hook_word: Word,
    awake: Wakefulness,
    files: Arc<dyn Files>,
    git: Arc<dyn Git>,
    working_trees: WorkingTrees,
    work_files: WorkFiles,
    radar: Radar,
    checks: Checks,
    rewinds: Rewinds,
    comebacks: Arc<Comebacks>,
    ledger: Ledger,
    chronicler: Chronicler,
    programs: Arc<dyn AgentPrograms>,
    computer: Arc<dyn ComputerUse>,
    changes: Arc<Changes>,
    watches: Arc<dyn Watches>,
    /// Held while the parts are told what the user has chosen.
    telling: Mutex<()>,
    /// When the agents are asked for their limits.
    turns: Mutex<Turns>,
    hook_turns: Mutex<HookTurns>,
    /// Held while the settings of agents change without a question, or all at once.
    hooking: Mutex<()>,
    ticks: AtomicU32,
    /// What the repositories of the projects looked like when their worktrees were listed last.
    stamps: Mutex<HashMap<ProjectId, u64>>,
    version: String,
}

impl From<WorkspaceError> for Failure {
    fn from(e: WorkspaceError) -> Self {
        let kind = match &e {
            WorkspaceError::NotFound(_) | WorkspaceError::Path { .. } => FailureKind::NotFound,
            WorkspaceError::Name(_) | WorkspaceError::NotARepository(_) | WorkspaceError::FolderProject => {
                FailureKind::Invalid
            }
            WorkspaceError::NamesExhausted(_)
            | WorkspaceError::Replaced(_)
            | WorkspaceError::Moved { .. }
            | WorkspaceError::Git(GitError::Refused(_)) => FailureKind::Conflict,
            WorkspaceError::Blocked(_) => FailureKind::Blocked,
            WorkspaceError::Store(_) | WorkspaceError::Git(_) | WorkspaceError::Corrupt(_) => FailureKind::Unavailable,
        };
        let message = e.to_string();
        let blockers = if let WorkspaceError::Blocked(blockers) = e { blockers } else { Vec::new() };
        Self {
            kind,
            message,
            blockers,
            session: None,
            terminal_ended: false,
            cancelled: false,
            retryable: false,
            waiting_for_activity: false,
        }
    }
}

fn listed<'a>(pids: impl IntoIterator<Item = &'a u32>) -> String {
    pids.into_iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

fn manner(unsure: bool) -> Manner {
    if unsure { Manner::Unsure } else { Manner::Careful }
}

/// Of an agent that goes on without its terminal.
fn still_runs((kind, pid): (AgentKind, u32)) -> Failure {
    let message = format!(
        "{} has lost its terminal, since the daemon ended without warning, but still runs without it (pid {pid}). End it \
         first",
        kind.label()
    );
    Failure::new(FailureKind::Conflict, message)
}

impl Engine {
    pub fn new(parts: Parts) -> Self {
        let Parts {
            workspaces,
            sessions,
            teams,
            window,
            preferences,
            backups,
            hook_word,
            awake,
            files,
            git,
            working_trees,
            work_files,
            radar,
            checks,
            rewinds,
            comebacks,
            ledger,
            chronicler,
            programs,
            computer,
            changes,
            watches,
            version,
        } = parts;
        // What was moved while no daemon ran is found by comparing with what was stored.
        let stored = View { workspaces: workspaces.all().to_vec(), ..View::default() };
        let engine = Self {
            workspaces: Mutex::new(workspaces),
            note_starts: Mutex::default(),
            view: Arc::new(RwLock::new(Arc::new(stored))),
            sessions,
            prompts: Prompts::default(),
            teams,
            window,
            preferences,
            backups,
            hook_word,
            awake,
            files,
            git,
            working_trees,
            work_files,
            radar,
            checks,
            rewinds,
            comebacks: Arc::new(comebacks),
            ledger,
            chronicler,
            programs,
            computer,
            changes,
            watches,
            telling: Mutex::default(),
            turns: Mutex::default(),
            hook_turns: Mutex::default(),
            hooking: Mutex::default(),
            ticks: AtomicU32::new(0),
            stamps: Mutex::default(),
            version,
        };
        engine.keep_to_settings();
        engine.look_again();
        engine.publish(&engine.workspaces());
        // Worktrees that were created meanwhile around the folder of an old terminal or agent.
        let agents = engine.sessions.agents().all().into_iter().map(|agent| agent.cwd);
        let folders: BTreeSet<_> =
            engine.sessions.all().into_iter().map(|session| session.start_dir).chain(agents).collect();
        for folder in &folders {
            // One that cannot be told keeps the owner it had.
            let _ = engine.current_owner_of(folder);
        }
        engine
    }

    /// Worktrees that were deleted while no daemon ran. The terminals of the last run would still count there, even when
    /// the folder is an ordinary part of the repository around it by now.
    fn look_again(&self) {
        let mut workspaces = self.workspaces();
        let is_lost = |w: &&Workspace| w.present && !self.files.may_exist(&w.path.as_path().join(".git"));
        let is_git = |id: &ProjectId| workspaces.projects().iter().any(|p| p.id == *id && p.kind == ProjectKind::Git);
        let lost = workspaces.all().iter().filter(is_lost).map(|w| w.project.clone());
        let outdated: BTreeSet<_> = lost.filter(is_git).collect();
        for project in &outdated {
            // Its repository may be on a disk that is not mounted now. Then nothing is known, and nothing changes.
            let _ = workspaces.refresh(project);
        }
    }

    fn workspaces(&self) -> MutexGuard<'_, Workspaces> {
        self.workspaces.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn view(&self) -> Arc<View> {
        self.view.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn publish(&self, workspaces: &Workspaces) {
        let view = View {
            projects: workspaces.projects().to_vec(),
            workspaces: workspaces.all().to_vec(),
            archives: workspaces.archives().to_vec(),
        };
        let view = Arc::new(view);
        let before = std::mem::replace(&mut *self.view.write().unwrap_or_else(PoisonError::into_inner), view.clone());
        let moves = before.workspaces.iter().filter_map(|old| {
            let new = view.workspaces.iter().find(|new| new.id == old.id && new.path != old.path)?;
            Some(Move { workspace: new.id.clone(), from: old.path.clone(), to: new.path.clone() })
        });
        let moves: Vec<_> = moves.collect();
        self.sessions.follow(&moves);
        self.sessions.agents().follow(&moves);
        // A terminal may have been started before its project was added, or outlive its workspace.
        self.assign();
        self.changes.announce();
    }

    fn assign(&self) {
        let view = self.view();
        // Its links were followed when it started. One that is there now leads somewhere else than the terminal went.
        let started = |dir: &Path| {
            let dir = self.unmoved(dir).or_else(|| CanonicalPath::new(dir).ok())?;
            Some(self.owner_in(&dir, &view.workspaces).map(|w| w.id.clone()))
        };
        // Where a worktree was that has moved is something else now, and nobody has looked yet what that belongs to.
        let has_moved = |w: &Workspace| {
            let now = self.files.identity(w.path.as_path());
            now.is_some() && w.identity.is_some() && now != w.identity
        };
        let current = |dir: &Path| {
            let owner = self.owner_of(dir).ok()?;
            (!owner.as_ref().is_some_and(has_moved)).then(|| owner.map(|w| w.id))
        };
        self.sessions.assign(started, current);
        self.sessions.agents().remember_workspaces(&view.workspaces);
        // A worktree inside of the one we know. Its `.git` is a file, while that of a repository is a folder.
        let may_be_other = |dir: &Path| {
            let around = CanonicalPath::new(dir).ok().and_then(|dir| project::owner(&dir, &view.workspaces));
            let Some(root) = around.map(|w| w.path.as_path()) else { return false };
            let between = dir.ancestors().take_while(|above| *above != root);
            between.map(|above| above.join(".git")).any(|git| self.files.may_exist(&git) && !self.files.is_dir(&git))
        };
        self.sessions.agents().assign(started, |dir| self.files.is_dir(dir), may_be_other);
    }

    /// Runs a change and publishes the result, also after a failure: part of it may have happened.
    fn change<T>(&self, run: impl FnOnce(&mut Workspaces) -> Result<T, WorkspaceError>) -> Result<T, Failure> {
        let mut workspaces = self.workspaces();
        let result = run(&mut workspaces);
        self.publish(&workspaces);
        Ok(result?)
    }

    pub fn changes(&self) -> &Changes {
        &self.changes
    }

    /// Everything else goes on meanwhile: git runs a hook of the user in the new worktree, which can take minutes.
    fn make_worktree(&self, project: &ProjectId, request: &CreateWorktree) -> Result<Workspace, Failure> {
        let place = self.change(|w| w.reserve(project, request))?;
        let made = self.git.add_worktree(&place.new_worktree());
        self.change(|w| {
            let id = w.finish(place, made)?;
            w.workspace(&id).cloned()
        })
    }

    /// Waits until no worktree is being created, removed or committed from and no settings are on their way, but not
    /// forever.
    pub fn settle(&self, timeout: Duration) {
        let until = Instant::now() + timeout;
        let is_busy = || match self.workspaces.try_lock() {
            Ok(workspaces) => workspaces.is_creating() || self.working_trees.is_busy(),
            Err(e) => matches!(e, TryLockError::WouldBlock) || self.working_trees.is_busy(),
        };
        while (is_busy() || self.backups.is_busy()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.backups.end();
    }

    pub fn sessions(&self) -> &Arc<Sessions> {
        &self.sessions
    }

    pub fn state(&self) -> State {
        let revision = self.changes.version();
        let view = self.view();
        State {
            revision,
            projects: view.projects.clone(),
            workspaces: view.workspaces.clone(),
            archives: view.archives.clone(),
            sessions: self.sessions.all(),
            agents: self.sessions.agents().all(),
            limits: self.sessions.agents().limits(),
            untold_limits: self.sessions.agents().untold(),
            limits_held_until: self.turns().held_until(self.sessions.agents().now()),
            teams: self.teams.overview(),
            awake: self.awake.state(),
            adds_hooks: self.wants_hooks() && self.programs.adds_hooks() && self.hook_turns().is_working(),
            hook_word: self.hook_word.get(),
            comebacks: self.comebacks.all(),
            has_comebacks: self.comebacks.is_on(),
            unasked_comebacks: self.comebacks.unasked(),
            costs: self.ledger.worktrees(&view.workspaces.iter().map(|w| w.id.clone()).collect()),
            task_costs: self.ledger.tasks(&self.teams.board()),
            conflicts: self.radar.findings(),
            radar: self.radar.mode(),
            checks: self.checks.cards(),
            plans: self.checks.plans(),
            settings: self.preferences.view(),
            backup: self.backups.view(&self.preferences),
            news: self.chronicler.news(),
        }
    }

    /// A folder that had no links on its way, as it is written now. None when it has some now, which lead elsewhere.
    fn unmoved(&self, dir: &Path) -> Option<CanonicalPath> {
        let dir = CanonicalPath::new(dir).ok()?;
        // Somebody may have changed the letter case of a name on the way, which leaves it the same folder.
        let ignores_case = self.files.ignores_case(dir.as_path());
        self.files.canonicalize_lossy(dir.as_path()).ok().filter(|now| now.may_have_been(&dir, ignores_case))
    }

    /// The folder without links. A link on the way may lead somewhere else later, while a program stays where it started.
    fn real(&self, dir: &Path) -> Result<PathBuf, Failure> {
        self.canonical(dir).map(|real| real.as_path().to_path_buf())
    }

    fn canonical(&self, dir: &Path) -> Result<CanonicalPath, Failure> {
        let failed = |e| Failure::new(FailureKind::Invalid, format!("cannot check {}: {e}", dir.display()));
        self.files.canonicalize_lossy(dir).map_err(failed)
    }

    fn owner_of(&self, dir: &Path) -> Result<Option<Workspace>, Failure> {
        let real = self.canonical(dir)?;
        Ok(self.owner_in(&real, &self.view().workspaces).cloned())
    }

    /// Also when only the letter case of a name on the way was changed and nobody has looked again since then.
    fn owner_in<'w>(&self, dir: &CanonicalPath, workspaces: &'w [Workspace]) -> Option<&'w Workspace> {
        let is_respelled = |w: &&Workspace| {
            w.present
                && !w.path.contains(dir)
                && w.path.may_have_contained(dir, w.ignores_case)
                && self.files.canonicalize(w.path.as_path()).is_ok_and(|now| now.contains(dir))
        };
        let found = workspaces.iter().filter(is_respelled).chain(project::owner(dir, workspaces));
        found.max_by_key(|w| (w.present, w.path.as_path().components().count()))
    }

    /// Same, but also right for a worktree that was created outside killerwhale since the last look. Agents do that. When
    /// git fails, the last known one has to do.
    fn current_owner_of(&self, dir: &Path) -> Result<Option<Workspace>, Failure> {
        self.sure_owner_of(dir)?.map_or_else(|| self.owner_of(dir), Ok)
    }

    /// Read-only live-folder ownership oracle bound to the current workspace list.
    fn live_owner(&self) -> Arc<dyn WorkspaceOracle> {
        Arc::new(LiveOwner { view: self.view.clone(), git: self.git.clone(), files: self.files.clone() })
    }

    /// None when git fails, which tells nothing about the folder.
    fn sure_owner_of(&self, dir: &Path) -> Result<Option<Option<Workspace>>, Failure> {
        let known = self.owner_of(dir)?;
        let place = match self.git.locate(&self.canonical(dir)?) {
            Ok(place) => place,
            Err(GitError::NotARepository(_)) => return self.owner_without_git(dir, known).map(Some),
            Err(_) => return Ok(None),
        };
        let Some(top) = place.toplevel.clone() else { return Ok(Some(known)) };
        let view = self.view();
        let is_git = |id: &ProjectId| view.projects.iter().any(|p| p.id == *id && p.kind == ProjectKind::Git);
        let found = project_of(&*self.git, &*self.files, &view.projects, &place);
        // A worktree that was deleted or moved, and its folder made again as a part of the one around it, or as another
        // worktree, maybe of another project.
        let is_other_folder = |w: &Workspace| {
            let now = self.files.identity(w.path.as_path());
            now.is_some() && w.identity.is_some() && now != w.identity
        };
        let is_of_other = |w: &Workspace| found.is_some_and(|project| project.id != w.project);
        let is_replaced =
            |w: &Workspace| w.path.may_have_been(&top, w.ignores_case) && (is_of_other(w) || is_other_folder(w));
        // The folder around it may have another spelling by now, which the workspace has not.
        let is_part = |w: &Workspace| {
            top.may_have_contained(&w.path, w.ignores_case) && !w.path.may_have_been(&top, w.ignores_case)
        };
        let is_stale = |w: &&Workspace| w.present && is_git(&w.project) && (is_part(w) || is_replaced(w));
        let real = self.canonical(dir)?;
        let was_here = |w: &&Workspace| w.path.may_have_contained(&real, w.ignores_case);
        let stale: Vec<_> = view.workspaces.iter().filter(was_here).filter(is_stale).collect();
        // One that was gone may be back. Another project may have the folder: somebody added the worktree as a plain folder before we knew it.
        let is_listed = |id: &ProjectId| view.workspaces.iter().any(|w| w.present && w.path == top && w.project == *id);
        let unlisted = found.map(|p| p.id.clone()).filter(|id| !is_listed(id));
        if stale.is_empty() && unlisted.is_none() {
            return Ok(Some(known));
        }
        for project in stale.iter().map(|w| &w.project).collect::<BTreeSet<_>>() {
            // Its repository may be on a disk that is not there. That must not keep others from having the folder.
            if self.change(|w| w.refresh(project)).is_err() {
                let ids: Vec<_> = stale.iter().filter(|w| w.project == *project).map(|w| w.id.clone()).collect();
                self.change(|w| w.mark_missing(&ids))?;
            }
        }
        unlisted.map_or(Ok(()), |id| self.change(|w| w.refresh(&id)))?;
        self.owner_of(dir).map(Some)
    }

    /// For a folder outside of every repository. It may still be listed as a worktree that was deleted in the meantime.
    fn owner_without_git(&self, dir: &Path, known: Option<Workspace>) -> Result<Option<Workspace>, Failure> {
        let (view, real) = (self.view(), self.canonical(dir)?);
        let is_git = |id: &ProjectId| view.projects.iter().any(|p| p.id == *id && p.kind == ProjectKind::Git);
        // The folder may have been made again with its name written differently, which is the same name on macOS.
        // What is no repository can only have got another spelling.
        let was_here = |w: &&Workspace| {
            w.present
                && w.path.may_have_contained(&real, w.ignores_case)
                && (is_git(&w.project) || !w.path.contains(&real))
        };
        let deepest = view.workspaces.iter().filter(was_here).max_by_key(|w| w.path.as_path().components().count());
        let Some(stale) = deepest else { return Ok(known) };
        if !self.files.is_dir(dir) || self.change(|w| w.refresh(&stale.project)).is_err() {
            return Ok(known.or_else(|| Some(stale.clone())));
        }
        self.owner_of(dir)
    }

    /// Nobody can end programs outside killerwhale without knowing which ones they are.
    fn with_outsiders(&self, workspace: &WorkspaceId, failure: Failure) -> Failure {
        if !failure.blockers.contains(&Blocker::OutsidePrograms) {
            return failure;
        }
        let pids = self.workspace(workspace).map(|w| self.sessions.outsiders(&w)).unwrap_or_default();
        let message = "programs outside killerwhale run in this worktree, end them first";
        Failure { message: format!("{}; {message} (pid {})", failure.message, listed(&pids)), ..failure }
    }

    fn workspace(&self, id: &WorkspaceId) -> Result<Workspace, Failure> {
        let found = self.view().workspaces.iter().find(|w| w.id == *id).cloned();
        found.ok_or_else(|| Failure::new(FailureKind::NotFound, format!("no such workspace: {id}")))
    }

    /// Root of the working tree of a workspace.
    fn working_tree(&self, id: &WorkspaceId) -> Result<(Workspace, Project), Failure> {
        let workspace = self.workspace(id)?;
        let project = self.view().projects.iter().find(|project| project.id == workspace.project).cloned();
        // A plain folder may be a part of a repository whose other files are none of our business.
        let project = project.filter(|project| project.kind == ProjectKind::Git).ok_or_else(|| {
            Failure::new(FailureKind::Invalid, format!("{} is a folder without source control", workspace.name))
        })?;
        if !workspace.present {
            let message = format!("the folder of {} is gone: {}", workspace.name, workspace.path);
            return Err(Failure::new(FailureKind::NotFound, message));
        }
        Ok((workspace, project))
    }

    /// Where the files of a workspace are, with or without git.
    fn place_of(&self, id: &WorkspaceId) -> Result<work_files::Place, Failure> {
        let workspace = self.workspace(id)?;
        if !workspace.present {
            let message = format!("the folder of {} is gone: {}", workspace.name, workspace.path);
            return Err(Failure::new(FailureKind::NotFound, message));
        }
        let view = self.view();
        let own = view.workspaces.iter().filter(|other| other.project == workspace.project);
        Ok(work_files::Place {
            skip: work_files::nested(&workspace.path, own.map(|other| &other.path)),
            nested: work_files::nested(&workspace.path, view.workspaces.iter().map(|other| &other.path)),
            workspace: workspace.id,
            root: workspace.path,
        })
    }

    /// Folder a terminal starts in when only the workspace is known.
    fn start_dir(&self, workspace: &Workspace) -> PathBuf {
        let view = self.view();
        let project = view.projects.iter().find(|p| p.id == workspace.project);
        project.map_or_else(
            || workspace.path.as_path().to_path_buf(),
            |project| workspace.start_path(project, |dir| self.files.is_dir(dir)),
        )
    }

    /// Folder and owning workspace where a terminal of `caller` would start.
    fn launch_place(
        &self,
        caller: &Caller,
        dir: Option<PathBuf>,
        workspace: Option<&WorkspaceId>,
    ) -> Result<(PathBuf, Option<Workspace>), Failure> {
        let given = workspace.map(|id| self.workspace(id)).transpose()?;
        let dir = match (dir, &given) {
            (Some(dir), _) if dir.is_absolute() => dir,
            (Some(dir), _) => caller.cwd.as_ref().map(|cwd| cwd.join(&dir)).ok_or_else(|| {
                Failure::new(FailureKind::Invalid, format!("not an absolute path: {}", dir.display()))
            })?,
            (None, Some(workspace)) => self.start_dir(workspace),
            (None, None) => {
                caller.cwd.clone().ok_or_else(|| Failure::new(FailureKind::Invalid, "no folder or workspace given"))?
            }
        };
        let dir = self.real(&dir)?;
        // The folder decides, so a terminal is never listed under a workspace it is not in.
        let workspace = self.current_owner_of(&dir)?;
        if let Some(given) = given.filter(|given| workspace.as_ref().map(|own| &own.id) != Some(&given.id)) {
            let message = format!("{} is not in the workspace {}", dir.as_path().display(), given.path);
            return Err(Failure::new(FailureKind::Conflict, message));
        }
        Ok((dir, workspace))
    }

    /// `first` runs in the login shell once. `id` is a name from `Sessions::fresh_id`.
    fn create_session(
        &self,
        caller: &Caller,
        new: NewSession,
        first: Option<Vec<String>>,
        id: Option<SessionId>,
    ) -> Result<Session, Failure> {
        let (dir, workspace) = self.launch_place(caller, new.dir, new.workspace.as_ref())?;
        let session = self.sessions.create(NewTerminal {
            id,
            workspace: workspace.as_ref(),
            dir,
            command: new.command,
            first,
            name: new.name,
            size: new.size.unwrap_or(GridSize::DEFAULT),
        })?;
        // The owner may have changed between looking it up and creating the record.
        self.assign();
        self.sessions.get(&session.id)
    }

    /// Command that starts an agent again. It continues its conversation, unless it never told which one it had.
    fn again(&self, agent: &Agent) -> Option<Vec<String>> {
        let options = LaunchOptions {
            resume: agent.conversation.clone(),
            extra: self.programs.reporting(agent.kind),
            ..LaunchOptions::default()
        };
        agent.kind.launch(&options).map(|command| self.programs.in_shell(&command))
    }

    fn start_agent(&self, caller: &Caller, new: NewAgent, id: Option<SessionId>) -> Result<Session, Failure> {
        self.prepare_agent(caller, new, id, false)
    }

    /// Checks and starts the terminal for an agent. Notes are delivered separately once the live harness is verified.
    fn prepare_agent(
        &self,
        caller: &Caller,
        new: NewAgent,
        id: Option<SessionId>,
        notes: bool,
    ) -> Result<Session, Failure> {
        // Two would work on the same files and in the same conversation.
        let left = new.resume.as_ref().and_then(|talk| self.sessions.agents().outlived_with(new.kind, talk));
        if let Some(left) = left {
            return Err(still_runs(left));
        }
        let kind = new.kind;
        if notes {
            if new.prompt.as_deref().is_none_or(|text| text.trim().is_empty()) {
                return Err(Failure::new(FailureKind::Invalid, "there are no notes to send"));
            }
            let (dir, workspace) = self.launch_place(caller, new.dir.clone(), new.workspace.as_ref())?;
            if workspace.is_none() {
                return Err(Failure::new(
                    FailureKind::Conflict,
                    format!("{} is not in a workspace, so no notes can be sent there", dir.display()),
                ));
            }
            if !self.programs.installed_in(&dir).contains(&kind) {
                return Err(Failure::new(
                    FailureKind::Unavailable,
                    format!("{} is not installed, or cannot be found in the shell", kind.label()),
                ));
            }
            let reporting = !self.programs.reporting(kind).is_empty();
            let hooked = self
                .programs
                .hooks()
                .iter()
                .any(|hooks| hooks.kind == kind && matches!(hooks.state, Ok(HookState::Installed)));
            if !reports_idle_at_start(kind, reporting, hooked) {
                let message = if kind == AgentKind::Opencode {
                    format!("{} cannot tell when it is ready for notes, so start it without notes", kind.label())
                } else {
                    format!(
                        "{} needs killerwhale hooks to be told when it is ready for notes; add hooks or start it \
                         without notes",
                        kind.label()
                    )
                };
                return Err(Failure::new(FailureKind::Unavailable, message));
            }
        }
        let options = LaunchOptions {
            // Notes are delivered only after the live harness is verified in its worktree, through the guarded path.
            prompt: if notes { None } else { new.prompt },
            model: new.model,
            resume: new.resume,
            extra: self.programs.reporting(kind),
        };
        let command = kind
            .launch(&options)
            .ok_or_else(|| Failure::new(FailureKind::Invalid, "a model or conversation cannot begin with a dash"))?;
        let session =
            NewSession { dir: new.dir, workspace: new.workspace, command: Vec::new(), name: new.name, size: new.size };
        let session = self.create_session(caller, session, Some(self.programs.in_shell(&command)), id)?;
        if notes {
            let mut starts = self.note_starts();
            // Whoever started these has gone before the notes were to be delivered.
            starts.retain(|id, _| self.sessions.get(id).is_ok_and(|session| session.is_running()));
            starts.insert(session.id.clone(), NoteStart { is_for_notes: true, ..NoteStart::default() });
        }
        Ok(session)
    }

    fn note_starts(&self) -> MutexGuard<'_, HashMap<SessionId, NoteStart>> {
        self.note_starts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes back notes that have not been typed yet, and wakes a delivery waiting for its agent. One that is over is
    /// none any more.
    pub fn cancel_start_delivery(&self, session: &SessionId) {
        if let Some(start) = self.note_starts().get_mut(session) {
            start.is_cancelled = true;
        }
        self.changes.announce();
    }

    pub fn is_start_cancelled(&self, session: &SessionId) -> bool {
        self.note_starts().get(session).is_some_and(|start| start.is_cancelled)
    }

    /// Delivers notes to a newly started agent, also stopping when `gone` says the requester has left.
    pub fn start_notes_delivery(
        &self,
        session: SessionId,
        kind: AgentKind,
        text: String,
        gone: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        self.note_starts().entry(session.clone()).or_default().deliveries += 1;
        let result = match self.sessions.get(&session) {
            Ok(found) => self.deliver_start_notes(&found, kind, &text, gone),
            Err(failure) => Err(failure),
        };
        let mut starts = self.note_starts();
        if let Some(start) = starts.get_mut(&session) {
            start.deliveries -= 1;
            if start.deliveries == 0 {
                starts.remove(&session);
            }
        }
        drop(starts);
        result
    }

    /// Types review notes for an agent. Nothing is typed any more once `gone` says that whoever sent them has left, because
    /// they still have the notes then.
    pub fn review_agent(
        &self,
        agent: &AgentId,
        text: &str,
        unsure: bool,
        workspace: Option<WorkspaceId>,
        gone: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        let Some(workspace) = workspace else {
            return Err(Failure::new(FailureKind::Invalid, "a review note needs its worktree"));
        };
        let place = Where { workspace, owner: self.live_owner() };
        self.prompts.send_review_when(&self.sessions, agent, text, Some(place), unsure, gone)?;
        self.note_review(agent);
        Ok(())
    }

    /// Shows a new-agent note delivery waiting for its harness and delivers through the guarded review path.
    fn deliver_start_notes(
        &self,
        session: &Session,
        kind: AgentKind,
        text: &str,
        gone: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        if text.trim().is_empty() {
            return Err(Failure::new(FailureKind::Invalid, "there are no notes to send"));
        }
        let with_session = |failure: Failure| Failure { session: Some(Box::new(session.clone())), ..failure };
        let expected = session.workspace.clone();
        let mut until = Instant::now() + Duration::from_secs(10);
        let mut waited_for_activity = false;
        let cancelled = || self.is_start_cancelled(&session.id) || gone();
        loop {
            if cancelled() {
                return Err(with_session(Failure::new(FailureKind::Conflict, "the notes were taken back").cancelled()));
            }
            let version = self.changes.version();
            self.find_agents();
            let verified = self.sessions.agents().verified();
            let agents = self.sessions.agents().all();
            // Looked at after the agents, so they are those of this run and not of one that the user has started since.
            let now = self.sessions.get(&session.id).ok().filter(Session::is_running);
            if now.as_ref().is_some_and(|now| now.started_at != session.started_at) {
                return Err(with_session(Failure::new(
                    FailureKind::Conflict,
                    format!("the terminal of {} was started again, so the notes were kept", kind.label()),
                )));
            }
            let was_in_session =
                |agent: &Agent| agent.session.as_ref() == Some(&session.id) && agent.started_at >= session.started_at;
            let in_session = |agent: &Agent| agent.is_alive() && was_in_session(agent);
            if let Some(agent) = agents.iter().find(|agent| in_session(agent) && agent.kind == kind) {
                if agent.workspace.is_none() && Instant::now() < until {
                    self.changes.wait(version, Duration::from_millis(200));
                    continue;
                }
                if agent.workspace != expected {
                    return Err(with_session(Failure::new(
                        FailureKind::Conflict,
                        format!("{} started in another worktree, so the notes were kept", kind.label()),
                    )));
                }
                let Some(workspace) = expected.as_ref() else {
                    return Err(with_session(Failure::new(
                        FailureKind::Conflict,
                        format!("{} started in a folder in no worktree, so the notes were kept", kind.label()),
                    )));
                };
                if !has_settled(agent) {
                    waited_for_activity = true;
                    self.wait_for_a_sign(version);
                    continue;
                }
                let place = Where { workspace: workspace.clone(), owner: self.live_owner() };
                let stop = || cancelled();
                match self.prompts.send_review_when(&self.sessions, &agent.id, text, Some(place), false, stop) {
                    Ok(()) => return Ok(()),
                    Err(unsent) if cancelled() && !unsent.is_typed() => {
                        return Err(with_session(
                            Failure::new(FailureKind::Conflict, "the notes were taken back").cancelled(),
                        ));
                    }
                    Err(unsent) if !unsent.is_typed() && unsent.failure.retryable => {
                        if unsent.failure.waiting_for_activity {
                            waited_for_activity = true;
                            self.wait_for_a_sign(version);
                            continue;
                        }
                        if waited_for_activity {
                            waited_for_activity = false;
                            until = Instant::now() + Duration::from_secs(10);
                        }
                        if Instant::now() < until {
                            self.changes.wait(version, Duration::from_millis(100));
                            continue;
                        }
                        return Err(with_session(unsent.into()));
                    }
                    Err(unsent) => return Err(with_session(unsent.into())),
                }
            }
            if agents.iter().any(in_session) {
                return Err(with_session(Failure::new(
                    FailureKind::Conflict,
                    format!("{} started as another agent, so the notes were kept", kind.label()),
                )));
            }
            if now.is_none() {
                return Err(with_session(Failure::new(
                    FailureKind::Unavailable,
                    format!("{} did not start in its terminal, so the notes were kept", kind.label()),
                )));
            }
            if Instant::now() >= until {
                if waited_for_activity {
                    // It may only start itself again, as after an update.
                    waited_for_activity = false;
                    until = Instant::now() + Duration::from_secs(10);
                    continue;
                }
                if agents.iter().any(was_in_session) {
                    // What it has printed tells why.
                    return Err(with_session(Failure::new(
                        FailureKind::Unavailable,
                        format!("{} has ended again; the notes and terminal were kept", kind.label()),
                    )));
                }
                if !verified {
                    return Err(with_session(Failure::new(
                        FailureKind::Unavailable,
                        format!("could not verify whether {} started; the notes and terminal were kept", kind.label()),
                    )));
                }
                let is_for_notes = self.note_starts().get(&session.id).is_some_and(|start| start.is_for_notes);
                if !is_for_notes {
                    return Err(with_session(Failure::new(
                        FailureKind::Unavailable,
                        format!("{} did not appear in that terminal, so the notes were kept", kind.label()),
                    )));
                }
                match self.sessions.close_terminal_untouched(&session.id, session.started_at) {
                    Ok(()) => {
                        return Err(Failure::new(
                            FailureKind::Unavailable,
                            format!("{} did not appear in its terminal, so the notes were kept", kind.label()),
                        )
                        .terminal_ended());
                    }
                    Err(_) => {
                        return Err(with_session(Failure::new(
                            FailureKind::Unavailable,
                            format!(
                                "{} did not appear in its terminal within ten seconds, and something runs or was \
                                 typed there; the notes and terminal were kept",
                                kind.label()
                            ),
                        )));
                    }
                }
            }
            self.changes.wait(version, Duration::from_millis(200));
        }
    }

    /// Others change something all the time, and a look at all processes is expensive.
    fn wait_for_a_sign(&self, version: u64) {
        let pause = Instant::now() + START_LOOK;
        self.changes.wait(version, Duration::from_secs(2));
        std::thread::sleep(pause.saturating_duration_since(Instant::now()));
    }

    fn check_task(&self, caller: &Caller, task: &TaskId) -> Result<(), Failure> {
        let run = self.teams.board().task(task)?.run.clone();
        self.teams.check_in_charge(caller.session.as_ref(), &run, Charge::Task(task))
    }

    fn check_worker(&self, caller: &Caller, worker: &WorkerId) -> Result<(), Failure> {
        let run = self.teams.worker(worker)?.run;
        self.teams.check_in_charge(caller.session.as_ref(), &run, Charge::Worker(worker))
    }

    /// Who somebody is that has no part in a run: an agent in one of our terminals, or the user.
    fn speaker(&self, caller: &Caller) -> Address {
        let agents = self.sessions.agents().all();
        let is_agent =
            |session: &&SessionId| agents.iter().any(|a| a.is_alive() && a.session.as_ref() == Some(session));
        caller.session.as_ref().filter(is_agent).cloned().map_or(Address::User, Address::Agent)
    }

    /// Gives a task to an agent.
    fn start_worker(&self, caller: &Caller, new: NewWorker) -> Result<Worker, Failure> {
        let NewWorker { task, who, retry } = new;
        self.check_task(caller, &task)?;
        let by = caller.session.clone();
        let id = match who {
            Candidate::Running { agent, unsure } => {
                let found = self.sessions.agents().get(&agent)?;
                // Nothing has happened yet, so nothing has to be taken back.
                self.prompts.check(&self.sessions, &agent, manner(unsure))?;
                let session = found.session.ok_or_else(|| {
                    Failure::new(FailureKind::Conflict, "the agent runs in another terminal application")
                })?;
                let (kind, own_terminal, workspace) = (found.kind, false, found.workspace);
                let hired = Hired { kind, session, own_terminal, by, workspace, retry };
                let id = self.teams.change(|board, now| board.hire(&task, hired, now))?;
                let text = self.brief(&id)?;
                if let Err(unsent) = self.prompts.send(&self.sessions, &agent, &text, manner(unsure)) {
                    let is_typed = unsent.is_typed();
                    let failure = Failure::from(unsent);
                    self.teams.change(|board, now| {
                        if is_typed {
                            // Somebody may still submit it.
                            board.unconfirmed(&id, now)
                        } else {
                            board.start_failed(&id, &failure.message, now)
                        }
                    })?;
                    return Err(failure);
                }
                id
            }
            Candidate::New { kind, model, place } => {
                let session = self.sessions.fresh_id();
                let (own_terminal, workspace) = (true, None);
                let hired = Hired { kind, session: session.clone(), own_terminal, by, workspace, retry };
                let id = self.teams.change(|board, now| board.hire(&task, hired, now))?;
                let started = self.open_worker(caller, &id, session, kind, model, place);
                if let Err(failure) = started {
                    // Refused when it was given up meanwhile. Why it did not start matters more.
                    let _ = self.teams.change(|board, now| board.start_failed(&id, &failure.message, now));
                    return Err(failure);
                }
                id
            }
        };
        self.teams.worker(&id)
    }

    fn brief(&self, worker: &WorkerId) -> Result<String, Failure> {
        let board = self.teams.board();
        let worker = board.worker(worker)?;
        Ok(brief(board.task(&worker.task)?, worker))
    }

    /// Starts the agent of a worker.
    fn open_worker(
        &self,
        caller: &Caller,
        id: &WorkerId,
        session: SessionId,
        kind: AgentKind,
        model: Option<String>,
        place: WorkPlace,
    ) -> Result<(), Failure> {
        let (dir, workspace) = match place {
            WorkPlace::Folder(dir) => (Some(dir), None),
            WorkPlace::Workspace(id) => (None, Some(id)),
            WorkPlace::NewWorktree { project, name, base } => {
                let request = CreateWorktree { name, base, exact: false };
                (None, Some(self.make_worktree(&project, &request)?.id))
            }
        };
        let new = NewAgent {
            kind,
            dir,
            workspace,
            prompt: Some(self.brief(id)?),
            model,
            resume: None,
            name: Some(self.teams.board().task(&self.teams.worker(id)?.task)?.title.clone()),
            size: None,
        };
        let opened = self.start_agent(caller, new, Some(session))?;
        let wanted = self.teams.change(|board, now| Ok(board.opened(id, opened.workspace, now.time)));
        if !matches!(wanted, Ok(true)) {
            // It was stopped or given up before it had a terminal, so nobody else ends this one. An error means that it
            // has ended already.
            let _ = self.sessions.stop(&opened.id);
        }
        wanted.map(drop)
    }

    /// Runs something that asks for the owners of agents. One it was not told is asked for again the next time, and has
    /// the last known one until then.
    fn with_owners<T>(&self, run: impl FnOnce(Owner<'_>) -> T) -> T {
        let is_unsure = Cell::new(false);
        let done = run(&|dir| {
            let owner = self.sure_owner_of(dir).ok().flatten();
            is_unsure.set(is_unsure.get() || owner.is_none());
            owner.map(|owner| owner.map(|w| w.id))
        });
        if is_unsure.get() {
            self.assign();
        }
        done
    }

    /// Looks for new and ended agents.
    pub fn find_agents(&self) {
        self.with_owners(|owner| self.sessions.agents().scan(&|| self.sessions.places(), owner));
        self.sessions.claim_titles();
        self.sessions
            .agents()
            .follow_silent(&|kind, pid, began, known| self.programs.conversation(kind, pid, began, known));
        self.teams.observe(&self.sessions);
    }

    /// Lets no new terminal start, for good, because somebody has asked for that. Refused with the number of terminals that
    /// would end, unless forced. Not for a computer that shuts down: that ends the agents at the same moment, and they
    /// would count as ended by themselves.
    pub fn shut(self: &Arc<Self>, force: bool) -> Result<(), usize> {
        if !self.sessions.is_shut() {
            // An agent that has ended by itself since the last look was not cut off by us. Git can keep us waiting.
            let (tell, told) = mpsc::channel();
            let engine = self.clone();
            std::thread::spawn(move || {
                engine.find_agents();
                // Nobody waits any more when it took too long.
                let _ = tell.send(());
            });
            // Without an answer it is as if we had not looked.
            let _ = told.recv_timeout(LAST_LOOK);
        }
        self.sessions.shut(force)
    }

    /// Called every few seconds. Looks only now and then while no terminal runs and nobody watches. Whoever asks for the
    /// agents makes us look anyway.
    pub fn tick(&self) {
        let count = self.ticks.fetch_add(1, Ordering::Relaxed);
        let is_followed = self.sessions.running() > 0 || self.changes.is_watched();
        if is_followed || count.is_multiple_of(RARELY) {
            self.find_agents();
        }
        if self.changes.is_watched() {
            self.follow_worktrees();
        }
        self.follow_settings();
        self.follow_news();
        self.stay_awake();
    }

    /// Lists the worktrees of a project again after somebody else has made, removed, or switched one.
    fn follow_worktrees(&self) {
        let view = self.view();
        for project in view.projects.iter().filter(|project| project.kind == ProjectKind::Git) {
            // When git fails, what is known stays, and there is nothing to be gained from asking again and again.
            let _ = self.follow_worktrees_of(project);
        }
    }

    fn follow_worktrees_of(&self, project: &Project) -> Result<(), Failure> {
        // Taken before git is asked, so that nothing that happens meanwhile is missed.
        let Some(stamp) = self.git.stamp(&project.root) else { return Ok(()) };
        let known = self.stamps().insert(project.id.clone(), stamp);
        if known == Some(stamp) { Ok(()) } else { self.change(|w| w.refresh(&project.id)) }
    }

    fn stamps(&self) -> MutexGuard<'_, HashMap<ProjectId, u64>> {
        self.stamps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stay_awake(&self) {
        let now = self.sessions.agents().now();
        let is_working = self.sessions.agents().all().iter().any(|agent| is_at_work(agent, now));
        let is_working = is_working || self.is_awaiting_comeback(now);
        if self.awake.follow(is_working, Instant::now()) {
            self.changes.announce();
        }
    }

    /// Tells resting agents about their mail. Called often, because an agent may wait for it.
    /// Whose element indexes a caller uses: those of its terminal, or of the workspace it is in.
    fn scope_of(&self, caller: &Caller) -> String {
        if let Some(session) = &caller.session {
            return format!("session {session}");
        }
        let workspace = caller.cwd.as_ref().and_then(|dir| self.owner_of(dir).ok().flatten());
        workspace.map_or_else(|| "default".to_owned(), |workspace| format!("workspace {}", workspace.id))
    }

    pub fn deliver_mail(&self) {
        self.teams.deliver(&self.sessions, &self.prompts);
    }

    fn turns(&self) -> MutexGuard<'_, Turns> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For the user. Refused when they have just asked.
    pub fn refresh_limits(&self) -> Result<(), Failure> {
        let agents = self.sessions.agents();
        let now = agents.now();
        // In a line of its own, because the announcement reads it.
        let turn = self.turns().by_user(now);
        turn.map_err(|until| {
            let left = until.saturating_sub(now).div_ceil(1000);
            Failure::new(FailureKind::Conflict, format!("the agents were asked just now; ask again in {left} s"))
        })?;
        self.changes.announce();
        // Also those that do not run. Some start a service of their own for the answer, so without the user nobody asks them.
        self.ask_for_limits(self.programs.installed());
        Ok(())
    }

    /// Asks the agents that run, when it is time to.
    pub fn follow_limits(&self) {
        let agents = self.sessions.agents();
        let (running, now) = (agents.running(), agents.now());
        let due = {
            let turns = self.turns();
            running.into_iter().filter(|kind| turns.is_due(*kind, now)).collect()
        };
        self.ask_for_limits(due);
    }

    fn hook_turns(&self) -> MutexGuard<'_, HookTurns> {
        self.hook_turns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What cannot be read in the file may say that they are not wanted.
    fn wants_hooks(&self) -> bool {
        let view = self.preferences.view();
        view.is_readable && view.problems.is_empty() && view.settings.agents.adds_hooks
    }

    /// Gives installed agents our hooks, once, and later those that run for the first time. May wait for a shell.
    pub fn follow_hooks(&self) {
        let agents = self.sessions.agents();
        // Before it is asked whether they are wanted, which may change meanwhile.
        let _one = self.hooking.lock().unwrap_or_else(PoisonError::into_inner);
        let is_wanted = self.wants_hooks() && self.hook_word.get() != HookWord::Waits;
        let round = self.hook_turns().begin(is_wanted, agents.running(), agents.now());
        let Some(round) = round else { return };
        let is_done = self.programs.add_hooks(&round.running, round.is_first);
        let has_changed = self.hook_turns().end(round, is_done, agents.now());
        if has_changed {
            self.changes.announce();
        }
    }

    fn answer_hooks(&self, caller: &Caller, wanted: bool) -> Result<(), Failure> {
        self.check_user(caller, "change the settings of agents")?;
        if !wanted {
            let _one = self.hooking.lock().unwrap_or_else(PoisonError::into_inner);
            // Without a word none were added, and those that are there are from the user.
            let has_added = self.hook_word.get() != HookWord::Waits;
            self.choose(caller, |settings| settings.agents.adds_hooks = false)?;
            // They may be wanted again before the next round, which would not know that they were gone.
            *self.hook_turns() = HookTurns::default();
            let failed = if has_added { self.programs.withdraw_hooks() } else { Vec::new() };
            if let Some(AgentHooks { kind, file, state: Err(why) }) = failed.into_iter().next() {
                let message = format!("the hooks of {} may still be in {file}: {why}", kind.label());
                return Err(Failure::new(FailureKind::Unavailable, message));
            }
        }
        if wanted {
            self.choose(caller, |settings| settings.agents.adds_hooks = true)?;
        }
        self.hook_word.tell()?;
        self.changes.announce();
        Ok(())
    }

    /// All at once, because each may take its time. One that is still being asked is left out.
    fn ask_for_limits(&self, mut kinds: Vec<AgentKind>) {
        let agents = self.sessions.agents();
        {
            let (mut turns, now) = (self.turns(), agents.now());
            kinds.retain(|kind| turns.begin(*kind, now));
        }
        std::thread::scope(|scope| {
            for kind in kinds {
                scope.spawn(move || {
                    let answer = self.programs.limits(kind, agents.now());
                    self.turns().ended(kind);
                    match answer {
                        Ok(limits) => agents.answered(limits),
                        Err(why) => agents.not_told(kind, why),
                    }
                });
            }
        });
    }

    pub fn attach(
        &self,
        session: &SessionId,
        size: Option<GridSize>,
    ) -> Result<(Attachment, Option<TerminalInput>), Failure> {
        self.sessions.attach(session, size)
    }

    /// Watches paths of a workspace until the returned watch is dropped.
    pub fn watch(
        &self,
        workspace: &WorkspaceId,
        folders: Vec<PathBuf>,
        files: Vec<PathBuf>,
    ) -> Result<Box<dyn Watched>, Failure> {
        let place = self.place_of(workspace)?;
        let paths = WatchPaths { folders, files };
        self.watches.watch(&place.root, &paths).map_err(|e| {
            let kind = match e {
                WatchError::Invalid(_) => FailureKind::Invalid,
                WatchError::TooMany => FailureKind::TooMany,
                WatchError::Busy => FailureKind::Conflict,
                WatchError::Pending => FailureKind::Pending,
                WatchError::LowDescriptors => FailureKind::Busy,
                WatchError::Remote => FailureKind::Remote,
                WatchError::Failed(_) | WatchError::Changed | WatchError::Unavailable => FailureKind::Unavailable,
            };
            Failure::new(kind, e.to_string())
        })
    }

    /// What a worktree was made from.
    fn base_of(&self, workspace: &Workspace, project: &Project) -> Result<String, Failure> {
        match &workspace.base_ref {
            Some(base) => Ok(base.clone()),
            None => Ok(self.git.default_base(&project.root)?),
        }
    }

    pub fn handle(&self, caller: &Caller, request: Request) -> Result<Reply, Failure> {
        Ok(match request {
            Request::Ping => Reply::Pong { version: self.version.clone(), pid: std::process::id() },
            Request::State => Reply::State(Box::new(self.state())),
            Request::Resolve { dir } => Reply::Owner(self.current_owner_of(&dir)?),
            Request::AddProject { path, as_folder, group } => {
                let added = |w: &mut Workspaces| {
                    let id = w.add_project_to(&path, as_folder, group.as_deref())?;
                    w.project(&id).cloned()
                };
                Reply::Project(Box::new(self.change(added)?))
            }
            Request::ForgetProject { project, confirmed } => {
                // Its terminals keep running and are shown as unregistered.
                self.change(|w| w.forget_project(&project, &confirmed))?;
                Reply::Done
            }
            Request::RefreshProject { project } => {
                self.change(|w| w.refresh(&project))?;
                Reply::Done
            }
            Request::GroupProject { project, group } => {
                self.change(|w| w.group_project(&project, group.as_deref()))?;
                Reply::Done
            }
            Request::RenameGroup { from, to } => {
                self.change(|w| w.rename_group(&from, to.as_deref()))?;
                Reply::Done
            }
            Request::StayAwake { mode } => {
                self.choose(caller, |settings| settings.agents.awake = mode)?;
                self.awake.hurry();
                self.stay_awake();
                // One that is refused ends at once, and whoever asked wants to know whether it worked.
                std::thread::sleep(REFUSED_BY);
                self.stay_awake();
                self.changes.announce();
                Reply::Done
            }
            Request::CreateWorktree { project, name, base, exact } => {
                let request = CreateWorktree { name, base, exact };
                Reply::Workspace(self.make_worktree(&project, &request)?)
            }
            Request::PlanRemoval { workspace, mode } => {
                self.assign();
                self.find_agents();
                let plan = self.workspaces().plan_removal(&workspace, mode)?;
                Reply::Plan { facts: Box::new(plan.facts), blockers: plan.blockers }
            }
            Request::RemoveWorktree { workspace, path, mode, confirmed } => {
                // Before any terminal is ended for it.
                let lock = self.working_trees.lock_of(&workspace);
                let _held = working_trees::hold(&lock)?;
                let _closing = self.sessions.close(&workspace)?;
                self.assign();
                // An agent that somebody started there a moment ago must count.
                self.find_agents();
                // Terminals that may be there and that nobody can end. Any other one came after the last look.
                let mut unclear = 0;
                if confirmed.contains(&Blocker::LiveSessions) {
                    // As Orca does. Not before it is certain that nothing else is in the way.
                    let checked = self.change(|w| w.check_removal(&workspace, &path, mode, &confirmed));
                    let (_, plan) = checked.map_err(|failure| self.with_outsiders(&workspace, failure))?;
                    // Also when another worktree is in the place of this one: the terminals there are not its own.
                    if plan.facts.live_sessions != Known::Yes(0) {
                        let target = self.workspace(&workspace)?;
                        if caller.session.as_ref().is_some_and(|own| self.sessions.is_in(own, &target)) {
                            let message = "nothing was removed: this terminal would end before it hears how it went. Run it \
                                           from outside of the worktree";
                            return Err(Failure::new(FailureKind::Conflict, message));
                        }
                        unclear = self.sessions.end_all_in(&target, END_TIMEOUT).map_err(|pids| {
                            let message = "nothing was removed: programs outside killerwhale, or terminals that do not end, \
                                           still run in this worktree";
                            Failure::new(FailureKind::Conflict, format!("{message} (pid {})", listed(&pids)))
                        })?;
                    }
                }
                // The agents of the terminals that were ended would still count.
                self.find_agents();
                let removed = self.change(|w| w.remove_with(&workspace, &path, mode, &confirmed, unclear));
                let removed = removed.map_err(|failure| self.with_outsiders(&workspace, failure))?;
                Reply::Removed {
                    archive: removed.archive,
                    leftover: removed.leftover,
                    dropped: removed.dropped.iter().map(|dir| dir.display().to_string()).collect(),
                    branch: removed.branch,
                    preserved: removed.preserved,
                }
            }
            Request::RestoreArchive { archive } => {
                let (workspace, missing) = self.change(|w| {
                    let restored = w.restore(&archive)?;
                    Ok((w.workspace(&restored.workspace)?.clone(), restored.missing))
                })?;
                Reply::Restored { workspace: Box::new(workspace), missing }
            }
            Request::DiscardArchive { archive } => {
                self.change(|w| w.discard_archive(&archive))?;
                Reply::Done
            }
            Request::Look { workspace, look } => {
                let (workspace, project) = self.working_tree(&workspace)?;
                let base = || self.base_of(&workspace, &project);
                match look {
                    Look::PullRequest => {
                        let answer = self.pull_request(&workspace, project.forge.as_ref())?;
                        Reply::PullRequestAt { answer, revision: self.changes.version() }
                    }
                    look => self.working_trees.look(&workspace.path, look, base, project.forge.as_ref())?,
                }
            }
            Request::Edit { workspace, edit } => {
                let moves_branch =
                    matches!(edit, Edit::Commit { .. } | Edit::MergeBase | Edit::Exchange { exchange: Exchange::Pull });
                let place = || self.working_tree(&workspace).map(|(workspace, _)| workspace.path);
                let base = || {
                    let (workspace, project) = self.working_tree(&workspace)?;
                    self.base_of(&workspace, &project)
                };
                let result = self.working_trees.edit(&workspace, place, edit, base);
                if moves_branch && let Ok((_, project)) = self.working_tree(&workspace) {
                    // Only what is shown about the branch. It is read again anyway.
                    let _ = self.change(|w| w.refresh(&project.id));
                }
                result?;
                Reply::Done
            }
            Request::FindConflicts { project } => Reply::Conflicts(self.find_conflicts(&project)?),
            Request::DefaultBranch { project } => Reply::DefaultBranch(self.field(&project)?.base),
            Request::OrderMerges { project } => {
                Reply::MergeOrder(self.radar.merge_order(&self.field(&project)?, self.sessions.agents().now())?)
            }
            Request::WatchConflicts { mode } => {
                self.choose(caller, |settings| settings.agents.watches = mode)?;
                Reply::Done
            }
            Request::SetCheck(plan) => {
                self.set_check(caller, plan)?;
                Reply::Done
            }
            Request::UnsetCheck { project } => {
                self.unset_check(caller, &project)?;
                Reply::Done
            }
            Request::SuggestCheck { project } => {
                let view = self.view();
                let project = view.projects.iter().find(|known| known.id == project);
                let project = project.ok_or_else(|| Failure::new(FailureKind::NotFound, "no such project"))?;
                Reply::Suggestion(self.work_files.test_command(&project.root).map(str::to_owned))
            }
            Request::RunCheck { workspace, swaps } => Reply::Check(Box::new(self.ask_check(&workspace, swaps)?)),
            Request::HandOver { agent, to, accepted } => Reply::Session(self.hand_over(caller, &agent, to, &accepted)?),
            Request::TurnComebacks { is_on } => {
                self.choose(caller, |settings| settings.agents.goes_on = Some(is_on))?;
                Reply::Done
            }
            Request::KeepTurns { is_on } => {
                self.keep_turns(caller, is_on)?;
                Reply::Done
            }
            Request::ShowTurns { workspace } => Reply::Turns(self.show_turns(&workspace)?),
            Request::PreviewRewind { workspace, to } => {
                let changes = self.preview_rewind(&workspace, to)?;
                Reply::rewound(None, changes)
            }
            Request::Rewind { workspace, to, is_sure } => {
                let done = self.rewind(caller, &workspace, to, is_sure)?;
                Reply::rewound(Some(done.undo), done.changes)
            }
            Request::ShowCheck { workspace } => Reply::Check(Box::new(self.show_check(&workspace)?)),
            Request::CreatePullRequest { workspace, base, title, body, draft, push, agreed } => {
                let place = || self.working_tree(&workspace).map(|(tree, project)| (tree.path, project.forge));
                let wish = PullWish { base, title, body, is_draft: draft, push, agreed };
                Reply::Text(self.working_trees.create_pull(&workspace, place, wish)?)
            }
            Request::Files { workspace, ask } => {
                let place = self.place_of(&workspace)?;
                Reply::Files(self.work_files.answer(&place, ask)?)
            }
            Request::Computer { scope, ask } => {
                let scope = scope.unwrap_or_else(|| self.scope_of(caller));
                Reply::Computer(self.computer.ask(&scope, &ask))
            }
            Request::CreateSession(new) => Reply::Session(self.create_session(caller, new, None, None)?),
            Request::RestartSession { session, size } => {
                // Its worktree may have been moved, and something else may be in the old place. Without git the last known
                // place has to do.
                let project = {
                    let (view, last) = (self.view(), self.sessions.get(&session)?);
                    view.workspaces.iter().find(|w| Some(&w.id) == last.workspace.as_ref()).map(|w| w.project.clone())
                };
                if let Some(project) = project {
                    let _ = self.change(|w| w.refresh(&project));
                }
                let last = self.sessions.get(&session)?;
                // Two would work on the same files and in the same conversation.
                if let Some(left) = self.sessions.agents().outlived_in(&session) {
                    return Err(still_runs(left));
                }
                let cut_off = self.sessions.agents().cut_off_in(&session).filter(|agent| self.files.is_dir(&agent.cwd));
                let again = cut_off.as_ref().and_then(|agent| Some((agent, self.again(agent)?)));
                // Agents delete folders they once worked in.
                let mut dir = if self.files.is_dir(&last.cwd) { last.cwd } else { last.start_dir.clone() };
                // Where the shell was last may be a link to somewhere else by now.
                if self.unmoved(&dir).is_none()
                    && self.current_owner_of(&self.real(&dir)?)?.map(|w| w.id) != last.workspace
                {
                    dir.clone_from(&last.start_dir);
                }
                // A folder that had no links on its way, and whose it was.
                let mut known = (last.start_dir, last.workspace);
                let (dir, first) = again.map_or((dir, None), |(agent, command)| {
                    known = (agent.cwd.clone(), agent.workspace.clone());
                    (agent.cwd.clone(), Some(command))
                });
                let dir = self.real(&dir)?;
                let workspace = self.current_owner_of(&dir)?;
                // A link that is there now has the place of a folder that is gone.
                let is_replaced = self.unmoved(&known.0).is_none();
                if is_replaced && workspace.as_ref().map(|w| &w.id) != known.1.as_ref() {
                    let message = "the folder of this terminal is gone, and a link to another worktree has its place. Start \
                                   a new terminal where you want it";
                    return Err(Failure::new(FailureKind::Conflict, message));
                }
                self.sessions.restart(&session, dir, workspace.as_ref(), size, first)?;
                self.assign();
                Reply::Session(self.sessions.get(&session)?)
            }
            Request::RenameSession { session, name } => Reply::Session(self.sessions.rename(&session, name)?),
            Request::WriteSession { session, text, submit } => {
                // In one piece: who is told that it failed can send it again without anything arriving twice.
                let mut text = text.into_bytes();
                text.extend(submit.then_some(b'\r'));
                self.sessions.input(&session)?.write_whole(&text)?;
                Reply::Done
            }
            Request::ReadSession { session } => Reply::Text(self.sessions.text(&session)?),
            Request::StopSession { session } => {
                self.sessions.stop(&session)?;
                Reply::Done
            }
            Request::CloseSession { session, force } => {
                self.sessions.close_terminal(&session, force)?;
                Reply::Done
            }
            Request::ForgetSession { session } => {
                self.sessions.forget(&session)?;
                Reply::Done
            }
            Request::ResizeSession { session, size } => {
                self.sessions.resize(&session, size)?;
                Reply::Done
            }
            Request::StartAgent(new) => Reply::Session(self.start_agent(caller, new, None)?),
            Request::StartAgentForNotes(new) => Reply::Session(self.prepare_agent(caller, new, None, true)?),
            Request::DeliverStartNotes { session, kind, text } => {
                self.start_notes_delivery(session, kind, text, &|| false)?;
                Reply::Done
            }
            Request::CancelStartNotes { session } => {
                self.cancel_start_delivery(&session);
                Reply::Done
            }
            Request::PromptAgent { agent, text, unsure, is_review } => {
                if is_review {
                    return Err(Failure::new(
                        FailureKind::Invalid,
                        "this is from an older killerwhale; open its window again, or use the `kw` of this version",
                    ));
                }
                self.prompts.send(&self.sessions, &agent, &text, manner(unsure))?;
                Reply::Done
            }
            Request::ReviewAgent { agent, text, unsure, workspace } => {
                self.review_agent(&agent, &text, unsure, workspace, &|| false)?;
                Reply::Done
            }
            Request::SeeAgent { agent } => {
                self.sessions.agents().see(&agent)?;
                Reply::Done
            }
            Request::FindAgents => {
                self.find_agents();
                Reply::Done
            }
            Request::InstalledAgents => Reply::Installed(self.programs.installed()),
            Request::InstalledAgentsIn { workspace } => {
                let workspace = self.workspace(&workspace)?;
                let dir = self.real(&self.start_dir(&workspace))?;
                Reply::Installed(self.programs.installed_in(&dir))
            }
            Request::Hooks => Reply::Hooks(self.programs.hooks()),
            Request::SetHooks { kind, installed } => {
                self.check_user(caller, "change the settings of agents")?;
                Reply::Hooks(self.programs.set_hooks(kind, installed).into_iter().collect())
            }
            Request::AnswerHooks { wanted } => {
                self.answer_hooks(caller, wanted)?;
                Reply::Done
            }
            Request::ReportEvent { kind, pid, event } => {
                let places = || self.sessions.places();
                let reported =
                    self.with_owners(|owner| self.sessions.agents().report(kind, pid, &event, &places, owner));
                // The next turn may begin before anybody looks again.
                self.follow_news_of(reported.as_ref());
                Reply::Done
            }
            Request::ReportStatusLine { status } => {
                self.sessions.agents().status_line(&status);
                Reply::Done
            }
            Request::ShowLedger { project } => Reply::Ledger(self.show_ledger(project.as_ref())),
            Request::RefreshLimits => {
                self.refresh_limits()?;
                Reply::Done
            }
            Request::CreateRun { objective } => {
                let workspace =
                    caller.cwd.as_ref().and_then(|dir| self.current_owner_of(dir).ok().flatten()).map(|w| w.id);
                let id = self.teams.change(|b, now| b.create_run(objective, caller.session.clone(), workspace, now))?;
                Reply::Run(self.teams.board().run(&id)?.clone())
            }
            Request::UseRun { run } => {
                let session = caller.session.as_ref().ok_or_else(|| {
                    Failure::new(FailureKind::Invalid, "only a terminal of killerwhale can coordinate a run")
                })?;
                self.teams.change(|board, _| board.use_run(&run, session))?;
                Reply::Run(self.teams.board().run(&run)?.clone())
            }
            Request::CloseRun { run } => {
                self.teams.check_in_charge(caller.session.as_ref(), &run, Charge::Run)?;
                self.teams.change(|board, now| board.close_run(&run, now.time))?;
                Reply::Done
            }
            Request::ForgetRun { run } => {
                self.teams.check_in_charge(caller.session.as_ref(), &run, Charge::Run)?;
                self.teams.change(|board, _| board.forget_run(&run))?;
                Reply::Done
            }
            Request::SeeNews { seen } => {
                self.see_news(caller, seen)?;
                Reply::Done
            }
            Request::Ui => Reply::Ui(Box::new(self.window.ui())),
            Request::SaveUi { ui } => {
                let view = self.view();
                let archived = view.archives.iter().map(|archive| archive.workspace.id.clone());
                let known = view.workspaces.iter().map(|workspace| workspace.id.clone()).chain(archived).collect();
                self.window.save(*ui, &known)?;
                Reply::Done
            }
            Request::ChangeSettings { from, to } => {
                self.change_settings(caller, &from, &to)?;
                Reply::Settings(Box::new(self.preferences.view()))
            }
            Request::BackUpSettings(_)
            | Request::StopBackups { .. }
            | Request::ListBackups { .. }
            | Request::RestoreSettings { .. }
            | Request::UndoRestore
            | Request::AskReaders { .. }
            | Request::ListOrigins => self.answer_backup(caller, request)?,
            Request::ListRuns => Reply::Runs(self.teams.runs()),
            Request::ShowRun { run } => {
                Reply::RunDetails(Box::new(self.teams.details(&self.teams.run_of(caller.session.as_ref(), run)?)?))
            }
            Request::AddTask { run, mut task } => {
                let run = self.teams.run_of(caller.session.as_ref(), run)?;
                // A worker is in charge of what it splits off from its own task.
                let own = self.teams.own_worker(caller.session.as_ref()).ok().filter(|worker| worker.run == run);
                task.parent = task.parent.or(own.map(|worker| worker.task));
                let id = self.teams.change(|board, now| board.add_task(&run, task, now))?;
                Reply::Task(self.teams.board().task(&id)?.clone())
            }
            Request::SettleTask { task, succeeded, result } => {
                self.check_task(caller, &task)?;
                self.teams.change(|board, now| board.settle_task(&task, succeeded, result, now.time))?;
                Reply::Task(self.teams.board().task(&task)?.clone())
            }
            Request::ReopenTask { task } => {
                self.check_task(caller, &task)?;
                self.teams.change(|board, now| board.reopen_task(&task, now.time))?;
                Reply::Task(self.teams.board().task(&task)?.clone())
            }
            Request::StartWorker(new) => Reply::Worker(self.start_worker(caller, new)?),
            Request::StopWorker { worker } => {
                self.check_worker(caller, &worker)?;
                // Taken before, because somebody may start the session again once the worker is gone.
                let mut terminal = self.sessions.running_terminal(&self.teams.worker(&worker)?.session);
                let stopped = self.teams.change(|board, _| board.stop(&worker))?;
                if stopped.opened_at.is_some() {
                    // It opened just now.
                    terminal = terminal.or_else(|| self.sessions.running_terminal(&stopped.session));
                }
                // Without a terminal it is just starting, and whoever starts it ends it then.
                if let Some(terminal) = terminal {
                    terminal.terminate();
                }
                Reply::Worker(self.teams.worker(&worker)?)
            }
            Request::AbandonWorker { worker } => {
                self.check_worker(caller, &worker)?;
                self.teams.change(|board, now| board.abandon(&worker, now))?;
                Reply::Worker(self.teams.worker(&worker)?)
            }
            Request::ReportWork { worker, succeeded, report } => {
                let session = self.teams.reporter(caller.session.as_ref())?;
                let named = worker.as_ref();
                let (worker, reported) =
                    self.teams.change(|board, now| board.report(session, named, succeeded, report, now))?;
                Reply::Reported { worker: self.teams.worker(&worker)?, late: reported == Reported::TooLate }
            }
            Request::NoteWork { note } => {
                let worker = self.teams.own_worker(caller.session.as_ref())?;
                self.teams.change(|board, _| board.note(&worker.id, &note))?;
                Reply::Done
            }
            Request::SendMail { run, to, body } => {
                // A worker has one run only.
                let named = match (&to, run) {
                    (Recipient::Worker(id), None) => Some(self.teams.worker(id)?.run),
                    (_, run) => run,
                };
                let run = self.teams.run_of(caller.session.as_ref(), named)?;
                if self.teams.send(caller.session.as_ref(), self.speaker(caller), &run, &to, &body)? == 0 {
                    return Err(Failure::new(FailureKind::NotFound, "there is nobody else to send it to"));
                }
                Reply::Done
            }
            Request::NextMail => {
                let mail = caller.session.as_ref().map(|session| self.teams.next_mail(session));
                Reply::Mail(mail.unwrap_or_default().iter().map(|mail| Mail::clone(mail)).collect())
            }
            Request::ReadMail { mail } => {
                if let Some(session) = &caller.session {
                    self.teams.mark_read(session, &mail)?;
                }
                Reply::Done
            }
            Request::Ask { question } => {
                let worker = self.teams.own_worker(caller.session.as_ref())?;
                let id = self.teams.change(|board, now| board.ask(&worker.id, question, now))?;
                Reply::Mail(vec![Mail::clone(self.teams.board().mail(&id)?)])
            }
            Request::Answer { mail, text } => {
                self.teams.answer(caller.session.as_ref(), self.speaker(caller), &mail, text)?;
                Reply::Done
            }
            Request::AnswerTo { mail } => {
                let answer = self.teams.answer_to(caller.session.as_ref(), &mail)?;
                Reply::Mail(answer.iter().map(|mail| Mail::clone(mail)).collect())
            }
            Request::AskUser { task, question, options } => {
                self.check_task(caller, &task)?;
                let id = self.teams.change(|board, now| board.ask_user(&task, question, options, now))?;
                Reply::Decision(self.teams.board().decision(&id)?.clone())
            }
            Request::Decide { decision, answer } => {
                self.teams.check_may_decide(caller.session.as_ref(), &decision)?;
                self.teams.change(|board, now| board.decide(&decision, answer, now))?;
                Reply::Decision(self.teams.board().decision(&decision)?.clone())
            }
            Request::Watch { .. } | Request::Attach { .. } | Request::Subscribe | Request::Shutdown { .. } => {
                return Err(Failure::new(
                    FailureKind::Invalid,
                    "this request changes the connection and has no plain reply",
                ));
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{GitError, HeldFolder, NewWorktree, RepoLocation, Retired, WorktreeInspection};
    use kw_core::archive::Snapshot;
    use kw_core::forge::Remote;
    use kw_core::git::{ListedWorktree, Status};
    use kw_core::removal::Known;

    struct TestFiles(Arc<Mutex<HashMap<PathBuf, String>>>);

    fn canonical(path: &Path) -> std::io::Result<CanonicalPath> {
        CanonicalPath::new(path).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "not canonical"))
    }

    impl Files for TestFiles {
        fn canonicalize(&self, path: &Path) -> std::io::Result<CanonicalPath> {
            canonical(path)
        }
        fn canonicalize_lossy(&self, path: &Path) -> std::io::Result<CanonicalPath> {
            canonical(path)
        }
        fn ignores_case(&self, _: &Path) -> bool {
            false
        }
        fn identity(&self, path: &Path) -> Option<String> {
            self.0.lock().unwrap().get(path).cloned()
        }
        fn is_dir(&self, _: &Path) -> bool {
            true
        }
        fn may_exist(&self, _: &Path) -> bool {
            true
        }
        fn create_dir_all(&self, _: &Path) -> std::io::Result<()> {
            Ok(())
        }
        fn hold(&self, path: &Path) -> std::io::Result<Box<dyn HeldFolder>> {
            Err(std::io::Error::new(std::io::ErrorKind::Unsupported, path.display().to_string()))
        }
    }

    struct TestGit;

    impl Git for TestGit {
        fn locate(&self, dir: &CanonicalPath) -> Result<RepoLocation, GitError> {
            Err(GitError::NotARepository(dir.as_path().to_path_buf()))
        }
        fn worktrees(&self, _: &CanonicalPath) -> Result<Vec<ListedWorktree>, GitError> {
            unreachable!()
        }
        fn stamp(&self, _: &CanonicalPath) -> Option<u64> {
            unreachable!()
        }
        fn status(&self, _: &CanonicalPath) -> Result<Status, GitError> {
            unreachable!()
        }
        fn default_base(&self, _: &CanonicalPath) -> Result<String, GitError> {
            unreachable!()
        }
        fn remotes(&self, _: &CanonicalPath) -> Result<Vec<Remote>, GitError> {
            unreachable!()
        }
        fn branch_exists(&self, _: &CanonicalPath, _: &str) -> Result<bool, GitError> {
            unreachable!()
        }
        fn add_worktree(&self, _: &NewWorktree<'_>) -> Result<(), GitError> {
            unreachable!()
        }
        fn inspect(&self, _: &CanonicalPath) -> WorktreeInspection {
            unreachable!()
        }
        fn snapshot(&self, _: &CanonicalPath, _: &str) -> Result<Snapshot, GitError> {
            unreachable!()
        }
        fn remove_snapshotted(
            &self,
            _: &CanonicalPath,
            _: &CanonicalPath,
            _: &Snapshot,
            _: bool,
            _: &dyn Fn(&CanonicalPath) -> bool,
        ) -> Result<Retired, GitError> {
            unreachable!()
        }
        fn has_left_submodules(&self, _: &CanonicalPath, _: &CanonicalPath, _: bool) -> Known<bool> {
            unreachable!()
        }
        fn remove(
            &self,
            _: &CanonicalPath,
            _: &CanonicalPath,
            _: bool,
            _: &WorktreeInspection,
            _: &dyn Fn(&CanonicalPath) -> bool,
        ) -> Result<Retired, GitError> {
            unreachable!()
        }
        fn restore(&self, _: &CanonicalPath, _: &Path, _: Option<&str>, _: &Snapshot) -> Result<(), GitError> {
            unreachable!()
        }
        fn delete_ref(&self, _: &CanonicalPath, _: &str) -> Result<(), GitError> {
            unreachable!()
        }
        fn discard_kept(&self, _: &CanonicalPath, _: &Snapshot) -> Result<(), GitError> {
            unreachable!()
        }
    }

    fn project(id: &str, kind: ProjectKind, root: &str) -> Project {
        Project {
            id: ProjectId::new(id),
            name: id.to_owned(),
            kind,
            root: CanonicalPath::new(root).unwrap(),
            start_dir: None,
            base_ref: None,
            branch_prefix: None,
            group: None,
            forge: None,
            added_at: 0,
        }
    }

    fn workspace(id: &str, project: &str, path: &str, identity: Option<&str>, present: bool) -> Workspace {
        Workspace {
            id: WorkspaceId::new(id),
            project: ProjectId::new(project),
            name: id.to_owned(),
            path: CanonicalPath::new(path).unwrap(),
            branch: None,
            head: None,
            is_main: true,
            locked: false,
            present,
            ignores_case: false,
            identity: identity.map(str::to_owned),
            created_by_us: false,
            base_ref: None,
            port_base: None,
            pinned: false,
            note: String::new(),
            created_at: 0,
        }
    }

    fn owner_of(view: View, identities: &[(&str, &str)]) -> Arc<dyn WorkspaceOracle> {
        let files: Arc<dyn Files> = Arc::new(TestFiles(Arc::new(Mutex::new(
            identities.iter().map(|(path, id)| (PathBuf::from(path), (*id).to_owned())).collect(),
        ))));
        Arc::new(LiveOwner { view: Arc::new(RwLock::new(Arc::new(view))), git: Arc::new(TestGit), files })
    }

    fn plain_view(workspace: Workspace) -> View {
        View {
            projects: vec![project("plain", ProjectKind::Folder, "/w/notes")],
            workspaces: vec![workspace],
            ..View::default()
        }
    }

    #[test]
    fn given_plain_folder_workspace_when_asking_owner_then_present_and_current_identity_are_required() {
        // Given
        let present = plain_view(workspace("ws_notes", "plain", "/w/notes", Some("old"), true));
        let gone_view = plain_view(workspace("ws_notes", "plain", "/w/notes", Some("old"), false));

        // When
        let kept = owner_of(present, &[("/w/notes", "old")]).owner(Path::new("/w/notes/sub"));
        let replaced =
            owner_of(plain_view(workspace("ws_notes", "plain", "/w/notes", Some("old"), true)), &[("/w/notes", "new")])
                .owner(Path::new("/w/notes/sub"));
        let unknown = owner_of(plain_view(workspace("ws_notes", "plain", "/w/notes", Some("old"), true)), &[])
            .owner(Path::new("/w/notes/sub"));
        let gone = owner_of(gone_view, &[("/w/notes", "old")]).owner(Path::new("/w/notes/sub"));

        // Then
        assert_eq!(kept, Some(WorkspaceId::new("ws_notes")));
        assert_eq!(replaced, None);
        assert_eq!(unknown, None);
        assert_eq!(gone, None);
    }

    #[test]
    fn given_nested_registered_workspace_when_rechecking_cached_writer_owner_then_deeper_workspace_wins() {
        // Given
        let view = View {
            projects: vec![
                project("outer", ProjectKind::Folder, "/w/app"),
                project("inner", ProjectKind::Folder, "/w/app/web"),
            ],
            workspaces: vec![
                workspace("ws_outer", "outer", "/w/app", Some("outer_id"), true),
                workspace("ws_inner", "inner", "/w/app/web", Some("inner_id"), true),
            ],
            ..View::default()
        };
        let oracle = owner_of(view, &[("/w/app", "outer_id"), ("/w/app/web", "inner_id")]);
        let outer = WorkspaceId::new("ws_outer");
        let inner = WorkspaceId::new("ws_inner");

        // When
        let outer_elsewhere = oracle.still_owner(&outer, Path::new("/w/app/src"));
        let outer_nested = oracle.still_owner(&outer, Path::new("/w/app/web/src"));
        let inner_nested = oracle.still_owner(&inner, Path::new("/w/app/web/src"));

        // Then
        assert!(outer_elsewhere);
        assert!(!outer_nested);
        assert!(inner_nested);
    }

    #[test]
    fn given_harness_kinds_when_checking_idle_reporting_then_only_codex_needs_no_hooks() {
        // Given
        let cases = [
            (AgentKind::Claude, true, false),
            (AgentKind::Claude, false, true),
            (AgentKind::Grok, false, false),
            (AgentKind::Grok, false, true),
            (AgentKind::Opencode, true, true),
            (AgentKind::Codex, false, false),
        ];

        // When
        let allowed: Vec<bool> =
            cases.iter().map(|(kind, reporting, hooked)| reports_idle_at_start(*kind, *reporting, *hooked)).collect();

        // Then
        assert_eq!(allowed, [true, true, false, true, false, true]);
    }
}
