//! Saves a working tree as two commits and brings it back. Never changes the user's index or working tree.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use kw_app::ports::{Git, GitError};
use kw_core::archive::{Archive, Snapshot};
use kw_core::path::CanonicalPath;

use crate::ignored::merge;
use crate::run::{Invocation, Output};
use crate::{SystemGit, text};

/// In the git folder of a restored worktree. Names the snapshot it came from.
const RESTORED: &str = "killerwhale-restored";

const IDENTITY: &[(&str, &str)] = &[
    ("GIT_AUTHOR_NAME", "killerwhale"),
    ("GIT_AUTHOR_EMAIL", "archive@killerwhale.invalid"),
    ("GIT_COMMITTER_NAME", "killerwhale"),
    ("GIT_COMMITTER_EMAIL", "archive@killerwhale.invalid"),
];

struct Trees {
    head: String,
    index: String,
    work: String,
}

/// A copy of the index, removed when done.
struct ScratchIndex(PathBuf);

impl Drop for ScratchIndex {
    fn drop(&mut self) {
        // A leftover is a file git never reads.
        let _ = std::fs::remove_file(&self.0);
    }
}

fn io_failed(what: &str, error: std::io::Error) -> GitError {
    GitError::Failed { command: "snapshot".into(), message: format!("{what}: {error}") }
}

impl SystemGit {
    fn scratch(&self, git_dir: &Path) -> Result<(tempfile::TempDir, ScratchIndex), GitError> {
        let scratch = tempfile::Builder::new().prefix("killerwhale-index-").tempdir_in(git_dir);
        let scratch = scratch.map_err(|e| io_failed("temporary index", e))?;
        let index = ScratchIndex(scratch.path().join("index"));
        Ok((scratch, index))
    }

    fn capture(&self, worktree: &Path) -> Result<Trees, GitError> {
        let head = self.commit_of(worktree, "HEAD")?;
        let head = head.ok_or_else(|| GitError::Refused("a branch without commits cannot be archived".into()))?;
        let dir = self.git_dir(worktree)?;
        let (_scratch, index) = self.scratch(&dir)?;
        match std::fs::copy(dir.join("index"), &index.0) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io_failed("copy index", e)),
            _ => {}
        }
        let staged = self.ok(Invocation::write(worktree, &["write-tree"]).env("GIT_INDEX_FILE", &index.0))?;
        let links = self.gitlinks(worktree, Some(&index.0))?;
        let add = ["-c", "core.fsync=all", "-c", "core.fsmonitor=false", "add", "--all", "--", ":/"];
        self.ok(Invocation::write(worktree, &add).env("GIT_INDEX_FILE", &index.0))?;
        if self.gitlinks(worktree, Some(&index.0))?.iter().any(|link| !links.contains(link)) {
            // A nested repository is stored as a commit id, not as its contents.
            return Err(GitError::Refused("another git repository inside this worktree cannot be archived".into()));
        }
        let work = self.ok(Invocation::write(worktree, &["write-tree"]).env("GIT_INDEX_FILE", &index.0))?;
        Ok(Trees { head, index: text(&staged), work: text(&work) })
    }

    fn commit_tree(&self, dir: &Path, tree: &str, parents: &[&str], message: &str) -> Result<String, GitError> {
        let mut call = Invocation::write(dir, &["-c", "core.fsync=all", "commit-tree", tree, "-m", message]);
        for parent in parents {
            call = call.arg("-p").arg(parent);
        }
        for (key, value) in IDENTITY {
            call = call.env(key, value);
        }
        self.ok(call).map(|out| text(&out))
    }

    pub(crate) fn take_snapshot(&self, worktree: &Path, ref_name: &str) -> Result<Snapshot, GitError> {
        let trees = self.capture(worktree)?;
        let index = self.commit_tree(worktree, &trees.index, &[&trees.head], "killerwhale: index")?;
        let work = self.commit_tree(worktree, &trees.work, &[&trees.head, &index], "killerwhale: archive")?;
        // An empty old value means "create only if absent".
        self.ok(Invocation::write(worktree, &["update-ref", ref_name, &work, ""]))?;
        Ok(Snapshot { head: trees.head, index, work })
    }

    pub(crate) fn matches_snapshot(&self, worktree: &Path, snapshot: &Snapshot) -> Result<bool, GitError> {
        let now = self.capture(worktree)?;
        let tree = |commit: &str| {
            let query = format!("{commit}^{{tree}}");
            self.ok(Invocation::read(worktree, &["rev-parse", "--verify", &query])).map(|out| text(&out))
        };
        Ok(now.head == snapshot.head && now.index == tree(&snapshot.index)? && now.work == tree(&snapshot.work)?)
    }

    pub(crate) fn restore_snapshot(
        &self,
        repo: &CanonicalPath,
        path: &Path,
        branch: Option<&str>,
        snapshot: &Snapshot,
    ) -> Result<(), GitError> {
        if path.symlink_metadata().is_err() {
            self.check_out(repo, path, branch, snapshot)?;
            self.fill(path, snapshot)?;
        } else if !self.is_restored(path, snapshot) {
            if !self.is_half_restored(repo, path, snapshot).unwrap_or(false) {
                return Err(GitError::Refused(format!("the restore location is already taken: {}", path.display())));
            }
            self.fill(path, snapshot)?;
        }
        match Archive::aside(path, snapshot).map(|aside| merge(&aside, path)) {
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(io_failed("bring back ignored files", e)),
            _ => Ok(()),
        }
    }

    fn check_out(
        &self,
        repo: &CanonicalPath,
        path: &Path,
        branch: Option<&str>,
        snapshot: &Snapshot,
    ) -> Result<(), GitError> {
        let in_use = self.worktrees(repo)?;
        let unchanged = |name: &&str| {
            let tip = self.commit_of(repo.as_path(), &format!("refs/heads/{name}"));
            matches!(tip, Ok(Some(tip)) if tip == snapshot.head)
                && in_use.iter().all(|w| w.branch.as_deref() != Some(*name))
        };
        let add = match branch.filter(unchanged) {
            Some(name) => Invocation::write(repo.as_path(), &["worktree", "add", "--"]).arg(path).arg(name),
            None => {
                Invocation::write(repo.as_path(), &["worktree", "add", "--detach", "--"]).arg(path).arg(&snapshot.head)
            }
        };
        if let Err(error) = self.ok(add) {
            // A failing post-checkout hook leaves a complete worktree.
            if !matches!(error, GitError::Failed { .. }) || !self.is_worktree(repo, path) {
                self.roll_back(repo, path);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Can be repeated when it fails.
    fn fill(&self, path: &Path, snapshot: &Snapshot) -> Result<(), GitError> {
        self.ok(Invocation::write(path, &["read-tree", "--reset", "-u", &snapshot.work]))?;
        self.ok(Invocation::write(path, &["read-tree", &snapshot.index]))?;
        // Only refreshes file times. It exits with 1 when files differ, so the result is ignored.
        self.call(Invocation::write(path, &["update-index", "-q", "--refresh"]))?;
        std::fs::write(self.git_dir(path)?.join(RESTORED), &snapshot.work).map_err(|e| io_failed("restore", e))
    }

    /// An earlier attempt got this far. Whatever was changed since then is the user's work.
    fn is_restored(&self, path: &Path, snapshot: &Snapshot) -> bool {
        let mark = self.git_dir(path).map(|dir| std::fs::read_to_string(dir.join(RESTORED)));
        matches!(mark, Ok(Ok(mark)) if mark == snapshot.work)
    }

    /// An earlier attempt was interrupted: every file there comes from the commit or the snapshot.
    fn is_half_restored(&self, repo: &CanonicalPath, path: &Path, snapshot: &Snapshot) -> Result<bool, GitError> {
        if !self.is_worktree(repo, path) || self.commit_of(path, "HEAD")?.as_ref() != Some(&snapshot.head) {
            return Ok(false);
        }
        let dir = self.git_dir(path)?;
        let foreign = |tree: &str| -> Result<HashSet<Vec<u8>>, GitError> {
            let (_scratch, index) = self.scratch(&dir)?;
            let git = |args: &[&str]| self.call(Invocation::write(path, args).env("GIT_INDEX_FILE", &index.0));
            let listed = |output: Output| {
                if output.success { Ok(output.stdout) } else { Err(GitError::Refused(output.stderr)) }
            };
            listed(git(&["read-tree", tree])?)?;
            // Exits with 1 when files differ.
            git(&["update-index", "-q", "--refresh"])?;
            let mut names = listed(git(&["diff-files", "--name-only", "-z", "--diff-filter=d"])?)?;
            names.extend(listed(git(&["ls-files", "--others", "--exclude-standard", "-z"])?)?);
            Ok(names.split(|b| *b == 0).filter(|name| !name.is_empty()).map(<[u8]>::to_vec).collect())
        };
        Ok(foreign(&snapshot.work)?.is_disjoint(&foreign(&snapshot.head)?))
    }
}
