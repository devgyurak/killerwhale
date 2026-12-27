//! Registers projects and creates, archives and removes workspaces.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kw_core::archive::Archive;
use kw_core::forge::Forge;
use kw_core::id::{ArchiveId, ProjectId, WorkspaceId};
use kw_core::name::{self, NameError};
use kw_core::path::CanonicalPath;
use kw_core::project::{self, Project, ProjectKind, SeenWorktree, Workspace};
use kw_core::removal::{self, Blocker, Known, RemovalFacts, RemovalMode};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::ports::{
    Change, Clock, Files, Git, GitError, Ids, LiveSessions, NewWorktree, RepoLocation, Retired, Store, StoreError,
    Unsaved, WorktreeInspection,
};

const PROJECT: &str = "project";
const WORKSPACE: &str = "workspace";
const ARCHIVE: &str = "archive";
/// How many numbered names to try on a collision. Same as Orca worktree-remote.ts.
const NAME_ATTEMPTS: u32 = 100;
/// How often worktrees are listed when the repository changes meanwhile. One that never rests has to be shown, too.
const LOOKS: u32 = 3;

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("cannot check path {}: {source}", path.display())]
    Path { path: PathBuf, source: std::io::Error },
    #[error("not a git repository: {}; add it as a folder project instead", .0.display())]
    NotARepository(PathBuf),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("a folder project cannot have worktrees")]
    FolderProject,
    #[error("no free name found for {0}")]
    NamesExhausted(String),
    #[error("{} is no longer the worktree it was; move it away, or take it off the list with `git worktree prune`", .0.display())]
    Replaced(PathBuf),
    #[error("nothing was removed: the worktree at {} was moved to {}; look at both, then try again", .from.display(), .to.display())]
    Moved { from: PathBuf, to: PathBuf },
    #[error("needs confirmation before removal: {0:?}")]
    Blocked(Vec<Blocker>),
    #[error("stored data is unreadable: {0}")]
    Corrupt(String),
}

/// Where a folder belongs. A folder that belongs nowhere is reported, never dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    Workspace(WorkspaceId),
    Unregistered { dir: CanonicalPath },
}

#[derive(Debug, Clone, Default)]
pub struct CreateWorktree {
    pub name: String,
    pub base: Option<String>,
    /// Fail on a name collision instead of appending a number.
    pub exact: bool,
}

/// What became of an archive.
#[derive(Debug)]
pub struct Restored {
    pub workspace: WorkspaceId,
    /// Folder with the files git could not store, if somebody has deleted it.
    pub missing: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct Removed {
    pub archive: Option<ArchiveId>,
    /// Folder that could not be deleted completely.
    pub leftover: Option<PathBuf>,
    /// Caches the archive does not have.
    pub dropped: Vec<PathBuf>,
    /// Merged branch that was deleted with the worktree.
    pub branch: Option<String>,
    /// New branch that holds the commits of a worktree without a branch.
    pub preserved: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RemovalPlan {
    pub facts: RemovalFacts,
    pub blockers: Vec<Blocker>,
    seen: WorktreeInspection,
}

#[derive(Clone)]
pub struct Ports {
    pub store: Arc<dyn Store>,
    pub git: Arc<dyn Git>,
    pub files: Arc<dyn Files>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn Ids>,
    pub sessions: Arc<dyn LiveSessions>,
    pub unsaved: Arc<dyn Unsaved>,
}

pub struct Workspaces {
    ports: Ports,
    /// Where new worktrees go.
    worktrees_dir: PathBuf,
    projects: Vec<Project>,
    workspaces: Vec<Workspace>,
    archives: Vec<Archive>,
    /// Places of worktrees that git is making right now.
    reserved: Vec<PathBuf>,
}

/// A worktree that git still has to make.
pub struct Reserved {
    project: ProjectId,
    repo: CanonicalPath,
    path: PathBuf,
    name: String,
    branch: String,
    base: String,
}

impl Reserved {
    pub fn new_worktree(&self) -> NewWorktree<'_> {
        NewWorktree { repo: &self.repo, path: &self.path, branch: &self.branch, base: &self.base }
    }
}

fn load<T: DeserializeOwned>(store: &dyn Store, kind: &str) -> Result<Vec<T>, WorkspaceError> {
    let corrupt = |id: &str, e: serde_json::Error| WorkspaceError::Corrupt(format!("{kind}/{id}: {e}"));
    store.load(kind)?.iter().map(|(id, json)| serde_json::from_str(json).map_err(|e| corrupt(id, e))).collect()
}

fn put<T: Serialize>(kind: &'static str, id: &str, value: &T) -> Result<Change, WorkspaceError> {
    let json = serde_json::to_string(value).map_err(|e| WorkspaceError::Corrupt(format!("{kind}/{id}: {e}")))?;
    Ok(Change::Put { kind, id: id.to_owned(), json })
}

/// The place of a project as it is written now, if somebody only changed how. The same name on macOS, in other letter case
/// for example, also when that is a folder above it. What a link there leads to is another folder.
fn respelled(files: &dyn Files, root: &CanonicalPath) -> Option<CanonicalPath> {
    let now = files.canonicalize(root.as_path()).ok()?;
    (now != *root && now.may_have_been(root, true)).then_some(now)
}

fn project_at<'a>(
    files: &dyn Files,
    projects: impl Iterator<Item = &'a Project> + Clone,
    root: &CanonicalPath,
) -> Option<&'a Project> {
    let mut same = projects.clone();
    same.find(|project| project.root == *root).or_else(|| {
        let mut others = projects.filter(|project| project.root.may_have_been(root, true));
        others.find(|project| respelled(files, &project.root).as_ref() == Some(root))
    })
}

/// The known project of a repository.
pub(crate) fn project_of<'a>(
    git: &dyn Git,
    files: &dyn Files,
    projects: &'a [Project],
    place: &RepoLocation,
) -> Option<&'a Project> {
    let mut known = projects.iter().filter(|project| project.kind == ProjectKind::Git);
    match &place.main_root {
        Some(root) => project_at(files, known, root),
        None => known.find(|p| git.locate(&p.root).is_ok_and(|other| other.common_dir == place.common_dir)),
    }
}

impl Workspaces {
    pub fn open(ports: Ports, worktrees_dir: PathBuf) -> Result<Self, WorkspaceError> {
        let store = ports.store.as_ref();
        let mut projects: Vec<Project> = load(store, PROJECT)?;
        projects.sort_by_key(|p| p.added_at);
        let (workspaces, archives) = (load(store, WORKSPACE)?, load(store, ARCHIVE)?);
        // Compared with the canonical paths of archives.
        let real = ports.files.canonicalize_lossy(&worktrees_dir);
        let real = real.map_err(|source| WorkspaceError::Path { path: worktrees_dir, source })?;
        let worktrees_dir = real.as_path().to_path_buf();
        Ok(Self { projects, workspaces, archives, ports, worktrees_dir, reserved: Vec::new() })
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn all(&self) -> &[Workspace] {
        &self.workspaces
    }

    pub fn archives(&self) -> &[Archive] {
        &self.archives
    }

    pub fn workspace(&self, id: &WorkspaceId) -> Result<&Workspace, WorkspaceError> {
        self.workspaces.iter().find(|w| w.id == *id).ok_or_else(|| WorkspaceError::NotFound(id.to_string()))
    }

    pub fn project(&self, id: &ProjectId) -> Result<&Project, WorkspaceError> {
        self.projects.iter().find(|p| p.id == *id).ok_or_else(|| WorkspaceError::NotFound(id.to_string()))
    }

    /// Adds a folder as a project of no group. One that is there already stays in its group.
    pub fn add_project(&mut self, path: &Path, as_folder: bool) -> Result<ProjectId, WorkspaceError> {
        self.add_project_to(path, as_folder, None)
    }

    /// Adds a folder as a project, in a group when there is one. Picking a subfolder or a linked worktree registers the
    /// whole repository and remembers the picked folder as the start location. Returns the existing project if there is one.
    pub fn add_project_to(
        &mut self,
        path: &Path,
        as_folder: bool,
        group: Option<&str>,
    ) -> Result<ProjectId, WorkspaceError> {
        let group = group.and_then(project::group_name);
        let id = self.put_project(path, as_folder, group.clone())?;
        if group.is_some() && self.project(&id)?.group != group {
            self.group_project(&id, group.as_deref())?;
        }
        Ok(id)
    }

    /// Returns the project of the folder, which is in the group only when it is new.
    fn put_project(
        &mut self,
        path: &Path,
        as_folder: bool,
        group: Option<String>,
    ) -> Result<ProjectId, WorkspaceError> {
        let dir = self.canonical(path)?;
        let (kind, root, start_dir) = if as_folder {
            (ProjectKind::Folder, dir.clone(), None)
        } else {
            let place = match self.ports.git.locate(&dir) {
                Err(GitError::NotARepository(_)) => return Err(WorkspaceError::NotARepository(path.to_path_buf())),
                other => other?,
            };
            let inside = place.toplevel.as_ref().and_then(|top| dir.relative_to(top));
            let known = || self.project_of(&place).map(|project| project.root.clone());
            let root = place.main_root.clone().or_else(known).ok_or_else(|| {
                let data = &place.common_dir;
                GitError::Refused(format!(
                    "the main folder of this repository cannot be found from here (its data is in {data}); add that folder"
                ))
            })?;
            (ProjectKind::Git, root, inside.filter(|p| !p.as_os_str().is_empty()))
        };
        // One project per root, or its folders would have two owners.
        let known = project_at(&*self.ports.files, self.projects.iter(), &root).map(|project| project.id.clone());
        if let Some(at) = self.projects.iter().position(|p| Some(&p.id) == known.as_ref()) {
            let old = &self.projects[at];
            // A folder can become a repository, but a repository is never treated as less.
            let kind = if old.kind == ProjectKind::Git { ProjectKind::Git } else { kind };
            let updated = Project { start_dir: start_dir.or_else(|| old.start_dir.clone()), kind, ..old.clone() };
            if updated != *old {
                self.ports.store.commit(&[put(PROJECT, updated.id.as_str(), &updated)?])?;
                self.projects[at] = updated;
            }
            let id = self.projects[at].id.clone();
            self.refresh(&id)?;
            return Ok(id);
        }
        // A worktree of a known repository, added as if it were a plain folder. The repository may not know it yet.
        let place = self.ports.git.locate(&root).ok();
        let repository = place.and_then(|place| self.project_of(&place));
        if let Some(id) = repository.map(|project| project.id.clone()) {
            self.refresh(&id)?;
        }
        if let Some(known) = self.workspaces.iter().find(|w| w.present && w.path == root) {
            return Ok(known.project.clone());
        }
        let project = Project {
            id: ProjectId::new(format!("{}_{}", ProjectId::PREFIX, self.ports.ids.fresh())),
            name: root.name().unwrap_or_else(|| root.to_string()),
            kind,
            root,
            start_dir,
            base_ref: None,
            branch_prefix: None,
            group,
            forge: None,
            added_at: self.ports.clock.now(),
        };
        let project = Project { forge: self.forge_of(&project), ..project };
        let found = self.scan(&project)?;
        let taken = self.taken_over(&project.id, &found);
        let found = self.adopted(&project.id, &taken, found);
        let mut changes = self.deleted(&taken);
        changes.push(put(PROJECT, project.id.as_str(), &project)?);
        for workspace in &found {
            changes.push(put(WORKSPACE, workspace.id.as_str(), workspace)?);
        }
        self.ports.store.commit(&changes)?;
        let id = project.id.clone();
        self.drop_projects(&taken);
        self.projects.push(project);
        self.workspaces.extend(found);
        Ok(id)
    }

    fn project_of(&self, place: &RepoLocation) -> Option<&Project> {
        project_of(&*self.ports.git, &*self.ports.files, &self.projects, place)
    }

    /// Folders added as projects of their own that turn out to be worktrees of this one. A folder has one owner, and that is
    /// its repository.
    fn taken_over(&self, by: &ProjectId, found: &[Workspace]) -> Vec<ProjectId> {
        let is_taken = |project: &&Project| {
            project.id != *by
                && project.kind == ProjectKind::Folder
                && found.iter().any(|w| w.present && self.is_at(&w.path, &project.root))
        };
        self.projects.iter().filter(is_taken).map(|project| project.id.clone()).collect()
    }

    fn is_at(&self, place: &CanonicalPath, root: &CanonicalPath) -> bool {
        place == root || place.may_have_been(root, true) && respelled(&*self.ports.files, root).as_ref() == Some(place)
    }

    /// The folders of these projects go on under their old ids, which their terminals, tabs, and unsaved text have.
    fn adopted(&self, by: &ProjectId, taken: &[ProjectId], mut found: Vec<Workspace>) -> Vec<Workspace> {
        let mut left = Vec::new();
        for old in self.workspaces.iter().filter(|w| taken.contains(&w.project)) {
            let is_new = |id: &WorkspaceId| self.workspaces.iter().all(|w| w.id != *id);
            match found.iter_mut().find(|w| w.present && is_new(&w.id) && self.is_at(&w.path, &old.path)) {
                Some(new) => {
                    (new.id, new.note) = (old.id.clone(), old.note.clone());
                    (new.pinned, new.created_at) = (old.pinned, old.created_at);
                }
                None => left.extend(self.with_unsaved(old).map(|old| Workspace { project: by.clone(), ..old })),
            }
        }
        found.extend(left);
        found
    }

    /// What was typed for it and not saved is nowhere else, so it stays, without a folder.
    fn with_unsaved(&self, old: &Workspace) -> Option<Workspace> {
        (self.ports.unsaved.count_in(&old.id) > 0).then(|| Workspace { present: false, ..old.clone() })
    }

    fn deleted(&self, projects: &[ProjectId]) -> Vec<Change> {
        let mut changes: Vec<_> =
            projects.iter().map(|id| Change::Delete { kind: PROJECT, id: id.to_string() }).collect();
        let theirs = self.workspaces.iter().filter(|w| projects.contains(&w.project));
        changes.extend(theirs.map(|w| Change::Delete { kind: WORKSPACE, id: w.id.to_string() }));
        changes
    }

    fn drop_projects(&mut self, projects: &[ProjectId]) {
        self.projects.retain(|p| !projects.contains(&p.id));
        self.workspaces.retain(|w| !projects.contains(&w.project));
    }

    /// Takes it off the list only. Files and worktrees are not touched, but what was typed and not saved is only here.
    pub fn forget_project(&mut self, id: &ProjectId, confirmed: &[Blocker]) -> Result<(), WorkspaceError> {
        let gone = [self.project(id)?.id.clone()];
        let has_unsaved = self.workspaces.iter().any(|w| w.project == *id && self.ports.unsaved.count_in(&w.id) > 0);
        if has_unsaved && !confirmed.contains(&Blocker::UnsavedFiles) {
            return Err(WorkspaceError::Blocked(vec![Blocker::UnsavedFiles]));
        }
        self.ports.store.commit(&self.deleted(&gone))?;
        self.drop_projects(&gone);
        Ok(())
    }

    /// What git told before stays when it does not answer.
    fn forge_of(&self, project: &Project) -> Option<Forge> {
        match project.kind {
            ProjectKind::Git => {
                self.ports.git.remotes(&project.root).map_or_else(|_| project.forge.clone(), |all| Forge::of(&all))
            }
            ProjectKind::Folder => None,
        }
    }

    /// Puts a project under a name, together with others that have the same one. A group is gone with its last project.
    pub fn group_project(&mut self, id: &ProjectId, group: Option<&str>) -> Result<(), WorkspaceError> {
        let project = Project { group: group.and_then(project::group_name), ..self.project(id)?.clone() };
        self.ports.store.commit(&[put(PROJECT, id.as_str(), &project)?])?;
        self.projects.iter_mut().filter(|p| p.id == *id).for_each(|p| *p = project.clone());
        Ok(())
    }

    /// Gives a group another name, which another group may have already, or takes all projects out of it.
    pub fn rename_group(&mut self, from: &str, to: Option<&str>) -> Result<(), WorkspaceError> {
        let to = to.and_then(project::group_name);
        let mut projects = self.projects.clone();
        projects.iter_mut().filter(|p| p.group.as_deref() == Some(from)).for_each(|p| p.group.clone_from(&to));
        let changed = projects.iter().zip(&self.projects).filter(|(new, old)| new != old);
        let changes = changed.map(|(new, _)| put(PROJECT, new.id.as_str(), new)).collect::<Result<Vec<_>, _>>()?;
        self.ports.store.commit(&changes)?;
        self.projects = projects;
        Ok(())
    }

    /// Matches git's current list. If git fails, the known list stays as it is.
    pub fn refresh(&mut self, id: &ProjectId) -> Result<(), WorkspaceError> {
        let known = self.project(id)?.clone();
        let mut project = known.clone();
        if let Some(root) = respelled(&*self.ports.files, &project.root) {
            project.root = root;
        }
        project.forge = self.forge_of(&project);
        let mut next = self.scan(&project)?;
        let before: Vec<_> = self.workspaces.iter().filter(|w| w.project == *id).cloned().collect();
        // Somebody removed the worktree without us. Another one may be in its place.
        let gone = before.iter().filter(|old| next.iter().all(|w| w.id != old.id));
        let kept: Vec<_> = gone.filter_map(|old| self.with_unsaved(old)).collect();
        next.extend(kept);
        let taken = self.taken_over(id, &next);
        let next = self.adopted(id, &taken, next);
        let mut changes = self.deleted(&taken);
        for old in before.iter().filter(|old| next.iter().all(|w| w.id != old.id)) {
            changes.push(Change::Delete { kind: WORKSPACE, id: old.id.to_string() });
        }
        for workspace in next.iter().filter(|w| !before.contains(w)) {
            changes.push(put(WORKSPACE, workspace.id.as_str(), workspace)?);
        }
        if project != known {
            changes.push(put(PROJECT, project.id.as_str(), &project)?);
        }
        if !changes.is_empty() {
            self.ports.store.commit(&changes)?;
        }
        self.projects.iter_mut().filter(|p| p.id == *id).for_each(|p| *p = project.clone());
        self.drop_projects(&taken);
        self.workspaces.retain(|w| w.project != *id);
        self.workspaces.extend(next);
        Ok(())
    }

    /// Git has said that something else is in the folders of these worktrees, while their own repository does not answer.
    pub fn mark_missing(&mut self, ids: &[WorkspaceId]) -> Result<(), WorkspaceError> {
        let mut gone: Vec<_> = self.workspaces.iter().filter(|w| ids.contains(&w.id)).cloned().collect();
        gone.iter_mut().for_each(|w| w.present = false);
        let changes: Vec<_> = gone.iter().map(|w| put(WORKSPACE, w.id.as_str(), w)).collect::<Result<_, _>>()?;
        self.ports.store.commit(&changes)?;
        self.workspaces.iter_mut().filter(|w| ids.contains(&w.id)).for_each(|w| w.present = false);
        Ok(())
    }

    /// Git names the worktrees, and only then can one look which folder is where. A worktree that is moved in between, with
    /// another one put in its place, would hand its id to that one.
    fn scan(&self, project: &Project) -> Result<Vec<Workspace>, WorkspaceError> {
        let stamp = || self.ports.git.stamp(&project.root);
        let mut before = stamp();
        let mut seen = self.look(project)?;
        for _ in 1..LOOKS {
            let now = stamp();
            if now == before {
                break;
            }
            before = now;
            seen = self.look(project)?;
        }
        let known = self.workspaces.iter().filter(|w| w.project == project.id).cloned().collect();
        let fresh = || WorkspaceId::new(format!("{}_{}", WorkspaceId::PREFIX, self.ports.ids.fresh()));
        Ok(project::reconcile(&project.id, known, seen, self.ports.clock.now(), fresh))
    }

    fn look(&self, project: &Project) -> Result<Vec<SeenWorktree>, WorkspaceError> {
        let listed = match project.kind {
            ProjectKind::Git => self.ports.git.worktrees(&project.root)?,
            ProjectKind::Folder => {
                let prunable = !self.ports.files.may_exist(project.root.as_path());
                vec![kw_core::git::ListedWorktree {
                    path: project.root.as_path().into(),
                    prunable,
                    ..Default::default()
                }]
            }
        };
        let mut seen = Vec::new();
        for (index, item) in listed.into_iter().enumerate() {
            // git does not look for the folder of a locked worktree. The folder may have been made again without the
            // file that makes it a worktree.
            let is_gone = item.locked && !self.ports.files.may_exist(&item.path.join(".git"));
            let listed = kw_core::git::ListedWorktree { prunable: item.prunable || is_gone, ..item };
            // A link in the place of a folder that is gone leads to something else.
            let path = match (listed.path.parent(), listed.path.file_name()) {
                (Some(parent), Some(name)) if listed.prunable => {
                    let parent = self.ports.files.canonicalize_lossy(parent);
                    parent.and_then(|dir| CanonicalPath::new(dir.as_path().join(name)).map_err(std::io::Error::other))
                }
                _ => self.ports.files.canonicalize_lossy(&listed.path),
            };
            let path = path.map_err(|source| WorkspaceError::Path { path: listed.path.clone(), source })?;
            let ignores_case = self.ports.files.ignores_case(path.as_path());
            let identity = if listed.prunable { None } else { self.ports.files.identity(path.as_path()) };
            seen.push(SeenWorktree { path, listed, is_main: index == 0, ignores_case, identity });
        }
        Ok(seen)
    }

    /// The workspace a folder belongs to. The same rule applies to roots, subfolders and subfolders of linked worktrees.
    pub fn owner_of(&self, dir: &Path) -> Result<Owner, WorkspaceError> {
        let canonical = self.ports.files.canonicalize_lossy(dir);
        let dir = canonical.map_err(|source| WorkspaceError::Path { path: dir.to_path_buf(), source })?;
        let found = project::owner(&dir, &self.workspaces).map(|w| &w.id);
        Ok(found.map_or_else(|| Owner::Unregistered { dir: dir.clone() }, |id| Owner::Workspace(id.clone())))
    }

    /// In one step, so nobody else can use `Workspaces` before git is done. The daemon takes `reserve` and `finish`.
    pub fn create_worktree(
        &mut self,
        project: &ProjectId,
        request: &CreateWorktree,
    ) -> Result<WorkspaceId, WorkspaceError> {
        let place = self.reserve(project, request)?;
        let made = self.ports.git.add_worktree(&place.new_worktree());
        self.finish(place, made)
    }

    /// Is git making a worktree right now?
    pub fn is_creating(&self) -> bool {
        !self.reserved.is_empty()
    }

    /// Chooses the place of a new worktree. git makes it without `Workspaces` being locked: the hook it runs then may ask
    /// us something, or start a terminal in the new worktree. `finish` has to follow.
    pub fn reserve(&mut self, project: &ProjectId, request: &CreateWorktree) -> Result<Reserved, WorkspaceError> {
        let project = self.project(project)?.clone();
        if project.kind == ProjectKind::Folder {
            return Err(WorkspaceError::FolderProject);
        }
        let (name, branch_name) = (name::sanitize(&request.name)?, name::sanitize_branch(&request.name)?);
        let base = match request.base.as_ref().or(project.base_ref.as_ref()) {
            Some(base) if base.starts_with('-') => return Err(NameError::BadBranch(base.clone()).into()),
            Some(base) => base.clone(),
            None => self.ports.git.default_base(&project.root)?,
        };
        let mut folder = name::sanitize(&project.name).unwrap_or_else(|_| project.id.to_string());
        if self.projects.iter().any(|p| p.name == project.name && p.id != project.id) {
            // Two repositories called `app` must not fight over names.
            folder = format!("{folder}-{}", project.id.as_str().rsplit('_').next().unwrap_or_default());
        }
        let parent = self.worktrees_dir.join(folder);
        self.ports
            .files
            .create_dir_all(&parent)
            .map_err(|source| WorkspaceError::Path { path: parent.clone(), source })?;
        let prefix = project.branch_prefix.as_deref().map(|p| p.trim_end_matches('/')).filter(|p| !p.is_empty());
        let attempts = if request.exact { 1 } else { NAME_ATTEMPTS };
        for (candidate, branch) in name::candidates(&name, attempts).zip(name::candidates(&branch_name, attempts)) {
            let branch = prefix.map_or_else(|| branch.clone(), |p| format!("{p}/{branch}"));
            name::check_branch(&branch)?;
            let path = parent.join(&candidate);
            // Archived locations stay reserved: restoring to the same path keeps the agents' history attached.
            let reserved =
                self.archives.iter().any(|a| a.workspace.path.as_path() == path) || self.reserved.contains(&path);
            if reserved || self.ports.files.may_exist(&path) || self.ports.git.branch_exists(&project.root, &branch)? {
                continue;
            }
            self.reserved.push(path.clone());
            return Ok(Reserved { project: project.id, repo: project.root, path, name: candidate, branch, base });
        }
        Err(WorkspaceError::NamesExhausted(name))
    }

    /// Registers a worktree that git has made.
    pub fn finish(&mut self, place: Reserved, made: Result<(), GitError>) -> Result<WorkspaceId, WorkspaceError> {
        self.reserved.retain(|path| *path != place.path);
        made?;
        let Reserved { project, path, name, base, .. } = place;
        let path = self.canonical(&path)?;
        self.refresh(&project)?;
        let used: Vec<u16> = self
            .workspaces
            .iter()
            .chain(self.archives.iter().map(|a| &a.workspace))
            .filter_map(|w| w.port_base)
            .collect();
        let at = self.workspaces.iter().position(|w| w.present && w.path == path);
        let at = at.ok_or_else(|| WorkspaceError::NotFound(path.to_string()))?;
        let updated = Workspace {
            name,
            created_by_us: true,
            base_ref: Some(base),
            port_base: project::free_port_block(used),
            ..self.workspaces[at].clone()
        };
        self.ports.store.commit(&[put(WORKSPACE, updated.id.as_str(), &updated)?])?;
        self.workspaces[at] = updated;
        Ok(self.workspaces[at].id.clone())
    }

    /// The user deleted the folder, and git only remembers it.
    fn is_gone(&self, workspace: &Workspace) -> bool {
        !workspace.present && !self.ports.files.may_exist(workspace.path.as_path())
    }

    /// Git does not know it any more, and it is only here for its unsaved text. Whatever is in its place by now is not it.
    fn is_forgotten(&self, workspace: &Workspace) -> Result<bool, WorkspaceError> {
        let is_known = || Ok(self.scan(self.project(&workspace.project)?)?.iter().any(|w| w.id == workspace.id));
        if workspace.present { Ok(false) } else { is_known().map(|is_known: bool| !is_known) }
    }

    pub fn plan_removal(&self, id: &WorkspaceId, mode: RemovalMode) -> Result<RemovalPlan, WorkspaceError> {
        let workspace = self.workspace(id)?;
        let project = self.project(&workspace.project)?;
        let is_gone = self.is_gone(workspace);
        let is_forgotten = self.is_forgotten(workspace)?;
        let missing = is_gone && !is_forgotten;
        let left_submodules = || match project.kind {
            ProjectKind::Git => {
                self.ports.git.has_left_submodules(&project.root, &workspace.path, workspace.ignores_case)
            }
            ProjectKind::Folder => Known::Yes(false),
        };
        let seen = if is_forgotten {
            WorktreeInspection {
                uncommitted: Known::Yes(0),
                orphan_commits: Known::Yes(0),
                unpushed_commits: Known::Yes(0),
                ignored_files: Known::Yes(0),
                operation_in_progress: Known::Yes(false),
                submodules: Known::Yes(false),
                hidden_changes: Known::Yes(false),
                digest: None,
            }
        } else if missing {
            WorktreeInspection {
                uncommitted: Known::Unknown,
                // Without the folder there is no telling whether its last commit is on some branch.
                orphan_commits: Known::Yes(u32::from(workspace.branch.is_none())),
                unpushed_commits: Known::Unknown,
                ignored_files: Known::Unknown,
                operation_in_progress: Known::Unknown,
                submodules: left_submodules(),
                hidden_changes: Known::Unknown,
                digest: None,
            }
        } else {
            if project.kind == ProjectKind::Git {
                let is_ours = match self.ports.git.locate(&workspace.path) {
                    Ok(place) => {
                        let owner = self.project_of(&place);
                        place.toplevel.as_ref() == Some(&workspace.path) && owner.is_some_and(|p| p.id == project.id)
                    }
                    Err(GitError::NotARepository(_)) => false,
                    Err(error) => return Err(error.into()),
                };
                if !is_ours {
                    return Err(WorkspaceError::Replaced(workspace.path.as_path().to_path_buf()));
                }
            }
            self.ports.git.inspect(&workspace.path)
        };
        // Another project may still know its folder by the name it had before it was renamed in letter case only.
        let holds = |other: &CanonicalPath| workspace.path.may_have_contained(other, workspace.ignores_case);
        let is_itself = |other: &CanonicalPath| workspace.path.may_have_been(other, workspace.ignores_case);
        let contains_other = !is_forgotten
            && (self.workspaces.iter().any(|w| w.id != *id && holds(&w.path))
                || self.projects.iter().any(|p| !is_itself(&p.root) && holds(&p.root)));
        let now = Workspace { present: !is_gone, ..workspace.clone() };
        let (live_sessions, outside_programs) = match self.ports.sessions.count_in(&now) {
            // They work in what has taken its place, which nobody touches.
            _ if is_forgotten && !is_gone => (Known::Yes(0), Known::Yes(0)),
            Known::Yes(working) => (Known::Yes(working.terminals), Known::Yes(working.outside)),
            Known::Unknown => (Known::Unknown, Known::Unknown),
        };
        let facts = RemovalFacts {
            is_main: workspace.is_main,
            is_folder_project: project.kind == ProjectKind::Folder,
            locked: workspace.locked,
            missing,
            contains_other_worktree: contains_other,
            live_sessions,
            outside_programs,
            uncommitted: seen.uncommitted,
            orphan_commits: seen.orphan_commits,
            unpushed_commits: seen.unpushed_commits,
            ignored_files: seen.ignored_files,
            operation_in_progress: seen.operation_in_progress,
            submodules: seen.submodules,
            hidden_changes: seen.hidden_changes,
            unsaved_files: self.ports.unsaved.count_in(id),
        };
        let blockers = removal::blockers(&facts, mode);
        Ok(RemovalPlan { facts, blockers, seen })
    }

    /// How it can be removed. An error when the user has not confirmed everything that would be lost, or when it is not
    /// where they have seen it.
    pub fn check_removal(
        &mut self,
        id: &WorkspaceId,
        seen: &Path,
        mode: RemovalMode,
        confirmed: &[Blocker],
    ) -> Result<(RemovalMode, RemovalPlan), WorkspaceError> {
        let project = self.workspace(id)?.project.clone();
        self.refresh(&project)?;
        let now = self.workspace(id)?.path.as_path();
        if now != seen {
            return Err(WorkspaceError::Moved { from: seen.to_path_buf(), to: now.to_path_buf() });
        }
        // There is nothing left to archive.
        let workspace = self.workspace(id)?;
        let has_nothing = self.is_gone(workspace) || self.is_forgotten(workspace)?;
        let mode = if has_nothing { RemovalMode::Delete } else { mode };
        let plan = self.plan_removal(id, mode)?;
        let left = removal::unresolved(&plan.blockers, confirmed);
        if left.is_empty() { Ok((mode, plan)) } else { Err(WorkspaceError::Blocked(left)) }
    }

    /// `confirmed` holds the reasons the user confirmed one by one. State is read again right before removal.
    pub fn remove(
        &mut self,
        id: &WorkspaceId,
        mode: RemovalMode,
        confirmed: &[Blocker],
    ) -> Result<Removed, WorkspaceError> {
        let seen = self.workspace(id)?.path.as_path().to_path_buf();
        self.remove_with(id, &seen, mode, confirmed, u32::MAX)
    }

    /// Same, but refuses when more than `terminals` run there. The user confirmed the end of those that were there, and
    /// another one may have come since.
    pub fn remove_with(
        &mut self,
        id: &WorkspaceId,
        seen: &Path,
        mode: RemovalMode,
        confirmed: &[Blocker],
        terminals: u32,
    ) -> Result<Removed, WorkspaceError> {
        let (mode, plan) = self.check_removal(id, seen, mode, confirmed)?;
        if matches!(plan.facts.live_sessions, Known::Yes(running) if running > terminals) {
            return Err(WorkspaceError::Blocked(vec![Blocker::LiveSessions]));
        }
        let project = self.workspace(id)?.project.clone();
        let workspace = self.workspace(id)?.clone();
        let root = self.project(&project)?.root.clone();
        let sessions = self.ports.sessions.clone();
        let expected = match plan.facts.live_sessions {
            Known::Yes(running) => running.min(terminals),
            Known::Unknown => 0,
        };
        let there = Workspace { present: true, ..workspace.clone() };
        let is_free = move |place: &CanonicalPath| {
            let now = sessions.count_in(&Workspace { path: place.clone(), ..there.clone() });
            matches!(now, Known::Yes(now) if now.outside == 0 && now.terminals <= expected)
        };
        let may_hide = plan.seen.hidden_changes == Known::Yes(true);
        let removed = match mode {
            // The user has given up what was left of it.
            _ if self.is_forgotten(&workspace)? => Removed::default(),
            RemovalMode::Archive => self.archive(&root, workspace, may_hide, &is_free)?,
            RemovalMode::Delete => {
                let (path, ignores_case) = (&workspace.path, workspace.ignores_case);
                let retired = self.ports.git.remove(&root, path, ignores_case, &plan.seen, &is_free)?;
                let Retired { leftover, branch, preserved, .. } = retired;
                Removed { leftover, branch, preserved, ..Removed::default() }
            }
        };
        self.ports.store.commit(&[Change::Delete { kind: WORKSPACE, id: id.to_string() }])?;
        self.workspaces.retain(|w| w.id != *id);
        Ok(removed)
    }

    /// `may_hide`: the user has confirmed that git does not see every change.
    fn archive(
        &mut self,
        root: &CanonicalPath,
        workspace: Workspace,
        may_hide: bool,
        is_free: &dyn Fn(&CanonicalPath) -> bool,
    ) -> Result<Removed, WorkspaceError> {
        let id = ArchiveId::new(format!("{}_{}", ArchiveId::PREFIX, self.ports.ids.fresh()));
        let ref_name = Archive::ref_name(&id);
        let snapshot = self.ports.git.snapshot(&workspace.path, &ref_name)?;
        let mut archive = Archive {
            id: id.clone(),
            repo: root.clone(),
            workspace,
            snapshot,
            archived_at: self.ports.clock.now(),
            kept: false,
        };
        // Record first: if saving failed after the removal, there would be no way back.
        self.ports.store.commit(&[put(ARCHIVE, id.as_str(), &archive)?])?;
        let path = &archive.workspace.path;
        match self.ports.git.remove_snapshotted(root, path, &archive.snapshot, may_hide, is_free) {
            Ok(Retired { leftover, kept, dropped, .. }) => {
                archive.kept = kept;
                self.ports.store.commit(&[put(ARCHIVE, id.as_str(), &archive)?])?;
                self.archives.push(archive);
                Ok(Removed { archive: Some(id), leftover, dropped, ..Removed::default() })
            }
            // The worktree is not where it belongs, so the copy stays.
            Err(error @ GitError::Stranded { .. }) => {
                self.archives.push(archive);
                Err(error.into())
            }
            Err(error) => {
                self.ports.store.commit(&[Change::Delete { kind: ARCHIVE, id: id.to_string() }])?;
                self.ports.git.delete_ref(root, &ref_name)?;
                Err(error.into())
            }
        }
    }

    /// Restores an archived workspace in its original place. The snapshot is dropped only after success.
    pub fn restore(&mut self, id: &ArchiveId) -> Result<Restored, WorkspaceError> {
        let at = self.archives.iter().position(|a| a.id == *id);
        let at = at.ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;
        let archive = self.archives[at].clone();
        let files = &*self.ports.files;
        // Both may be written differently by now.
        let root = respelled(files, &archive.repo).unwrap_or(archive.repo);
        let known = self.projects.iter().filter(|project| project.kind == ProjectKind::Git);
        let owner = project_at(files, known, &root);
        let owner = owner.ok_or_else(|| WorkspaceError::NotFound(format!("project {root}")))?;
        let mut old = Workspace { project: owner.id.clone(), ..archive.workspace };
        let now = files.canonicalize_lossy(old.path.as_path()).ok();
        old.path = now.filter(|now| now.may_have_been(&old.path, true)).unwrap_or(old.path);
        let exists = |path: &Path| files.may_exist(path);
        let kept = Archive::aside(old.path.as_path(), &archive.snapshot).filter(|_| archive.kept);
        // Once the worktree is there, an earlier attempt may have emptied the folder.
        let missing = kept.filter(|kept| !exists(kept) && !exists(old.path.as_path()));
        self.ports.git.restore(&root, old.path.as_path(), old.branch.as_deref(), &archive.snapshot)?;
        let mut changes = vec![Change::Delete { kind: ARCHIVE, id: id.to_string() }];
        changes.push(put(WORKSPACE, old.id.as_str(), &old)?);
        // A refresh in between has registered the folder under a new id. The old one keeps its history.
        let is_double = |w: &&Workspace| w.path == old.path && w.id != old.id && self.with_unsaved(w).is_none();
        let doubles: Vec<_> = self.workspaces.iter().filter(is_double).map(|w| w.id.clone()).collect();
        changes.extend(doubles.iter().map(|id| Change::Delete { kind: WORKSPACE, id: id.to_string() }));
        self.ports.store.commit(&changes)?;
        self.workspaces.retain(|w| w.id != old.id && !doubles.contains(&w.id));
        self.archives.remove(at);
        let (project, workspace) = (old.project.clone(), old.id.clone());
        self.workspaces.push(old);
        self.ports.git.delete_ref(&root, &Archive::ref_name(id))?;
        self.refresh(&project)?;
        Ok(Restored { workspace, missing })
    }

    /// Permanently deletes an archive.
    pub fn discard_archive(&mut self, id: &ArchiveId) -> Result<(), WorkspaceError> {
        let archive = self.archives.iter().find(|a| a.id == *id).cloned();
        let archive = archive.ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;
        // The snapshot is gone along with its repository. Keeping the record would reserve the place forever.
        if self.ports.files.may_exist(archive.repo.as_path()) {
            self.ports.git.delete_ref(&archive.repo, &Archive::ref_name(id))?;
        }
        self.ports.git.discard_kept(&archive.workspace.path, &archive.snapshot)?;
        self.ports.store.commit(&[Change::Delete { kind: ARCHIVE, id: id.to_string() }])?;
        self.archives.retain(|a| a.id != *id);
        Ok(())
    }

    fn canonical(&self, path: &Path) -> Result<CanonicalPath, WorkspaceError> {
        let result = self.ports.files.canonicalize(path);
        result.map_err(|source| WorkspaceError::Path { path: path.to_path_buf(), source })
    }
}
