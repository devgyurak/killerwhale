//! Finds what a user means by a short name.

use std::path::Path;

use kw_app::api::State;
use kw_core::project::{Project, Workspace};
use kw_core::session::Session;

/// The one item `wanted` names. Exact matches win over the beginning of an id.
fn pick<'a, T>(
    what: &str,
    wanted: &str,
    items: &'a [T],
    id: impl Fn(&T) -> &str,
    names: impl Fn(&T) -> Vec<String>,
) -> Result<&'a T, String> {
    let exact: Vec<_> = items.iter().filter(|i| id(i) == wanted || names(i).iter().any(|n| n == wanted)).collect();
    let short = |item: &&T| {
        id(item).split_once('_').is_some_and(|(_, rest)| rest.starts_with(wanted)) || id(item).starts_with(wanted)
    };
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

/// By id, branch, folder name or path. A path may be any folder inside the workspace.
pub fn workspace<'a>(state: &'a State, wanted: &str) -> Result<&'a Workspace, String> {
    let names = |w: &Workspace| {
        let folder = w.path.as_path().file_name().map(|name| name.to_string_lossy().into_owned());
        w.branch.iter().cloned().chain(folder).chain([w.path.to_string()]).collect()
    };
    pick("worktree", wanted, &state.workspaces, |w| w.id.as_str(), names)
}

pub fn session<'a>(state: &'a State, wanted: &str) -> Result<&'a Session, String> {
    pick("terminal", wanted, &state.sessions, |s| s.id.as_str(), |s| s.name.iter().cloned().collect())
}

/// Worth asking the daemon which workspace contains it.
pub fn is_path(wanted: &str) -> bool {
    wanted.contains('/') || matches!(wanted, "." | "..") || Path::new(wanted).is_absolute()
}
