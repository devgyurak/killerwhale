//! Ignored files in an archived worktree. git cannot store them, so those worth keeping stay on disk.

use std::collections::HashSet;
use std::fs::File;
use std::io::{ErrorKind, Read, Result};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use kw_core::git::{ChangeKind, Status};

use crate::converted::is_same_inode;

/// How a folder shows that a program made all of it and can do so again.
enum Proof {
    /// The tag of cache folders.
    Tag,
    /// One of these files, written at the end of the installation, and nothing that was changed after it: people patch
    /// packages in place.
    Installed(&'static [&'static str]),
}

/// Folders that installing or building brings back. Others stay, also `build`, `dist` and `venv`: a name alone does not tell
/// whether somebody has put something into them, and keeping them costs nothing but space.
const REBUILDABLE: &[(&str, Proof)] = &[
    ("node_modules", Proof::Installed(&[".package-lock.json", ".modules.yaml", ".yarn-integrity", ".yarn-state.yml"])),
    ("Pods", Proof::Installed(&["Manifest.lock"])),
    ("target", Proof::Tag),
    (".tox", Proof::Tag),
    (".pytest_cache", Proof::Tag),
    (".mypy_cache", Proof::Tag),
    (".ruff_cache", Proof::Tag),
];
/// Where tools keep what they made from the packages, long after the installation.
const PACKAGE_CACHES: &[&str] = &[".cache", ".vite", ".vite-temp"];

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

const CACHE_TAG: &str = "CACHEDIR.TAG";
/// How the file has to begin that marks a cache. An empty one may only be there to keep the folder out of backups.
const CACHE_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

fn has_cache_tag(folder: &Path) -> bool {
    let tag = folder.join(CACHE_TAG);
    let mut begin = [0; CACHE_SIGNATURE.len()];
    let is_file = tag.symlink_metadata().is_ok_and(|found| found.is_file());
    is_file && File::open(tag).and_then(|mut file| file.read_exact(&mut begin)).is_ok() && begin == CACHE_SIGNATURE
}

/// True when nothing in it is newer than the end of its installation.
fn is_as_installed(folder: &Path, records: &[&str]) -> Result<bool> {
    let changed = |path: &Path| path.symlink_metadata()?.modified();
    let Some(installed) = records.iter().find_map(|name| changed(&folder.join(name)).ok()) else { return Ok(false) };
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next)? {
            let entry = entry?;
            // The time of a folder says only that something was added or removed, which its files show, or that a tool has
            // made its own cache in it.
            if !entry.file_type()?.is_dir() {
                if changed(&entry.path())? > installed {
                    return Ok(false);
                }
            } else if next != folder || !PACKAGE_CACHES.iter().any(|name| entry.file_name() == *name) {
                open.push(entry.path());
            }
        }
    }
    Ok(true)
}

fn is_rebuildable(worktree: &Path, path: &Path) -> bool {
    let name = path.file_name().map(OsStrExt::as_bytes).unwrap_or_default();
    if !path.as_os_str().as_bytes().ends_with(b"/") {
        return name == b".DS_Store" || name.ends_with(b".pyc");
    }
    let folder = worktree.join(path);
    let is_proven = |proof: &Proof| match proof {
        Proof::Tag => has_cache_tag(&folder),
        Proof::Installed(records) => is_as_installed(&folder, records).unwrap_or(false),
    };
    REBUILDABLE.iter().any(|(own, proof)| own.as_bytes() == name && is_proven(proof))
        // Somebody may have cloned a repository into it. What cannot be read is kept.
        && !may_hold_repository(&folder).unwrap_or(true)
}

fn may_hold_repository(folder: &Path) -> Result<bool> {
    // A bare repository has these instead of `.git`.
    let mut parts = 0;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        parts += usize::from(["HEAD", "objects", "refs"].iter().any(|part| entry.file_name() == *part));
        // The type of a link is "link", so links are not followed.
        if entry.file_name() == ".git" || (entry.file_type()?.is_dir() && may_hold_repository(&entry.path())?) {
            return Ok(true);
        }
    }
    Ok(parts == 3)
}

/// Files that must survive, by what they are and not by name: git may spell a name differently than the disk does (macOS
/// has two forms of accented and Korean letters).
#[derive(Debug, Default)]
pub(crate) struct Kept {
    files: HashSet<(u64, u64)>,
    /// Folders that contain them.
    above: HashSet<(u64, u64)>,
}

fn identity(path: &Path) -> Result<(u64, u64)> {
    let meta = path.symlink_metadata()?;
    Ok((meta.dev(), meta.ino()))
}

impl Kept {
    /// Fails when one of them cannot be found.
    pub(crate) fn find(folder: &Path, paths: &[PathBuf]) -> Result<Self> {
        let mut kept = Self::default();
        for path in paths {
            kept.files.insert(identity(&folder.join(path))?);
            for parent in path.ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty()) {
                kept.above.insert(identity(&folder.join(parent))?);
            }
        }
        Ok(kept)
    }
}

/// Deletes a folder except what is kept. False when something could not be deleted.
pub(crate) fn delete_except(folder: &Path, kept: &Kept) -> bool {
    if kept.files.is_empty() {
        return !matches!(std::fs::remove_dir_all(folder), Err(e) if e.kind() != ErrorKind::NotFound);
    }
    let Ok(entries) = std::fs::read_dir(folder) else { return false };
    let mut clean = true;
    for entry in entries {
        let Ok(path) = entry.map(|entry| entry.path()) else { return false };
        let Ok(own) = identity(&path) else {
            clean = false;
            continue;
        };
        if kept.files.contains(&own) {
            continue;
        }
        // Not through a link: that is a file here.
        let is_dir = path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
        clean &= match (is_dir, kept.above.contains(&own)) {
            (true, true) => delete_except(&path, kept),
            (true, false) => std::fs::remove_dir_all(&path).is_ok(),
            (false, _) => std::fs::remove_file(&path).is_ok(),
        };
    }
    clean
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    let plain = |path: &Path| path.symlink_metadata().is_ok_and(|meta| meta.is_file());
    is_same_inode(a, b)
        || plain(a) && plain(b) && matches!((std::fs::read(a), std::fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

/// Moves everything in `from` into `to` and removes what is then empty. A file that exists on both sides is put next to
/// the other as `name.archived`, because somebody may have made a fresh one while the restore was interrupted.
pub(crate) fn merge(from: &Path, to: &Path) -> Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        match target.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => std::fs::rename(entry.path(), target)?,
            Err(e) => return Err(e),
            Ok(there) if there.is_dir() && entry.file_type()?.is_dir() => merge(&entry.path(), &target)?,
            Ok(_) => {
                if is_same_file(&entry.path(), &target) {
                    std::fs::remove_file(entry.path())?;
                    continue;
                }
                let beside = (1..).map(|number| {
                    let mut name = entry.file_name();
                    name.push(if number == 1 { ".archived".into() } else { format!(".archived-{number}") });
                    to.join(name)
                });
                let free = beside.into_iter().find(|path| path.symlink_metadata().is_err());
                std::fs::rename(entry.path(), free.unwrap_or(target))?;
            }
        }
    }
    std::fs::remove_dir(from)
}
