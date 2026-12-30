//! Puts right what git keeps about a worktree whose folder has moved with the folder around it.

use std::fs::DirEntry;
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use kw_app::ports::GitError;
use kw_core::moving::{plain, rebased, way};

use crate::run::Invocation;
use crate::snapshot::io_failed;
use crate::{SystemGit, output_path, record_path};

/// Submodules can be in folders, and have submodules themselves.
const DEEPEST: usize = 12;
/// How `git config` ends when there is no such setting.
const UNSET: i32 = 1;

fn is_missing(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// What a folder has. Nothing when it is not there, but one that cannot be read is an error.
fn entries(folder: &Path) -> std::io::Result<Vec<DirEntry>> {
    match std::fs::read_dir(folder) {
        Ok(entries) => entries.collect(),
        Err(error) if is_missing(&error) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Folders of the submodules in a folder of git.
fn modules(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in entries(folder)? {
        let path = entry.path();
        if depth == 0 || !entry.file_type()?.is_dir() {
            continue;
        }
        if path.join("HEAD").is_file() && path.join("config").is_file() {
            modules(&path.join("modules"), depth - 1, found)?;
            found.push(path);
        } else {
            modules(&path, depth - 1, found)?;
        }
    }
    Ok(())
}

/// Where a repository keeps what it knows about `worktree`. None when it knows nothing. A repository that is not there may
/// be on a disk that is not there now, which is an error.
fn entry_of(worktree: &Path) -> std::io::Result<Option<PathBuf>> {
    let link = std::fs::read(worktree.join(".git"))?;
    let Some(entry) = link.strip_prefix(b"gitdir: ").map(|path| worktree.join(output_path(path))) else {
        return Ok(None);
    };
    match entry.canonicalize() {
        Ok(entry) => Ok(Some(entry)),
        // `<repository>/worktrees/<name>`
        Err(error) if is_missing(&error) && entry.ancestors().nth(2).is_some_and(Path::is_dir) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The `.git` of the worktree that an entry is for, as it is written there and as a whole path.
fn way_back(entry: &Path) -> std::io::Result<Option<(PathBuf, PathBuf)>> {
    match std::fs::read(entry.join("gitdir")) {
        Ok(back) => {
            let back = output_path(&back);
            let whole = plain(&entry.join(&back));
            Ok(Some((back, whole)))
        }
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_same(one: &Path, other: &Path) -> bool {
    one == other || one.canonicalize().is_ok_and(|one| other.canonicalize().is_ok_and(|other| one == other))
}

/// `git worktree repair` empties the file before it writes it. A `git worktree prune` that looks at it just then, which
/// also `git gc` runs, takes the worktree for broken and forgets it, however new it is. Nothing is changed when the file
/// does not say `known` any more: somebody has moved the worktree with git, which has no lock for that.
fn replace(file: &Path, known: &Path, link: &Path) -> std::io::Result<()> {
    let new = file.with_extension(format!("new-{}", std::process::id()));
    let mut line = link.as_os_str().as_bytes().to_vec();
    line.push(b'\n');
    let write = || {
        let mut written = std::fs::File::create(&new)?;
        written.set_permissions(file.metadata()?.permissions())?;
        written.write_all(&line)?;
        written.sync_all()?;
        // All that takes long is done before.
        if output_path(&std::fs::read(file)?) == known {
            std::fs::rename(&new, file)
        } else {
            std::fs::remove_file(&new)
        }
    };
    write().inspect_err(|_| {
        // Git does not look at it.
        let _ = std::fs::remove_file(&new);
    })
}

impl SystemGit {
    /// `worktree` was in one of the folders `from`, which is `to` now. So may others of its repository be, deeper in there.
    /// Changes nothing that git knows already, and nothing when the entry is that of another worktree. An error when it is
    /// not certain that all is done.
    pub fn follow_worktree(&self, worktree: &Path, from: &[&Path], to: &Path) -> Result<(), GitError> {
        let failed = |e| io_failed("look at what git knows about a worktree", e);
        let now = |path: &Path| from.iter().find_map(|from| rebased(path, from, to));
        let Some(entry) = entry_of(worktree).map_err(failed)? else { return Ok(()) };
        self.follow_entry(worktree, &entry, &now)?;
        for other in entries(entry.parent().unwrap_or(&entry)).map_err(failed)? {
            let other = other.path();
            let Some((_, back)) = way_back(&other).map_err(failed)? else { continue };
            let Some(tree) = now(&back)
                .filter(|own| !own.symlink_metadata().is_err_and(|e| is_missing(&e)))
                .and_then(|own| Some(own.parent()?.to_path_buf()))
            else {
                continue;
            };
            self.follow_entry(&tree, &other, &now)?;
        }
        Ok(())
    }

    fn follow_entry(
        &self,
        worktree: &Path,
        entry: &Path,
        now: &dyn Fn(&Path) -> Option<PathBuf>,
    ) -> Result<(), GitError> {
        let failed = |e| io_failed("tell git where a worktree is", e);
        let own = worktree.join(".git");
        let is_own = |back: &Path| now(back).is_some_and(|back| back == own) || is_same(back, &own);
        if !way_back(entry).map_err(failed)?.is_some_and(|(_, back)| is_own(&back)) {
            return Ok(());
        }
        let mut submodules = Vec::new();
        modules(&entry.join("modules"), DEEPEST, &mut submodules).map_err(failed)?;
        for submodule in submodules {
            self.follow_submodule(worktree, &submodule, now)?;
        }
        // Last, because a worktree that git knows under its new name counts as done.
        if let Some((written, back)) = way_back(entry).map_err(failed)?
            && now(&back).as_ref() == Some(&own)
        {
            let own = if written.is_absolute() { own } else { way(entry, &own) };
            replace(&entry.join("gitdir"), &written, &own).map_err(failed)?;
        }
        Ok(())
    }

    /// Without this git finds no working tree for them. In their own folder it does not
    /// even start, so it is asked in the `worktree`.
    fn follow_submodule(
        &self,
        worktree: &Path,
        folder: &Path,
        now: &dyn Fn(&Path) -> Option<PathBuf>,
    ) -> Result<(), GitError> {
        // The second one has it when only a part of the submodule is checked out.
        for name in ["config", "config.worktree"] {
            let file = folder.join(name);
            if file.is_file() {
                self.follow_setting(worktree, folder, &file, now)?;
            }
        }
        Ok(())
    }

    fn follow_setting(
        &self,
        worktree: &Path,
        folder: &Path,
        file: &Path,
        now: &dyn Fn(&Path) -> Option<PathBuf>,
    ) -> Result<(), GitError> {
        let ask = Invocation::read(worktree, &["config", "--null", "--file"]).arg(file);
        let output = self.call(ask.args(&["--get", "core.worktree"]))?;
        if output.code == Some(UNSET) {
            return Ok(());
        }
        if !output.success {
            return Err(GitError::Failed { command: "config".into(), message: output.stderr });
        }
        let place = record_path(output.stdout.strip_suffix(b"\0").unwrap_or(&output.stdout));
        let Some(new) = now(&plain(&folder.join(&place))) else { return Ok(()) };
        let new = if place.is_absolute() { new } else { way(folder, &new) };
        let write = Invocation::write(worktree, &["config", "--file"]).arg(file).args(&["core.worktree"]);
        self.ok(write.arg(&new)).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::as_we_have_read_it("/old/w/.git\n", "/new/w/.git\n")]
    #[case::moved_with_git_meanwhile("/elsewhere/w/.git\n", "/elsewhere/w/.git\n")]
    fn given_link_of_git_when_replacing_it_then_only_what_we_have_read_is_replaced(
        #[case] written: &str,
        #[case] expected: &str,
    ) {
        // Given
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("gitdir");
        std::fs::write(&file, written).unwrap();

        // When
        replace(&file, Path::new("/old/w/.git"), Path::new("/new/w/.git")).unwrap();

        // Then
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }
}
