//! Finds what a user means by a short name.

use std::path::Path;

use kw_app::api::State;
use kw_app::ports::Files;
use kw_core::agent::Agent;
use kw_core::project::{Project, Workspace};
use kw_core::session::Session;
use kw_host::SystemFiles;

/// Characters needed after `ws_` and the like.
const SHORTEST_ID: usize = 4;

/// The one item `wanted` names. Exact matches win over the beginning of an id.
fn pick<'a, T>(
    what: &str,
    wanted: &str,
    items: &'a [T],
    id: impl Fn(&T) -> &str,
    names: impl Fn(&T) -> Vec<String>,
) -> Result<&'a T, String> {
    let exact: Vec<_> = items.iter().filter(|i| id(i) == wanted || names(i).iter().any(|n| n == wanted)).collect();
    // Only what cannot be a mistyped name: a wrong guess could remove somebody's worktree.
    let is_id = wanted.split_once('_').is_some_and(|(_, rest)| rest.len() >= SHORTEST_ID);
    let short = |item: &&T| is_id && id(item).starts_with(wanted);
    let found = if exact.is_empty() { items.iter().filter(short).collect() } else { exact };
    match found.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("no {what} matches `{wanted}`")),
        several => {
            let ids: Vec<_> = several.iter().map(|item| id(item)).collect();
            Err(format!("`{wanted}` matches several {what}s: {}", ids.join(", ")))
        }
    }
}

pub fn project<'a>(state: &'a State, wanted: &str) -> Result<&'a Project, String> {
    pick("project", wanted, &state.projects, |p| p.id.as_str(), |p| vec![p.name.clone(), p.root.to_string()])
}

/// The listed project whose own folder this is, however it is written, and even if it is gone.
pub fn project_at<'a>(state: &'a State, dir: &Path) -> Option<&'a Project> {
    let dir = SystemFiles.canonicalize_lossy(dir).ok()?;
    let ignores_case = |p: &Project| state.workspaces.iter().any(|w| w.project == p.id && w.ignores_case);
    state.projects.iter().find(|p| p.root.may_have_been(&dir, ignores_case(p)))
}

/// By id, branch, folder name or path. A path may be any folder inside the workspace.
pub fn workspace<'a>(state: &'a State, wanted: &str) -> Result<&'a Workspace, String> {
    let names = |w: &Workspace| {
        let folder = w.path.as_path().file_name().map(|name| name.to_string_lossy().into_owned());
        w.branch.iter().cloned().chain(folder).chain([w.path.to_string()]).collect()
    };
    let found = pick("worktree", wanted, &state.workspaces, |w| w.id.as_str(), names);
    let is_folder = found.is_err() && wanted.contains('/') && Path::new(wanted).is_dir();
    found.map_err(|why| if is_folder { format!("{why}; write `./{wanted}` for the folder") } else { why })
}

/// The listed worktree at a path, or around it, whose own folder is gone. The folder around that one is another worktree.
pub fn missing_at<'a>(state: &'a State, dir: &Path) -> Option<&'a Workspace> {
    let is_there = dir.exists();
    let dir = SystemFiles.canonicalize_lossy(dir).ok()?;
    // What is there now is no part of a worktree that is gone.
    let is_meant = |w: &&Workspace| match w.present {
        true => w.path.contains(&dir),
        false if is_there => w.path.may_have_been(&dir, w.ignores_case),
        false => w.path.may_have_contained(&dir, w.ignores_case),
    };
    let around = state.workspaces.iter().filter(is_meant);
    let nearest = around.max_by_key(|w| (w.path.as_path().components().count(), w.present))?;
    (!nearest.present).then_some(nearest)
}

pub fn session<'a>(state: &'a State, wanted: &str) -> Result<&'a Session, String> {
    pick("terminal", wanted, &state.sessions, |s| s.id.as_str(), |s| s.name.iter().cloned().collect())
}

/// By id, terminal, or kind. Agents in our terminals come first, then ended ones, then those in other applications, which
/// the user may have many of and which nothing can be sent to.
pub fn agent<'a>(state: &'a State, wanted: &str) -> Result<&'a Agent, String> {
    let names = |agent: &&Agent| {
        let session = state.sessions.iter().find(|s| Some(&s.id) == agent.session.as_ref());
        let terminal = session.into_iter().flat_map(|s| s.name.iter().cloned().chain([s.id.to_string()]));
        terminal.chain([agent.kind.id().to_owned()]).collect()
    };
    let (alive, ended): (Vec<_>, Vec<_>) = state.agents.iter().partition(|agent| agent.is_alive());
    let (ours, elsewhere): (Vec<_>, Vec<_>) = alive.into_iter().partition(|agent| agent.session.is_some());
    let mut nothing = None;
    for agents in [ours, ended, elsewhere] {
        match pick("agent", wanted, &agents, |a| a.id.as_str(), names) {
            // Several match, and picking one of them would be a guess.
            Err(e) if !e.starts_with("no ") => return Err(e),
            Err(e) => nothing = nothing.or(Some(e)),
            Ok(agent) => return Ok(agent),
        }
    }
    Err(nothing.unwrap_or_else(|| format!("no agent `{wanted}`")))
}

/// Written as a path. `feature/login` is not: it is a branch, whether there is one or not.
pub fn is_path(wanted: &str) -> bool {
    matches!(wanted, "." | "..") || ["/", "./", "../"].iter().any(|start| wanted.starts_with(start))
}
