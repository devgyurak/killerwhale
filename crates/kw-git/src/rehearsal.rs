//! Merges worktrees in a folder of their own. All objects that come of it are written there, and git finds the others
//! through a link to the repository, which stays as it is.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use kw_app::ports::{GitError, Rehearsal, Rehearsals, Taken, WorkCopy};
use kw_core::evidence::Changed;
use kw_core::path::{CanonicalPath, FileName};

use crate::converted::records;
use crate::run::{Invocation, Output};
use crate::snapshot::{IDENTITY, copy_with_time, io_failed};
use crate::{SystemGit, record_path, text};

/// New files that are larger are left out. They are data or something that was built, and would be copied at every look.
const LARGEST_NEW: u64 = 5 << 20;
/// All new files of a worktree together.
const MOST_NEW: u64 = 256 << 20;
/// Changed files that are larger are not copied either. That they have changed is still seen.
const LARGEST_CHANGED: u64 = 32 << 20;
/// Settings with which git reads a worktree and writes only into our folder. The index has to be whole, because its parts
/// would go beside the real one. The filter of git-annex keeps what it is given in the repository, and a merge that
/// normalizes files runs all filters.
const ALOOF: &[&str] = &[
    "core.fsmonitor=false",
    "core.looseCompression=0",
    "core.splitIndex=false",
    "core.hooksPath=/dev/null",
    "advice.addEmbeddedRepo=false",
    "merge.renormalize=false",
    "filter.annex.clean=",
    "filter.annex.process=",
    "filter.annex.required=false",
];

/// New files that are not looked at: large ones, and other repositories, such as worktrees inside of this one. `new` lists
/// all that git does not ignore.
pub(crate) fn left_out(worktree: &Path, new: &[u8]) -> Result<Vec<PathBuf>, GitError> {
    let (mut left_out, mut sum) = (Vec::new(), 0_u64);
    for path in records(new).map(record_path) {
        if path.as_os_str().as_bytes().ends_with(b"/") {
            left_out.push(path);
            continue;
        }
        // One that is gone by now is not new any more.
        let Ok(size) = worktree.join(&path).symlink_metadata().map(|file| file.len()) else { continue };
        if size > LARGEST_NEW { left_out.push(path) } else { sum += size }
    }
    if sum > MOST_NEW {
        return Err(GitError::Refused("more than 256 MiB in it is new and not ignored".into()));
    }
    Ok(left_out)
}

/// Otherwise git would answer for a worktree around it. An empty folder of that name is nothing to git.
pub(crate) fn has_git(worktree: &Path) -> bool {
    let own = worktree.join(".git");
    own.symlink_metadata().is_ok_and(|own| !own.is_dir()) || own.join("HEAD").exists()
}

/// Which of the changed files are too large to be copied.
pub(crate) fn large_among(worktree: &Path, changed: &[u8]) -> Vec<PathBuf> {
    let is_large = |path: &PathBuf| {
        worktree.join(path).symlink_metadata().is_ok_and(|file| file.is_file() && file.len() > LARGEST_CHANGED)
    };
    records(changed).map(record_path).filter(is_large).collect()
}

/// Reads the output of `--name-status -z`. A renamed file has to be told as one that is gone and a new one.
pub(crate) fn name_status(output: &[u8]) -> Vec<Changed> {
    let mut names = records(output);
    let next = || {
        let (kind, path) = (names.next()?, names.next()?);
        Some(Changed { path: FileName(record_path(path)), is_gone: kind == b"D" })
    };
    std::iter::from_fn(next).collect()
}

/// Our folders begin with this.
const PREFIX: &str = "killerwhale-merge-";
/// An empty folder within ours.
const NOWHERE: &str = "nowhere";

struct Bench<'a> {
    git: &'a SystemGit,
    repo: PathBuf,
    /// The data of git that all worktrees share.
    common: PathBuf,
    /// Closed to others, because files that are closed to others get into it.
    folder: tempfile::TempDir,
}

pub(crate) fn failed(what: &'static str) -> impl Fn(std::io::Error) -> GitError {
    move |e| io_failed(what, e)
}

impl Rehearsals for SystemGit {
    fn open<'a>(&'a self, repo: &CanonicalPath) -> Result<Box<dyn Rehearsal + 'a>, GitError> {
        let place = self.bench.clone().unwrap_or_else(std::env::temp_dir);
        std::fs::create_dir_all(&place).map_err(failed("temporary folder"))?;
        let folder = tempfile::Builder::new().prefix(PREFIX).tempdir_in(&place);
        let folder = folder.map_err(failed("temporary folder"))?;
        let info = folder.path().join("objects/info");
        std::fs::create_dir_all(&info).map_err(failed("temporary folder"))?;
        std::fs::create_dir(folder.path().join(NOWHERE)).map_err(failed("temporary folder"))?;
        let common = self.common_dir(repo.as_path())?;
        let objects = ["rev-parse", "--path-format=absolute", "--git-path", "objects"];
        let mut objects = crate::output_path(&self.ok(Invocation::read(repo.as_path(), &objects))?).into_os_string();
        objects.push("\n");
        std::fs::write(info.join("alternates"), objects.as_bytes()).map_err(failed("temporary folder"))?;
        Ok(Box::new(Bench { git: self, repo: repo.as_path().to_path_buf(), common, folder }))
    }
}

impl SystemGit {
    /// Tries merges out in a folder of our own, and empties that: a process that was ended leaves things there.
    #[must_use]
    pub fn with_bench(self, folder: PathBuf) -> Self {
        let git = Self { bench: Some(folder), ..self };
        git.clear_bench();
        git
    }

    pub fn clear_bench(&self) {
        let entries = self.bench.iter().filter_map(|bench| std::fs::read_dir(bench).ok()).flatten().flatten();
        for entry in entries.filter(|entry| entry.file_name().as_encoded_bytes().starts_with(PREFIX.as_bytes())) {
            // What cannot be deleted now is tried again at the next start.
            unlock(&entry.path());
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

impl Bench<'_> {
    fn aloof<'c>(&self, mut call: Invocation<'c>) -> Invocation<'c> {
        for setting in ALOOF {
            call = call.args(&["-c", setting]);
        }
        // git-lfs keeps every version it is given, and what it has to say when it fails.
        let mut store = std::ffi::OsString::from("lfs.storage=");
        store.push(self.folder.path().join("lfs"));
        call.arg("-c").arg(store)
    }

    /// Something git does with the files of a worktree and an index of ours.
    fn with_index<'c>(&self, dir: &'c Path, index: &Path, command: &[&str]) -> Invocation<'c> {
        self.aloof(Invocation::write(dir, &[])).args(command).env("GIT_INDEX_FILE", index)
    }

    /// Changed files that are too large to be copied, with what stands for them: something else after each change.
    fn heavy(&self, worktree: &Path, index: &Path) -> Result<Vec<(PathBuf, String)>, GitError> {
        let changed = self.ok(self.with_index(worktree, index, &["diff-files", "--name-only", "-z"]))?;
        let mut heavy = Vec::new();
        for path in large_among(worktree, &changed) {
            if let Ok(file) = worktree.join(&path).symlink_metadata() {
                let mark = format!("{} {} {} {}\n", file.len(), file.ino(), file.mtime(), file.mtime_nsec());
                let mut write = self.with_index(worktree, index, &["hash-object", "-w", "--stdin"]);
                write.input = Some(mark.into_bytes());
                let blob = text(&self.ok(write)?);
                heavy.push((path, format!("{} {blob}\t", if file.mode() & 0o100 == 0 { "100644" } else { "100755" })));
            }
        }
        Ok(heavy)
    }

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
}

impl Rehearsal for Bench<'_> {
    fn take(&self, worktree: &CanonicalPath) -> Result<Taken, GitError> {
        let worktree = worktree.as_path();
        if !has_git(worktree) {
            return Err(GitError::Refused("it is no worktree of git any more".into()));
        }
        let head = self.git.commit_of(worktree, "HEAD")?;
        let head = head.ok_or_else(|| GitError::Refused("its branch has no commit".into()))?;
        let scratch = tempfile::tempdir_in(self.folder.path()).map_err(failed("temporary index"))?;
        let index = scratch.path().join("index");
        match copy_with_time(&self.git.git_dir(worktree)?.join("index"), &index) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io_failed("copy index", e)),
            _ => {}
        }
        let mut wanted = b":/".to_vec();
        let heavy = self.heavy(worktree, &index)?;
        let new = ["ls-files", "--others", "--exclude-standard", "-z"];
        let left_out = left_out(worktree, &self.ok(self.with_index(worktree, &index, &new))?)?;
        for path in left_out.iter().chain(heavy.iter().map(|(path, _)| path)) {
            wanted.extend([b"\0:(top,exclude,literal)", path.as_os_str().as_bytes()].concat());
        }
        let list = scratch.path().join("paths");
        std::fs::write(&list, wanted).map_err(failed("list of files"))?;
        let mut add = vec!["add", "--all"];
        // Without it git leaves out changed files that a sparse checkout does not show, and says nothing.
        if self.git.flag(worktree, "core.sparseCheckout")? == Some(true) {
            add.push("--sparse");
        }
        add.extend(["--pathspec-file-nul", "--pathspec-from-file"]);
        self.ok(self.with_index(worktree, &index, &add).arg(&list))?;
        if !heavy.is_empty() {
            let mut stand_in = self.with_index(worktree, &index, &["update-index", "-z", "--index-info"]);
            let lines =
                heavy.iter().map(|(path, entry)| [entry.as_bytes(), path.as_os_str().as_bytes(), b"\0"].concat());
            stand_in.input = Some(lines.collect::<Vec<_>>().concat());
            self.ok(stand_in)?;
        }
        let tree = text(&self.ok(self.with_index(worktree, &index, &["write-tree"]))?);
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
        // Programs that merge some kinds of files run where git runs, and leave things there. Git also reads the attributes
        // of files there, instead of those that belong to the commit.
        let nowhere = self.folder.path().join(NOWHERE);
        let call = self
            .aloof(Invocation::read(&nowhere, &[]))
            .args(&merge)
            .env("GIT_DIR", &self.common)
            .env("GIT_WORK_TREE", &nowhere);
        let call = call.env("GIT_INDEX_FILE", self.folder.path().join("no-index")).env("GIT_ATTR_SOURCE", ours);
        let output = self.call(call)?;
        // The tree comes first, also when there are conflicts, and then the files with one.
        let mut found = records(&output.stdout);
        match found.next() {
            Some(tree) if output.success => self.commit(&self.repo, &text(tree), &[ours, theirs]).map(Ok),
            // Such a program may have said something, too.
            Some(_) if output.code == Some(1) => Ok(Err(found.map(record_path).collect())),
            _ if output.stderr.is_empty() || output.stderr.starts_with("usage") => {
                Err(GitError::Refused("this needs git 2.38 or newer".into()))
            }
            _ => Err(GitError::Failed { command: "merge-tree".into(), message: output.stderr }),
        }
    }

    fn changes(&self, base: &str, commit: &str) -> Result<Vec<Changed>, GitError> {
        let range = format!("{base}...{commit}");
        let names = ["diff", "--name-status", "--no-renames", "-z", "--no-ext-diff", &range, "--"];
        let names = self.ok(Invocation::read(&self.repo, &names))?;
        Ok(name_status(&names))
    }

    fn fork_of(&self, one: &str, other: &str) -> Result<Option<String>, GitError> {
        let output = self.call(Invocation::read(&self.repo, &["merge-base", one, other]))?;
        match output.stderr.is_empty() {
            true => Ok(Some(text(&output.stdout)).filter(|commit| !commit.is_empty())),
            false => Err(GitError::Failed { command: "merge-base".into(), message: output.stderr }),
        }
    }

    fn copy<'s>(&'s self, commit: &str) -> Result<Box<dyn WorkCopy + 's>, GitError> {
        let folder = tempfile::Builder::new().prefix("copy-").tempdir_in(self.folder.path());
        let folder = folder.map_err(failed("temporary copy"))?;
        // Some tools look for the root of a repository above a folder, and take the first one.
        let format = text(&self.ok(Invocation::read(&self.repo, &["rev-parse", "--show-object-format"]))?);
        let init = ["init", "-q", "--template=", "--object-format", &format];
        self.git.ok(Invocation::write(folder.path(), &init))?;
        let mut objects = self.folder.path().join("objects").into_os_string();
        objects.push("\n");
        let info = folder.path().join(".git/objects/info");
        std::fs::create_dir_all(&info).map_err(failed("temporary copy"))?;
        std::fs::write(info.join("alternates"), objects.as_bytes()).map_err(failed("temporary copy"))?;
        let copy = Sandbox { git: self.git, folder };
        // Files of git-lfs stay what they are in git: they would be downloaded.
        copy.ok(&["checkout", "-q", "--detach", commit], &[])?;
        Ok(Box::new(copy))
    }
}

struct Sandbox<'a> {
    git: &'a SystemGit,
    folder: tempfile::TempDir,
}

/// Some tools close folders to everybody, and nothing in such a folder can be deleted.
fn unlock(folder: &Path) {
    let is_folder = |path: &Path| path.symlink_metadata().is_ok_and(|found| found.is_dir());
    if is_folder(folder) {
        // Where this fails, the folder stays.
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
        std::fs::read_dir(folder).into_iter().flatten().flatten().for_each(|entry| unlock(&entry.path()));
    }
}

impl Drop for Sandbox<'_> {
    fn drop(&mut self) {
        unlock(self.folder.path());
    }
}

impl Sandbox<'_> {
    /// `files` are paths from the top, taken as they are.
    fn ok(&self, command: &[&str], files: &[&Changed]) -> Result<(), GitError> {
        let mut args = vec!["-c", "core.hooksPath=/dev/null"];
        args.extend(command);
        let mut call = Invocation::write(self.folder.path(), &args).env("GIT_LFS_SKIP_SMUDGE", "1");
        let list = self.folder.path().join(".git/killerwhale-files");
        if !files.is_empty() {
            let paths = files.iter().map(|file| [b":(top,literal)", file.path.0.as_os_str().as_bytes()].concat());
            std::fs::write(&list, paths.collect::<Vec<_>>().join(&0)).map_err(failed("list of files"))?;
            call = call.arg("--pathspec-file-nul").arg("--pathspec-from-file").arg(&list);
        }
        self.git.ok(call).map(drop)
    }
}

impl WorkCopy for Sandbox<'_> {
    fn path(&self) -> &Path {
        self.folder.path()
    }

    fn take(&self, commit: &str, files: &[Changed]) -> Result<(), GitError> {
        let (gone, there): (Vec<_>, Vec<_>) = files.iter().partition(|file| file.is_gone);
        if !there.is_empty() {
            self.ok(&["checkout", "-q", commit], &there)?;
        }
        if !gone.is_empty() {
            self.ok(&["rm", "-q", "-f", "--ignore-unmatch"], &gone)?;
        }
        Ok(())
    }
}
