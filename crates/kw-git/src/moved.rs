//! Puts right what git keeps about a worktree whose folder has moved with the folder around it.

use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use kw_app::ports::GitError;
use kw_core::moving::{plain, rebased, way};

use crate::run::Invocation;
use crate::snapshot::io_failed;
use crate::{SystemGit, output_path, real, record_path};

/// Submodules can be in folders, and have submodules themselves.
const DEEPEST: usize = 12;
/// How `git config` ends when there is no such setting.
const UNSET: i32 = 1;

/// Folders of the submodules in a folder of git.
fn modules(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if depth == 0 || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        if path.join("HEAD").is_file() && path.join("config").is_file() {
            modules(&path.join("modules"), depth - 1, found);
            found.push(path);
        } else {
            modules(&path, depth - 1, found);
        }
    }
}

/// `git worktree repair` empties the file before it writes it. A `git worktree prune` that looks at it just then, which
/// also `git gc` runs, takes the worktree for broken and forgets it, however new it is.
fn replace(file: &Path, link: &Path) -> std::io::Result<()> {
    let new = file.with_extension(format!("new-{}", std::process::id()));
    let mut line = link.as_os_str().as_bytes().to_vec();
    line.push(b'\n');
    let write = || {
        let mut written = std::fs::File::create(&new)?;
        written.set_permissions(file.metadata()?.permissions())?;
        written.write_all(&line)?;
        written.sync_all()?;
        std::fs::rename(&new, file)
    };
    write().inspect_err(|_| {
        // Git does not look at it.
        let _ = std::fs::remove_file(&new);
    })
}

impl SystemGit {
    /// `worktree` was in one of the folders `from`, which is `to` now. Changes nothing when git knows it already, when its
    /// repository is not there, or when that has another worktree under the same name.
    pub fn follow_worktree(&self, worktree: &Path, from: &[&Path], to: &Path) -> Result<(), GitError> {
        let link = std::fs::read(worktree.join(".git")).unwrap_or_default();
        let Some(entry) = link.strip_prefix(b"gitdir: ").map(|path| worktree.join(output_path(path))) else {
            return Ok(());
        };
        let Ok(entry) = real(&entry) else { return Ok(()) };
        let entry = entry.as_path();
        let now = |path: &Path| from.iter().find_map(|from| rebased(path, from, to));
        let Ok(back) = std::fs::read(entry.join("gitdir")) else { return Ok(()) };
        let back = output_path(&back);
        let own = worktree.join(".git");
        if now(&plain(&entry.join(&back))).as_ref() == Some(&own) {
            let own = if back.is_absolute() { own } else { way(entry, &own) };
            replace(&entry.join("gitdir"), &own).map_err(|e| io_failed("tell git where a worktree is", e))?;
        }
        let mut submodules = Vec::new();
        modules(&entry.join("modules"), DEEPEST, &mut submodules);
        for submodule in submodules {
            self.follow_submodule(worktree, &submodule, &now)?;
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
        let file = folder.join("config");
        let ask = Invocation::read(worktree, &["config", "--null", "--file"]).arg(&file);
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
        let write = Invocation::write(worktree, &["config", "--file"]).arg(&file).args(&["core.worktree"]);
        self.ok(write.arg(&new)).map(drop)
    }
}
