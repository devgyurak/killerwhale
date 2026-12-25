//! Saves a working tree as two commits and brings it back. Never changes the user's index or working tree.

use std::collections::HashSet;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use kw_app::ports::{Git, GitError};
use kw_core::archive::{Archive, Folder, Snapshot, Sparse};
use kw_core::path::CanonicalPath;

use crate::converted::{mode_of, records};
use crate::ignored::merge;
use crate::run::{Invocation, Output};
use crate::{SystemGit, real_place, record_path, second_place, text};

/// In the git folder of a restored worktree. Names the snapshot it came from.
const RESTORED: &str = "killerwhale-restored";
/// In the common git folder, followed by the snapshot, while it is being restored. Holds the place it is restored to.
const RESTORING: &str = "killerwhale-restoring-";

/// In the folder with the kept files. Names the snapshot they belong to.
const KEPT: &str = ".killerwhale-kept";

pub(crate) const IDENTITY: &[(&str, &str)] = &[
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
pub(crate) struct ScratchIndex(PathBuf);

impl ScratchIndex {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchIndex {
    fn drop(&mut self) {
        // A leftover is a file git never reads.
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(crate) fn io_failed(what: &str, error: std::io::Error) -> GitError {
    GitError::Failed { command: "snapshot".into(), message: format!("{what}: {error}") }
}

/// git reads the contents of a file that is not older than the index, because size and time may be the same after an edit.
/// A copy with a newer time would make it skip that, and the edit would be missing from the snapshot.
pub(crate) fn copy_with_time(from: &Path, to: &Path) -> std::io::Result<()> {
    let time = from.symlink_metadata()?.modified()?;
    std::fs::copy(from, to)?;
    std::fs::File::options().write(true).open(to)?.set_modified(time)
}

fn folder_at(path: &Path) -> std::io::Result<Folder> {
    let found = path.symlink_metadata()?;
    let created = found.created().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    let created = created.and_then(|time| u64::try_from(time.as_nanos()).ok());
    Ok(Folder { inode: found.ino(), created, mode: found.mode() & 0o7777 })
}

/// Marks the folder with the kept files as that of the archive.
pub(crate) fn mark_kept(aside: &Path, snapshot: &Snapshot) {
    // Without it the folder is still known, as long as it is not a copy. A file of the user may have that name.
    let mark = std::fs::File::options().write(true).create_new(true).open(aside.join(KEPT));
    let _ = mark.and_then(|mut mark| mark.write_all(snapshot.work.as_bytes()));
}

fn is_marked(place: &Path, snapshot: &Snapshot) -> bool {
    std::fs::read_to_string(place.join(KEPT)).is_ok_and(|work| work == snapshot.work)
}

/// Is it the folder of the archived worktree, and not one that somebody made there since then?
pub(crate) fn is_left_by(place: &Path, snapshot: &Snapshot) -> bool {
    if is_marked(place, snapshot) {
        return true;
    }
    let same = |now: Folder, then: Folder| (now.inode, now.created) == (then.inode, then.created);
    match (folder_at(place), snapshot.folder) {
        // Without a time it may be another folder that got the same number.
        (Ok(now), Some(then)) => then.created.is_some() && same(now, then),
        _ => false,
    }
}

fn set_mode(folder: &Path, mode: u32) -> Result<(), GitError> {
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).map_err(|e| io_failed("restore", e))
}

impl SystemGit {
    pub(crate) fn scratch(&self, git_dir: &Path) -> Result<(tempfile::TempDir, ScratchIndex), GitError> {
        let scratch = tempfile::Builder::new().prefix("killerwhale-index-").tempdir_in(git_dir);
        let scratch = scratch.map_err(|e| io_failed("temporary index", e))?;
        let index = ScratchIndex(scratch.path().join("index"));
        Ok((scratch, index))
    }

    /// A copy of the index of a worktree.
    pub(crate) fn scratch_index(&self, worktree: &Path) -> Result<(tempfile::TempDir, ScratchIndex), GitError> {
        let dir = self.git_dir(worktree)?;
        let (scratch, index) = self.scratch(&dir)?;
        match copy_with_time(&dir.join("index"), &index.0) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_failed("copy index", e)),
            _ => Ok((scratch, index)),
        }
    }

    /// `mode`: see `private`.
    fn capture(&self, worktree: &Path, mode: u32) -> Result<Trees, GitError> {
        let head = self.commit_of(worktree, "HEAD")?;
        let head = head.ok_or_else(|| GitError::Refused("a branch without commits cannot be archived".into()))?;
        let (scratch, index) = self.scratch_index(worktree)?;
        let time = index.0.symlink_metadata().and_then(|index| index.modified()).ok();
        let staged = self.ok(Invocation::write(worktree, &["write-tree"]).env("GIT_INDEX_FILE", &index.0))?;
        // It may write the index anew. With another time git would read other files again than for the last snapshot, and
        // two of the same files could differ.
        if let Some(time) = time {
            let index = std::fs::File::options().write(true).open(&index.0);
            index.and_then(|index| index.set_modified(time)).map_err(|e| io_failed("temporary index", e))?;
        }
        let links = self.gitlinks(worktree, Some(&index.0))?;
        // Without `--sparse` git leaves out changed files that a sparse checkout does not show, and says nothing.
        let is_sparse = self.flag(worktree, "core.sparseCheckout")? == Some(true);
        let all: &[&str] = if is_sparse { &["add", "--all", "--sparse"] } else { &["add", "--all"] };
        // The archive keeps the private ones as they are, in the folder of the worktree.
        let mut wanted = b":/".to_vec();
        for path in self.private(worktree, &index.0, mode)? {
            wanted.extend([b"\0:(top,exclude,literal)", path.as_os_str().as_encoded_bytes()].concat());
        }
        let list = scratch.path().join("paths");
        std::fs::write(&list, wanted).map_err(|e| io_failed("list of files", e))?;
        let from = ["--pathspec-file-nul", "--pathspec-from-file"];
        let add = [&["-c", "core.fsync=all", "-c", "core.fsmonitor=false"], all, &from].concat();
        self.ok(Invocation::write(worktree, &add).arg(&list).env("GIT_INDEX_FILE", &index.0))?;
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
        let trees = self.capture(worktree, mode_of(worktree)?)?;
        let index = self.commit_tree(worktree, &trees.index, &[&trees.head], "killerwhale: index")?;
        let work = self.commit_tree(worktree, &trees.work, &[&trees.head, &index], "killerwhale: archive")?;
        // An empty old value means "create only if absent".
        self.ok(Invocation::write(worktree, &["update-ref", ref_name, &work, ""]))?;
        let folder = folder_at(worktree).map_err(|e| io_failed("read the folder", e))?;
        Ok(Snapshot { head: trees.head, index, work, sparse: self.sparse_of(worktree)?, folder: Some(folder) })
    }

    /// A setting of git that is on or off. None when it is not set.
    pub(crate) fn flag(&self, dir: &Path, name: &str) -> Result<Option<bool>, GitError> {
        let value = self.call(Invocation::read(dir, &["config", "--type=bool", "--get", name]))?;
        Ok(value.success.then(|| text(&value.stdout) == "true"))
    }

    fn sparse_file(&self, worktree: &Path) -> Result<PathBuf, GitError> {
        Ok(self.git_dir(worktree)?.join("info/sparse-checkout"))
    }

    fn sparse_of(&self, worktree: &Path) -> Result<Option<Sparse>, GitError> {
        if self.flag(worktree, "core.sparseCheckout")? != Some(true) {
            return Ok(None);
        }
        match std::fs::read_to_string(self.sparse_file(worktree)?) {
            Ok(patterns) => {
                let cone = self.flag(worktree, "core.sparseCheckoutCone")? == Some(true);
                Ok(Some(Sparse { patterns, cone }))
            }
            // Without patterns git shows everything.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_failed("patterns of the sparse checkout", e)),
        }
    }

    /// A new worktree takes over what the main one shows, which may be less than the archived one did.
    fn restore_sparse(&self, worktree: &Path, sparse: Option<&Sparse>) -> Result<(), GitError> {
        let is_on = self.flag(worktree, "core.sparseCheckout")? == Some(true);
        let set = |name: &str, on: bool| {
            self.ok(Invocation::write(worktree, &["config", "--worktree", name, if on { "true" } else { "false" }]))
        };
        match sparse {
            None if is_on => set("core.sparseCheckout", false).map(drop),
            None => Ok(()),
            Some(sparse) => {
                let file = self.sparse_file(worktree)?;
                let written = file.parent().map_or(Ok(()), std::fs::create_dir_all);
                let written = written.and_then(|()| std::fs::write(&file, &sparse.patterns));
                written.map_err(|e| io_failed("patterns of the sparse checkout", e))?;
                set("core.sparseCheckoutCone", sparse.cone)?;
                set("core.sparseCheckout", true).map(drop)
            }
        }
    }

    pub(crate) fn matches_snapshot(&self, worktree: &Path, snapshot: &Snapshot) -> Result<bool, GitError> {
        let now = self.capture(worktree, mode_of(worktree)?)?;
        let (index, work) = (self.tree_of(worktree, &snapshot.index)?, self.tree_of(worktree, &snapshot.work)?);
        Ok(now.head == snapshot.head && now.index == index && now.work == work)
    }

    /// Is everything there that the snapshot has? A hook, or whoever works there already, may have added more.
    fn has_all_of(&self, worktree: &Path, aside: &Path, snapshot: &Snapshot) -> Result<bool, GitError> {
        let now = self.capture(worktree, snapshot.folder.map_or(0o755, |folder| folder.mode))?;
        if now.head != snapshot.head || now.index != self.tree_of(worktree, &snapshot.index)? {
            return Ok(false);
        }
        let compare = ["diff-tree", "-r", "-z", "--no-renames", "--diff-filter=a", "--name-only"];
        let differing = self.ok(Invocation::read(worktree, &compare).arg(&snapshot.work).arg(&now.work))?;
        for path in records(&differing).map(record_path) {
            // Storing a file again can change it, when it was stored before its rules were made. The file itself counts.
            if !self.is_as_archived(worktree, aside, &path, &[&snapshot.work])? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(crate) fn tree_of(&self, dir: &Path, commit: &str) -> Result<String, GitError> {
        let query = format!("{commit}^{{tree}}");
        self.ok(Invocation::read(dir, &["rev-parse", "--verify", &query])).map(|out| text(&out))
    }

    pub(crate) fn restore_snapshot(
        &self,
        repo: &CanonicalPath,
        path: &Path,
        branch: Option<&str>,
        snapshot: &Snapshot,
    ) -> Result<(), GitError> {
        let started = self.common_dir(repo.as_path())?.join(format!("{RESTORING}{}", snapshot.work));
        let place = path.as_os_str().as_encoded_bytes();
        let aside = Archive::aside(path, snapshot).ok_or_else(|| GitError::Refused("not a worktree".into()))?;
        let second = second_place(&aside);
        if aside.symlink_metadata().is_err() && is_left_by(&second, snapshot) {
            std::fs::rename(&second, &aside).map_err(|e| io_failed("kept files", e))?;
        }
        if aside.symlink_metadata().is_ok() && !is_left_by(&aside, snapshot) {
            let message = "is not the folder the archive left there. Move it away to restore without it";
            return Err(GitError::Refused(format!("{} {message}", aside.display())));
        }
        if self.put_back(repo.as_path(), path, &aside, snapshot)? {
            return Ok(());
        }
        if path.symlink_metadata().is_err() {
            std::fs::write(&started, place).map_err(|e| io_failed("restore", e))?;
            let made = self.check_out(repo, path, branch, snapshot);
            if made.is_err() && path.symlink_metadata().is_err() {
                // Without the note a later attempt is only more careful.
                let _ = std::fs::remove_file(&started);
            }
            made?;
            self.fill(path, &aside, snapshot)?;
        } else if !self.is_restored(path, snapshot) {
            // Without our note somebody else made this worktree, and what is missing there was deleted on purpose.
            let is_ours = std::fs::read(&started).is_ok_and(|noted| noted == place);
            if !is_ours || !self.is_half_restored(repo, path, branch, &aside, snapshot).unwrap_or(false) {
                return Err(GitError::Refused(format!("the restore location is already taken: {}", path.display())));
            }
            self.fill(path, &aside, snapshot)?;
        }
        if started.symlink_metadata().is_ok() {
            snapshot.folder.map_or(Ok(()), |folder| set_mode(path, folder.mode))?;
        }
        // From here on the mark in the worktree counts.
        let _ = std::fs::remove_file(&started);
        if is_marked(&aside, snapshot) {
            let _ = std::fs::remove_file(aside.join(KEPT));
        }
        match merge(&aside, path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_failed("bring back ignored files", e)),
            _ => Ok(()),
        }
    }

    /// The removal was cut off after the worktree was moved and before git forgot it, so all of it is still there.
    fn put_back(&self, repo: &Path, path: &Path, aside: &Path, snapshot: &Snapshot) -> Result<bool, GitError> {
        if path.symlink_metadata().is_ok() || aside.join(".git").symlink_metadata().is_err() {
            return Ok(false);
        }
        // git may have noticed the move. An entry of the same name can also be that of another worktree by now.
        let is_own = |entry: &Path| {
            let link = std::fs::read(entry.join("gitdir")).unwrap_or_default();
            let link = entry.join(crate::output_path(&link));
            [path, aside].iter().any(|place| link.parent().and_then(real_place) == real_place(place))
        };
        let is_whole = self.registration(repo, aside).is_ok_and(|entry| is_own(&entry))
            && self.commit_of(aside, "HEAD")?.as_ref() == Some(&snapshot.head);
        if !is_whole {
            return Ok(false);
        }
        std::fs::rename(aside, path).map_err(|e| io_failed("move the worktree back", e))?;
        // It is complete also when git keeps the other place in mind.
        let _ = self.ok(Invocation::write(repo, &["worktree", "repair", "--"]).arg(path));
        Ok(true)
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
        // No checkout means no hook, too. One could write over what the archive brings back, and it ran when the worktree
        // was created.
        let add = Invocation::write(repo.as_path(), &["worktree", "add", "--no-checkout"]);
        let branch = branch.filter(unchanged);
        let add = match branch {
            Some(name) => add.arg("--").arg(path).arg(name),
            None => add.arg("--detach").arg("--").arg(path).arg(&snapshot.head),
        };
        self.ok(add).map(drop).inspect_err(|_| self.roll_back(repo, path, branch, &snapshot.head))
    }

    /// Can be repeated when it fails.
    fn fill(&self, path: &Path, aside: &Path, snapshot: &Snapshot) -> Result<(), GitError> {
        // git writes files that others may read, also those that were closed to them. They are closed again later.
        set_mode(path, 0o700)?;
        // At worst more files are there than before.
        let _ = self.restore_sparse(path, snapshot.sparse.as_ref());
        self.write_files(path, aside, snapshot, &[])?;
        // Changed files can be outside of what a sparse checkout shows, and then git leaves them out without a word.
        if !self.has_all_of(path, aside, snapshot)? {
            self.write_files(path, aside, snapshot, &["-c", "core.sparseCheckout=false"])?;
            if !self.has_all_of(path, aside, snapshot)? {
                let message = "git did not bring back every file; the archive is kept";
                return Err(GitError::Refused(format!("{message}. Its files are in commit {}", snapshot.work)));
            }
        }
        std::fs::write(self.git_dir(path)?.join(RESTORED), &snapshot.work).map_err(|e| io_failed("restore", e))
    }

    fn write_files(&self, path: &Path, aside: &Path, snapshot: &Snapshot, options: &[&str]) -> Result<(), GitError> {
        let read_tree = |args: &[&str]| self.ok(Invocation::write(path, &[options, &["read-tree"], args].concat()));
        read_tree(&["--reset", "-u", &snapshot.work])?;
        self.put_converted_back(path, aside)?;
        read_tree(&[&snapshot.index])?;
        if self.flag(path, "core.sparseCheckout")? == Some(true) {
            // Marks what is left out on purpose, and removes what is too much. Changed files stay. Where it fails, files
            // that are missing or too many show.
            self.call(Invocation::write(path, &["sparse-checkout", "reapply"]))?;
        }
        // Only refreshes file times. It exits with 1 when files differ, so the result is ignored.
        self.call(Invocation::write(path, &["update-index", "-q", "--refresh"])).map(drop)
    }

    /// An earlier attempt got this far. Whatever was changed since then is the user's work.
    fn is_restored(&self, path: &Path, snapshot: &Snapshot) -> bool {
        let mark = self.git_dir(path).map(|dir| std::fs::read_to_string(dir.join(RESTORED)));
        matches!(mark, Ok(Ok(mark)) if mark == snapshot.work)
    }

    /// An earlier attempt was interrupted: every file there, and what is staged, comes from the commit or the snapshot.
    fn is_half_restored(
        &self,
        repo: &CanonicalPath,
        path: &Path,
        branch: Option<&str>,
        aside: &Path,
        snapshot: &Snapshot,
    ) -> Result<bool, GitError> {
        if !self.is_worktree(repo, path) || self.commit_of(path, "HEAD")?.as_ref() != Some(&snapshot.head) {
            return Ok(false);
        }
        // We check out the branch of the snapshot or none.
        let current = self.symbolic_ref(path, "HEAD")?;
        if current.is_some_and(|name| name.strip_prefix("refs/heads/") != branch) {
            return Ok(false);
        }
        if !self.is_free_of_edits(path, aside, snapshot)? {
            return Ok(false);
        }
        let dir = self.git_dir(path)?;
        if dir.join("index").symlink_metadata().is_ok() {
            let (_scratch, index) = self.scratch(&dir)?;
            copy_with_time(&dir.join("index"), &index.0).map_err(|e| io_failed("copy index", e))?;
            let staged = text(&self.ok(Invocation::write(path, &["write-tree"]).env("GIT_INDEX_FILE", &index.0))?);
            let ours = [&snapshot.head, &snapshot.index, &snapshot.work].map(|commit| self.tree_of(path, commit));
            if !ours.into_iter().collect::<Result<Vec<_>, _>>()?.contains(&staged) {
                return Ok(false);
            }
        }
        let foreign = |tree: &str| -> Result<[HashSet<Vec<u8>>; 3], GitError> {
            let (_scratch, index) = self.scratch(&dir)?;
            let git = |args: &[&str]| self.call(Invocation::write(path, args).env("GIT_INDEX_FILE", &index.0));
            let listed = |output: Output| {
                if output.success { Ok(output.stdout) } else { Err(GitError::Refused(output.stderr)) }
            };
            listed(git(&["read-tree", tree])?)?;
            // Exits with 1 when files differ.
            git(&["update-index", "-q", "--refresh"])?;
            let names = |args: &[&str]| -> Result<HashSet<Vec<u8>>, GitError> {
                let names = listed(git(args)?)?;
                Ok(names.split(|b| *b == 0).filter(|name| !name.is_empty()).map(<[u8]>::to_vec).collect())
            };
            Ok([
                names(&["diff-files", "--name-only", "-z", "--diff-filter=d"])?,
                names(&["diff-files", "--name-only", "-z", "--diff-filter=D"])?,
                names(&["ls-files", "--others", "-z"])?,
            ])
        };
        let ([edited, absent, extra], [edited_head, _, extra_head]) =
            (foreign(&snapshot.work)?, foreign(&snapshot.head)?);
        // git compares what it would store now, which can differ although nobody touched the file.
        let mut edited = edited;
        for name in edited.clone() {
            if self.is_as_archived(path, aside, &record_path(&name), &[&snapshot.work, &snapshot.head])? {
                edited.remove(&name);
            }
        }
        // What is in neither tree stays as it is, unless its folder has to become a file, or it a folder.
        let in_the_way = |name: &Vec<u8>| {
            let folders = name.iter().enumerate().filter(|(_, byte)| **byte == b'/').map(|(at, _)| &name[..at]);
            let has_to_be_file = folders.into_iter().any(|folder| absent.contains(folder));
            has_to_be_file || absent.iter().any(|path| path.strip_prefix(name.as_slice()).is_some_and(|p| p[0] == b'/'))
        };
        Ok(edited.iter().all(|name| !edited_head.contains(name) && !extra_head.contains(name))
            && extra.iter().all(|name| !edited_head.contains(name) && !in_the_way(name)))
    }
}
