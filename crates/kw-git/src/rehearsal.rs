//! Merges worktrees in a folder of their own. All objects that come of it are written there, and git finds the others
//! through a link to the repository, which stays as it is.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use kw_app::ports::{GitError, Rehearsal, Rehearsals, Taken};
use kw_core::path::CanonicalPath;

use crate::converted::records;
use crate::run::{Invocation, Output};
use crate::snapshot::{IDENTITY, copy_with_time, io_failed};
use crate::{SystemGit, record_path, text};

/// New files that are larger are left out. They are data or something that was built, and would be copied at every look.
const LARGEST_NEW: u64 = 5 << 20;
/// All new files of a worktree together.
const MOST_NEW: u64 = 256 << 20;

struct Bench<'a> {
    git: &'a SystemGit,
    repo: PathBuf,
    /// Closed to others, because files that are closed to others get into it.
    folder: tempfile::TempDir,
}

fn failed(what: &'static str) -> impl Fn(std::io::Error) -> GitError {
    move |e| io_failed(what, e)
}

impl Rehearsals for SystemGit {
    fn open<'a>(&'a self, repo: &CanonicalPath) -> Result<Box<dyn Rehearsal + 'a>, GitError> {
        let folder =
            tempfile::Builder::new().prefix("killerwhale-merge-").tempdir().map_err(failed("temporary folder"))?;
        let info = folder.path().join("objects/info");
        std::fs::create_dir_all(&info).map_err(failed("temporary folder"))?;
        let objects = ["rev-parse", "--path-format=absolute", "--git-path", "objects"];
        let mut objects = crate::output_path(&self.ok(Invocation::read(repo.as_path(), &objects))?).into_os_string();
        objects.push("\n");
        std::fs::write(info.join("alternates"), objects.as_bytes()).map_err(failed("temporary folder"))?;
        Ok(Box::new(Bench { git: self, repo: repo.as_path().to_path_buf(), folder }))
    }
}

impl Bench<'_> {
    fn aside<'c>(&self, call: Invocation<'c>) -> Invocation<'c> {
        // What a partial clone does not have is not fetched for this.
        call.env("GIT_OBJECT_DIRECTORY", self.folder.path().join("objects")).env("GIT_NO_LAZY_FETCH", "1")
    }

    fn call(&self, call: Invocation<'_>) -> Result<Output, GitError> {
        self.git.call(self.aside(call))
    }

    fn ok(&self, call: Invocation<'_>) -> Result<Vec<u8>, GitError> {
        self.git.ok(self.aside(call))
    }

    fn commit(&self, dir: &Path, tree: &str, parents: &[&str]) -> Result<String, GitError> {
        let mut call = Invocation::read(dir, &["commit-tree", tree, "-m", "killerwhale: tried out"]);
        for parent in parents {
            call = call.arg("-p").arg(parent);
        }
        for (key, value) in IDENTITY {
            call = call.env(key, value);
        }
        self.ok(call).map(|out| text(&out))
    }

    /// New files that are not looked at: large ones, and other repositories, such as worktrees inside of this one.
    fn left_out(&self, worktree: &Path, index: &Path) -> Result<Vec<PathBuf>, GitError> {
        let new = ["ls-files", "--others", "--exclude-standard", "-z"];
        let new = self.ok(Invocation::read(worktree, &new).env("GIT_INDEX_FILE", index))?;
        let (mut left_out, mut sum) = (Vec::new(), 0_u64);
        for path in records(&new).map(record_path) {
            if path.as_os_str().as_bytes().ends_with(b"/") {
                left_out.push(path);
                continue;
            }
            // One that is gone by now is not new any more.
            let Ok(size) = worktree.join(&path).symlink_metadata().map(|file| file.len()) else { continue };
            if size > LARGEST_NEW { left_out.push(path) } else { sum += size }
        }
        if sum > MOST_NEW {
            return Err(GitError::Refused("too much in it is new and not ignored".into()));
        }
        Ok(left_out)
    }
}

impl Rehearsal for Bench<'_> {
    fn take(&self, worktree: &CanonicalPath) -> Result<Taken, GitError> {
        let worktree = worktree.as_path();
        let head = self.git.commit_of(worktree, "HEAD")?;
        let head = head.ok_or_else(|| GitError::Refused("its branch has no commit".into()))?;
        let scratch = tempfile::tempdir_in(self.folder.path()).map_err(failed("temporary index"))?;
        let index = scratch.path().join("index");
        match copy_with_time(&self.git.git_dir(worktree)?.join("index"), &index) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io_failed("copy index", e)),
            _ => {}
        }
        let mut wanted = b":/".to_vec();
        for path in self.left_out(worktree, &index)? {
            wanted.extend([b"\0:(top,exclude,literal)", path.as_os_str().as_bytes()].concat());
        }
        let list = scratch.path().join("paths");
        std::fs::write(&list, wanted).map_err(failed("list of files"))?;
        let mut add = vec!["-c", "core.fsmonitor=false", "-c", "core.looseCompression=0"];
        add.extend(["-c", "advice.addEmbeddedRepo=false", "add", "--all"]);
        // Without it git leaves out changed files that a sparse checkout does not show, and says nothing.
        if self.git.flag(worktree, "core.sparseCheckout")? == Some(true) {
            add.push("--sparse");
        }
        add.extend(["--pathspec-file-nul", "--pathspec-from-file"]);
        self.ok(Invocation::write(worktree, &add).arg(&list).env("GIT_INDEX_FILE", &index))?;
        let tree = text(&self.ok(Invocation::write(worktree, &["write-tree"]).env("GIT_INDEX_FILE", &index))?);
        let is_committed = tree == self.git.tree_of(worktree, &head)?;
        let commit = if is_committed { head.clone() } else { self.commit(worktree, &tree, &[&head])? };
        Ok(Taken { head, tree, commit })
    }

    fn commit_of(&self, name: &str) -> Result<Option<String>, GitError> {
        self.git.commit_of(&self.repo, name)
    }

    fn is_in(&self, commit: &str, later: &str) -> Result<bool, GitError> {
        let output = self.call(Invocation::read(&self.repo, &["merge-base", "--is-ancestor", commit, later]))?;
        match (output.success, output.stderr.is_empty()) {
            (is_in, true) => Ok(is_in),
            (_, false) => Err(GitError::Failed { command: "merge-base".into(), message: output.stderr }),
        }
    }

    fn merge(&self, ours: &str, theirs: &str) -> Result<Result<String, Vec<PathBuf>>, GitError> {
        let merge = ["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", ours, theirs];
        let output = self.call(Invocation::read(&self.repo, &merge))?;
        // The tree comes first, also when there are conflicts, and then the files with one.
        let mut found = records(&output.stdout);
        match found.next() {
            Some(tree) if output.success => self.commit(&self.repo, &text(tree), &[ours, theirs]).map(Ok),
            Some(_) if output.stderr.is_empty() => Ok(Err(found.map(record_path).collect())),
            _ if output.stderr.is_empty() || output.stderr.starts_with("usage") => {
                Err(GitError::Refused("this needs git 2.38 or newer".into()))
            }
            _ => Err(GitError::Failed { command: "merge-tree".into(), message: output.stderr }),
        }
    }

    fn changed(&self, base: &str, commit: &str) -> Result<u32, GitError> {
        let range = format!("{base}...{commit}");
        let names =
            self.ok(Invocation::read(&self.repo, &["diff", "--name-only", "-z", "--no-ext-diff", &range, "--"]))?;
        Ok(u32::try_from(records(&names).count()).unwrap_or(u32::MAX))
    }
}
