//! Ignored files in an archived worktree. git cannot store them, so those worth keeping stay on disk.

use std::io::{ErrorKind, Result};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use kw_core::git::{ChangeKind, Status};

/// Folders that installing or building brings back. They can hold gigabytes.
const REBUILDABLE: &[&str] = &[
    "node_modules",
    "bower_components",
    "target",
    "build",
    "dist",
    "out",
    "coverage",
    "__pycache__",
    "venv",
    ".venv",
    ".tox",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".parcel-cache",
    ".cache",
    ".gradle",
    ".zig-cache",
    "zig-cache",
    "zig-out",
    "Pods",
    "DerivedData",
];

/// Ignored files and folders, relative to the worktree.
#[derive(Debug, Default)]
pub(crate) struct Ignored {
    pub(crate) keep: Vec<PathBuf>,
    pub(crate) drop: Vec<PathBuf>,
}

impl Ignored {
    pub(crate) fn of(worktree: &Path, status: &Status) -> Self {
        let ignored = status.changes.iter().filter(|c| c.unstaged == Some(ChangeKind::Ignored));
        let (keep, drop) = ignored.map(|c| c.path.clone()).partition(|path| !is_rebuildable(worktree, path));
        Self { keep, drop }
    }
}

fn is_rebuildable(worktree: &Path, path: &Path) -> bool {
    let folder = path.as_os_str().as_bytes().ends_with(b"/");
    let known = path.file_name().is_some_and(|name| REBUILDABLE.iter().any(|known| name == *known));
    let name = path.file_name().map(OsStrExt::as_bytes).unwrap_or_default();
    // Somebody may have cloned a repository into it. What cannot be read is kept.
    (folder && known && !may_hold_repository(&worktree.join(path)).unwrap_or(true))
        || (!folder && (name == b".DS_Store" || name.ends_with(b".pyc")))
}

fn may_hold_repository(folder: &Path) -> Result<bool> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        // The type of a link is "link", so links are not followed.
        if entry.file_name() == ".git" || (entry.file_type()?.is_dir() && may_hold_repository(&entry.path())?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Deletes a folder except the paths in `keep`, given relative to it. False when something could not be deleted.
pub(crate) fn delete_except(folder: &Path, keep: &[PathBuf]) -> bool {
    if keep.is_empty() {
        return !matches!(std::fs::remove_dir_all(folder), Err(e) if e.kind() != ErrorKind::NotFound);
    }
    let Ok(entries) = std::fs::read_dir(folder) else { return false };
    let mut clean = true;
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name();
        let inside: Vec<_> =
            keep.iter().filter_map(|path| path.strip_prefix(&name).ok()).map(Path::to_path_buf).collect();
        if inside.iter().any(|rest| rest.as_os_str().is_empty()) {
            continue;
        }
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        clean &=
            if is_dir { delete_except(&entry.path(), &inside) } else { std::fs::remove_file(entry.path()).is_ok() };
    }
    clean
}

/// Moves everything in `from` into `to` and removes what is then empty. A file that exists on both sides is put next to
/// the other as `name.archived`, because a checkout hook may have created a fresh one.
pub(crate) fn merge(from: &Path, to: &Path) -> Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        match target.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => std::fs::rename(entry.path(), target)?,
            Err(e) => return Err(e),
            Ok(there) if there.is_dir() && entry.file_type()?.is_dir() => merge(&entry.path(), &target)?,
            Ok(_) => {
                let mut name = entry.file_name();
                name.push(".archived");
                let beside = to.join(name);
                if beside.symlink_metadata().is_ok() {
                    return Err(std::io::Error::new(ErrorKind::AlreadyExists, beside.display().to_string()));
                }
                std::fs::rename(entry.path(), beside)?;
            }
        }
    }
    std::fs::remove_dir(from)
}
