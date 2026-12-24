//! Ignored files in an archived worktree. git cannot store them, so those worth keeping stay on disk.

use std::collections::{HashMap, HashSet};
use std::fs::{File, Metadata};
use std::io::{ErrorKind, Read, Result};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use kw_core::git::{ChangeKind, Status};

use crate::converted::{close_like, is_same_inode};

/// Folders that building and testing brings back, when they have the tag of a cache. Everything else stays, also
/// `node_modules`: nothing tells whether somebody has patched a package, and keeping it costs nothing but space.
const REBUILDABLE: &[&str] = &["target", ".tox", ".pytest_cache", ".mypy_cache", ".ruff_cache"];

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

fn is_rebuildable(worktree: &Path, path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default();
    if !path.as_os_str().as_bytes().ends_with(b"/") {
        return name == ".DS_Store" || name.as_bytes().ends_with(b".pyc");
    }
    let folder = worktree.join(path);
    // Somebody may have cloned a repository into it. What cannot be read is kept.
    REBUILDABLE.iter().any(|own| name == *own)
        && has_cache_tag(&folder)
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
    /// Folders that may go whatever happens in them.
    dropped: HashSet<(u64, u64)>,
}

fn identity(path: &Path) -> Result<(u64, u64)> {
    let meta = path.symlink_metadata()?;
    Ok((meta.dev(), meta.ino()))
}

impl Kept {
    /// Fails when one of `paths` cannot be found.
    pub(crate) fn find(folder: &Path, paths: &[PathBuf], dropped: &[PathBuf]) -> Result<Self> {
        let files = paths.iter().map(|path| identity(&folder.join(path))).collect::<Result<_>>()?;
        let dropped = dropped.iter().filter_map(|path| identity(&folder.join(path)).ok()).collect();
        Ok(Self { files, dropped })
    }
}

/// How every file was when the last look at a folder began. A program that has a file open can still save into it after
/// the folder was moved, and nobody else has that version.
pub(crate) struct Seen(HashMap<(u64, u64), Version>);

/// Time of the last change of the content, the same of anything else about the file, and its size. A program can set the
/// first one back, as some formatters do, but not the second one.
type Version = ([i64; 2], [i64; 2], u64);

impl Seen {
    pub(crate) fn of(folder: &Path) -> Self {
        let (mut seen, mut open) = (HashMap::new(), vec![folder.to_path_buf()]);
        while let Some(next) = open.pop() {
            // What cannot be read cannot be deleted either.
            for entry in std::fs::read_dir(next).into_iter().flatten().flatten() {
                match entry.metadata() {
                    Ok(meta) if meta.is_dir() => open.push(entry.path()),
                    Ok(meta) => drop(seen.insert((meta.dev(), meta.ino()), version(&meta))),
                    Err(_) => {}
                }
            }
        }
        Self(seen)
    }
}

fn version(meta: &Metadata) -> Version {
    ([meta.mtime(), meta.mtime_nsec()], [meta.ctime(), meta.ctime_nsec()], meta.len())
}

/// Deletes a folder except what is kept, and what has changed since `seen`. False when anything else than what is kept
/// stays: it could not be deleted, or was saved later.
pub(crate) fn delete_except(folder: &Path, kept: &Kept, seen: &Seen) -> bool {
    let is_done = |result: Result<()>| !matches!(result, Err(e) if e.kind() != ErrorKind::NotFound);
    let Ok(entries) = std::fs::read_dir(folder) else { return false };
    let mut clean = true;
    for entry in entries {
        let Ok(path) = entry.map(|entry| entry.path()) else { return false };
        // Not through a link: that is a file here.
        let Ok(meta) = path.symlink_metadata() else { continue };
        let own = (meta.dev(), meta.ino());
        if kept.files.contains(&own) {
            continue;
        }
        clean &= match meta.is_dir() {
            true if kept.dropped.contains(&own) => is_done(std::fs::remove_dir_all(&path)),
            true => delete_except(&path, kept, seen),
            false if seen.0.get(&own) != Some(&version(&meta)) => false,
            false => is_done(std::fs::remove_file(&path)),
        };
    }
    // It is not empty when something in it stays.
    let gone = std::fs::remove_dir(folder);
    clean && !matches!(gone, Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty))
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
            Ok(there) if there.is_dir() && entry.file_type()?.is_dir() => {
                close_like(&entry.path(), &target)?;
                merge(&entry.path(), &target)?;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_link_that_leads_out_of_a_folder_when_looking_at_its_files_then_nothing_outside_is_visited() {
        // Given
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("fix")).unwrap();
        std::fs::write(home.path().join("outside"), "x").unwrap();
        std::os::unix::fs::symlink("..", home.path().join("fix/up")).unwrap();

        // When
        let seen = Seen::of(&home.path().join("fix"));

        // Then
        assert_eq!(seen.0.keys().copied().collect::<Vec<_>>(), [identity(&home.path().join("fix/up")).unwrap()]);
    }

    /// A program that has a file open saves into it also after the folder was moved.
    #[test]
    fn given_files_saved_after_the_last_look_when_deleting_then_only_they_stay() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("fix");
        std::fs::create_dir_all(folder.join("packages/web")).unwrap();
        std::fs::create_dir_all(folder.join("target")).unwrap();
        let names =
            ["packages/web/saved.ts", "packages/web/same.ts", "packages/web/formatted.ts", "target/cache", "README.md"];
        names.iter().for_each(|name| std::fs::write(folder.join(name), "before").unwrap());
        let seen = Seen::of(&folder);
        let kept = Kept::find(&folder, &[], &[PathBuf::from("target/")]).unwrap();
        std::fs::write(folder.join("packages/web/saved.ts"), "after!").unwrap();
        std::fs::write(folder.join("packages/web/new.ts"), "new").unwrap();
        std::fs::write(folder.join("target/cache"), "after!").unwrap();
        let formatted = folder.join("packages/web/formatted.ts");
        let time = formatted.metadata().unwrap().modified().unwrap();
        std::fs::write(&formatted, "AFTER!").unwrap();
        File::options().write(true).open(&formatted).unwrap().set_modified(time).unwrap();

        // When
        let clean = delete_except(&folder, &kept, &seen);

        // Then
        let left = |folder: &Path| {
            let mut names: Vec<_> = folder.read_dir().unwrap().map(|entry| entry.unwrap().file_name()).collect();
            names.sort();
            names
        };
        assert!(!clean);
        assert_eq!(left(&folder), ["packages"]);
        assert_eq!(left(&folder.join("packages/web")), ["formatted.ts", "new.ts", "saved.ts"]);
    }
}
