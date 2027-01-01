//! Works on repositories through the user's git binary.

mod backup;
mod checkpoint;
mod converted;
mod github;
mod ignored;
mod moved;
mod program;
mod rehearsal;
mod run;
mod snapshot;
mod source_control;
mod sources;
mod stamp;

use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub use backup::BackupRepository;
pub use github::GitHub;
use ignored::{Ignored, Kept, Seen};
use kw_app::ports::{Git, GitError, NewWorktree, RepoLocation, Retired, WorktreeInspection};
use kw_core::archive::{Archive, Snapshot};
use kw_core::forge::Remote;
use kw_core::git::{ChangeKind, ListedWorktree, Status, parse_status, parse_worktree_list};
use kw_core::path::CanonicalPath;
use kw_core::removal::Known;
use run::{Invocation, Output};
pub use sources::{SourceFile, Version};

/// Tried in order when the remote default branch is unknown. Source: Orca src/shared/git/refs/git-default-base-ref.ts
const BASE_CANDIDATES: &[&str] =
    &["refs/remotes/origin/main", "refs/remotes/origin/master", "refs/heads/main", "refs/heads/master"];
const OPERATION_FILES: &[&str] =
    &["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG", "rebase-merge", "rebase-apply", "sequencer"];

pub struct SystemGit {
    program: OsString,
    /// Git without the go-between of macOS, for what only reads.
    direct: OnceLock<Option<PathBuf>>,
    env: Vec<(String, OsString)>,
    write_limit: Duration,
    /// Nothing that runs then or later is waited for.
    is_ended: Arc<AtomicBool>,
    /// Git before 2.36 separates worktrees only by lines.
    lists_by_line: AtomicBool,
    /// Where merges are tried out. None is the temporary folder of the system.
    bench: Option<PathBuf>,
}

impl Default for SystemGit {
    fn default() -> Self {
        Self {
            program: "git".into(),
            direct: OnceLock::new(),
            env: Vec::new(),
            write_limit: run::WRITE_TIMEOUT,
            is_ended: Arc::default(),
            lists_by_line: AtomicBool::new(false),
            bench: None,
        }
    }
}

fn text(output: &[u8]) -> String {
    String::from_utf8_lossy(output).trim_end_matches(['\n', '\r']).to_owned()
}

/// The path git printed as its only line.
fn output_path(output: &[u8]) -> PathBuf {
    record_path(output.strip_suffix(b"\n").unwrap_or(output))
}

/// A path from a list that is separated by NUL. Every byte belongs to it, also a newline at the end.
fn record_path(record: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(record))
}

fn real(path: &Path) -> Result<CanonicalPath, GitError> {
    let failed =
        |e: String| GitError::Failed { command: "rev-parse".into(), message: format!("{}: {e}", path.display()) };
    CanonicalPath::new(std::fs::canonicalize(path).map_err(|e| failed(e.to_string()))?)
        .map_err(|e| failed(e.to_string()))
}

/// Folders around a place in a working tree.
struct Around {
    toplevel: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

/// Reads four lines: whether it is in a working tree, then the folders. None when there are more, because a name can
/// hold a line break.
fn parse_around(output: &[u8]) -> Option<Around> {
    let lines: Vec<_> = output.strip_suffix(b"\n")?.split(|byte| *byte == b'\n').collect();
    let [b"true", folders @ ..] = lines.as_slice() else { return None };
    let folders: Vec<_> = folders.iter().map(|line| record_path(line)).collect();
    let [toplevel, git_dir, common_dir] = <[PathBuf; 3]>::try_from(folders).ok()?;
    let is_whole = [&toplevel, &git_dir, &common_dir].iter().all(|folder| folder.is_absolute());
    is_whole.then_some(Around { toplevel, git_dir, common_dir })
}

/// Is it certain that another repository, or another worktree, has the folder of a worktree by now? `common` is the folder
/// of our own repository, and `worktree` as git writes it.
fn is_replaced(worktree: &Path, common: &Path) -> bool {
    let link = worktree.join(".git");
    if link.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return true;
    }
    let content = std::fs::read(&link).unwrap_or_default();
    let home = content.strip_prefix(b"gitdir: ").map(|path| std::fs::canonicalize(worktree.join(output_path(path))));
    let Some(Ok(home)) = home else { return false };
    if !home.starts_with(common) {
        return true;
    }
    // A link to another worktree leads to the entry of that one, and so does a copy of it.
    let Ok(back) = std::fs::read(home.join("gitdir")) else { return false };
    let back = output_path(&back);
    let there = back.parent().unwrap_or(&back);
    if there.is_absolute() { there != worktree } else { last_place(&home.join(there)) != last_place(worktree) }
}

/// A place without symlinks on the way to it. One that is there itself is not followed.
fn last_place(path: &Path) -> Option<CanonicalPath> {
    let parent = real_place(path.parent()?)?;
    CanonicalPath::new(parent.as_path().join(path.file_name()?)).ok()
}

/// Where a folder that is gone was: its nearest parent that is there, without symlinks, and the rest as it is written.
fn real_place(path: &Path) -> Option<CanonicalPath> {
    let (parent, real) = path.ancestors().find_map(|parent| Some((parent, std::fs::canonicalize(parent).ok()?)))?;
    CanonicalPath::new(real.join(path.strip_prefix(parent).ok()?)).ok()
}

impl SystemGit {
    /// Extra environment for the child git.
    pub fn with_env(env: Vec<(String, OsString)>) -> Self {
        Self { env, ..Self::default() }
    }

    /// How long a checkout and the hooks it runs may take.
    pub fn with_write_limit(self, write_limit: Duration) -> Self {
        Self { write_limit, ..self }
    }

    pub(crate) fn until(self, is_ended: Arc<AtomicBool>) -> Self {
        Self { is_ended, ..self }
    }

    fn call(&self, call: Invocation<'_>) -> Result<Output, GitError> {
        let direct = if call.writes {
            None
        } else {
            // The developer tools may have been removed or moved meanwhile.
            let known = self.direct.get_or_init(|| program::behind_go_between(&self.env));
            known.as_ref().filter(|git| program::is_program(git))
        };
        let program = direct.map_or(self.program.as_os_str(), |git| git.as_os_str());
        run::run_until(program, &self.env, self.write_limit, &self.is_ended, call)
    }

    fn ok(&self, call: Invocation<'_>) -> Result<Vec<u8>, GitError> {
        let command = call.name();
        let output = self.call(call)?;
        if output.success { Ok(output.stdout) } else { Err(GitError::Failed { command, message: output.stderr }) }
    }

    /// The worktrees as git writes them, the main one first.
    fn listed(&self, dir: &Path) -> Result<Vec<ListedWorktree>, GitError> {
        let list = ["worktree", "list", "--porcelain"];
        if !self.lists_by_line.load(Ordering::Relaxed) {
            let output = self.call(Invocation::read(dir, &list).args(&["-z"]))?;
            if output.success {
                return Ok(parse_worktree_list(&output.stdout, 0));
            }
            if !output.stderr.contains("unknown switch `z'") {
                return Err(GitError::Failed { command: "worktree".into(), message: output.stderr });
            }
            self.lists_by_line.store(true, Ordering::Relaxed);
        }
        // A folder with a line break in its name is not read whole, as in Orca.
        Ok(parse_worktree_list(&self.ok(Invocation::read(dir, &list))?, b'\n'))
    }

    fn commit_of(&self, dir: &Path, name: &str) -> Result<Option<String>, GitError> {
        let query = format!("{name}^{{commit}}");
        let output =
            self.call(Invocation::read(dir, &["rev-parse", "--verify", "--quiet", "--end-of-options", &query]))?;
        // --quiet is silent only when the name does not exist. Other failures explain themselves on stderr.
        match (output.success, output.stderr.is_empty()) {
            (true, _) => Ok(Some(text(&output.stdout))),
            (false, true) => Ok(None),
            (false, false) => Err(GitError::Failed { command: "rev-parse".into(), message: output.stderr }),
        }
    }

    fn git_dir(&self, dir: &Path) -> Result<PathBuf, GitError> {
        Ok(output_path(&self.ok(Invocation::read(dir, &["rev-parse", "--absolute-git-dir"]))?))
    }

    fn common_dir(&self, dir: &Path) -> Result<PathBuf, GitError> {
        let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        self.ok(Invocation::read(dir, &common)).map(|out| output_path(&out))
    }

    /// All of it with one question, because each takes much longer to start than to answer. None outside of a working tree
    /// and whenever something is unusual, for which the questions are asked one by one.
    fn around(&self, dir: &Path) -> Option<Around> {
        let folders = ["--show-toplevel", "--absolute-git-dir", "--git-common-dir"];
        let call = Invocation::read(dir, &["rev-parse", "--is-inside-work-tree", "--path-format=absolute"]);
        parse_around(&self.ok(call.args(&folders)).ok()?)
    }

    /// None in a repository without a working tree.
    fn toplevel_or_reason(&self, dir: &Path) -> Result<Option<CanonicalPath>, GitError> {
        let output = self.call(Invocation::read(dir, &["rev-parse", "--is-inside-work-tree"]))?;
        if !output.success {
            // A repository refused for its owner (dubious ownership) is not the same as no repository.
            return Err(if output.stderr.contains("not a git repository") {
                GitError::NotARepository(dir.to_path_buf())
            } else {
                GitError::Failed { command: "rev-parse".into(), message: output.stderr }
            });
        }
        if text(&output.stdout) != "true" {
            return Ok(None);
        }
        real(&output_path(&self.ok(Invocation::read(dir, &["rev-parse", "--show-toplevel"]))?)).map(Some)
    }

    /// Root of the working tree, folder of the repository, and whether that working tree is the main one.
    fn place_of(&self, dir: &Path) -> Result<(Option<CanonicalPath>, CanonicalPath, bool), GitError> {
        if let Some(around) = self.around(dir) {
            let common_dir = real(&around.common_dir)?;
            let is_main = common_dir == real(&around.git_dir)?;
            return Ok((Some(real(&around.toplevel)?), common_dir, is_main));
        }
        let toplevel = self.toplevel_or_reason(dir)?;
        let common_dir = real(&self.common_dir(dir)?)?;
        let is_main = toplevel.is_some() && common_dir == real(&self.git_dir(dir)?)?;
        Ok((toplevel, common_dir, is_main))
    }

    /// `listed` is what git lists first. For a submodule or a separated git directory that is the git directory.
    fn main_root(&self, listed: &CanonicalPath, bare: bool) -> Result<Option<CanonicalPath>, GitError> {
        let dir = listed.as_path();
        if bare || dir.join(".git").symlink_metadata().is_ok() {
            return Ok(Some(listed.clone()));
        }
        let set = self.call(Invocation::read(dir, &["config", "--get", "core.worktree"]))?;
        if set.success { real(&dir.join(output_path(&set.stdout))).map(Some) } else { Ok(None) }
    }

    fn full_status(&self, worktree: &Path) -> Result<Vec<u8>, GitError> {
        let args = ["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all", "--ignore-submodules=none"];
        self.ok(Invocation::read(worktree, &args).arg("--ignored=matching"))
    }

    fn parse(&self, output: Vec<u8>) -> Result<Status, GitError> {
        parse_status(&output).map_err(|e| GitError::Failed { command: "status".into(), message: e.to_string() })
    }

    fn count(&self, dir: &Path, args: &[&str]) -> Known<u32> {
        let output = self.ok(Invocation::read(dir, args));
        output.ok().and_then(|o| text(&o).parse().ok()).map_or(Known::Unknown, Known::Yes)
    }

    /// The remotes with the addresses that `git remote -v` marks with `kind`. Not from the settings directly: they may
    /// contain names for the beginning of an address.
    fn addresses(&self, repo: &CanonicalPath, kind: &str) -> Result<Vec<Remote>, GitError> {
        let output = self.ok(Invocation::read(repo.as_path(), &["remote", "-v"]))?;
        let remote = |line: &str| {
            let (name, rest) = line.split_once('\t')?;
            let (url, _) = rest.split_once(kind)?;
            Some(Remote { name: name.to_owned(), url: url.to_owned() })
        };
        Ok(text(&output).lines().filter_map(remote).collect())
    }

    fn symbolic_ref(&self, dir: &Path, name: &str) -> Result<Option<String>, GitError> {
        let output = self.call(Invocation::read(dir, &["symbolic-ref", "--quiet", name]))?;
        Ok(output.success.then(|| text(&output.stdout)))
    }

    /// The git folder of a worktree that belongs to this repository. A folder on git's list may be something else by now:
    /// a worktree that was deleted without telling git, and another repository in its place.
    fn registration(&self, repo: &Path, worktree: &Path) -> Result<PathBuf, GitError> {
        let gone = || {
            let message = "is no longer a worktree of this repository, so it was left alone; `git worktree prune` takes it off the list";
            GitError::Refused(format!("{} {message}", worktree.display()))
        };
        let top = self.ok(Invocation::read(worktree, &["rev-parse", "--show-toplevel"])).map_err(|_| gone())?;
        let is_same = real(&output_path(&top))? == real(worktree)?
            && real(&self.common_dir(worktree)?)? == real(&self.common_dir(repo)?)?;
        if is_same { self.git_dir(worktree) } else { Err(gone()) }
    }

    /// Moves the worktree aside, checks it there, and takes it off git's list. An editor that saves in the meantime no
    /// longer finds the folder, and `Seen` tells what was saved into a file that was already open. After an error the
    /// worktree is back in its place.
    fn set_aside<T>(
        &self,
        repo: &Path,
        worktree: &Path,
        aside: &Path,
        check: impl FnOnce() -> Result<T, GitError>,
    ) -> Result<T, GitError> {
        let failed = |e: std::io::Error| GitError::Failed {
            command: "worktree remove".into(),
            message: format!("cannot move the worktree: {e}"),
        };
        if aside.symlink_metadata().is_ok() {
            return Err(GitError::Refused(format!("{} is in the way", aside.display())));
        }
        let registered = self.registration(repo, worktree)?;
        let listed = self.listed_as(repo, worktree)?;
        std::fs::rename(worktree, aside).map_err(failed)?;
        let back = |cause: GitError| match std::fs::rename(aside, worktree) {
            Ok(()) => cause,
            Err(e) => GitError::Stranded { path: aside.into(), message: format!("{cause}; moving back failed: {e}") },
        };
        let is_same = self.registration(repo, aside).and_then(|now| {
            if now == registered { Ok(()) } else { Err(GitError::Refused("the worktree was replaced just now".into())) }
        });
        let checked = is_same.and_then(|()| check()).map_err(back)?;
        // git only drops its entry, because the folder is gone.
        let forget = |path: &Path| self.ok(Invocation::write(repo, &["worktree", "remove", "--"]).arg(path));
        let Err(cause) = forget(&listed) else { return Ok(checked) };
        // git may have noticed the move and know the new place. The folder must not be there either, or git deletes it.
        let listed = self.listed_as(repo, aside).map_err(back)?;
        let hidden = second_place(aside);
        std::fs::rename(aside, &hidden).map_err(|e| back(failed(e)))?;
        let forgotten = forget(&listed);
        if let Err(e) = std::fs::rename(&hidden, aside) {
            return Err(GitError::Stranded { path: hidden, message: format!("cannot move the worktree: {e}") });
        }
        forgotten.map(|_| checked).map_err(|_| back(cause))
    }

    /// Where git keeps what it knows of a worktree whose folder is gone.
    fn left_entry(&self, repo: &Path, worktree: &Path, ignores_case: bool) -> Result<PathBuf, GitError> {
        let failed = |e| snapshot::io_failed("worktree remove", e);
        let refused = |message: &str| GitError::Refused(format!("{} {message}", worktree.display()));
        let entries = self.common_dir(repo)?.join("worktrees");
        let place = real_place(worktree).ok_or_else(|| refused("has no place"))?;
        let mut own = Vec::new();
        for entry in std::fs::read_dir(&entries).map_err(failed)? {
            let entry = entry.map_err(failed)?.path();
            // One that cannot be read is broken, and not the one git has just listed.
            let Ok(link) = std::fs::read(entry.join("gitdir")) else { continue };
            let link = entry.join(output_path(&link));
            let there = link.parent().and_then(real_place);
            if let Some(there) = there.filter(|there| there.may_have_been(&place, ignores_case)) {
                own.push((there == place, entry));
            }
        }
        // macOS has two spellings of letters like `é`. Without the exact one there must be no doubt.
        let is_exact = own.iter().any(|(exact, _)| *exact);
        own.retain(|(exact, _)| *exact || !is_exact);
        match <[_; 1]>::try_from(own) {
            Ok([(_, own)]) => Ok(own),
            Err(_) => Err(refused("is not on the list of worktrees any more")),
        }
    }

    /// Takes a worktree without a folder off git's list. `git worktree remove` would delete a folder that is back by then,
    /// and nobody has confirmed that.
    fn forget_missing(
        &self,
        repo: &Path,
        worktree: &Path,
        ignores_case: bool,
        may_lose_submodules: bool,
    ) -> Result<(), GitError> {
        let failed = |e| snapshot::io_failed("worktree remove", e);
        let refused = |message: &str| GitError::Refused(format!("{} {message}", worktree.display()));
        let own = self.left_entry(repo, worktree, ignores_case)?;
        if !may_lose_submodules && has_modules(&own).map_err(failed)? {
            return Err(refused("has submodules, whose commits would be lost; nothing was removed. Look again"));
        }
        if own.join("locked").symlink_metadata().is_ok() {
            return Err(refused("is locked"));
        }
        if !matches!(worktree.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            return Err(refused("is back; nothing was removed. Look again"));
        }
        std::fs::remove_dir_all(&own).map_err(failed)?;
        // As git does. Fails when others are left.
        let _ = own.parent().map(std::fs::remove_dir);
        Ok(())
    }

    /// The path as git writes it. macOS has two spellings of letters like `é`, and once the folder is gone git finds only
    /// its own.
    fn listed_as(&self, repo: &Path, worktree: &Path) -> Result<PathBuf, GitError> {
        let place = real(worktree)?;
        let list = self.listed(repo)?;
        let own = list.into_iter().map(|w| w.path).find(|path| real(path).is_ok_and(|path| path == place));
        Ok(own.unwrap_or_else(|| worktree.to_path_buf()))
    }

    fn retire(
        &self,
        repo: &Path,
        worktree: &Path,
        snapshot: &Snapshot,
        may_hide: bool,
        is_free: &dyn Fn(&CanonicalPath) -> bool,
    ) -> Result<Retired, GitError> {
        let aside = Archive::aside(worktree, snapshot).ok_or_else(|| GitError::Refused("not a worktree".into()))?;
        // Before the comparison: what changes after this is newer than the snapshot, or makes the comparison fail.
        let seen = Seen::of(worktree);
        let (ignored, kept) = self.set_aside(repo, worktree, &aside, || {
            // The snapshot cannot differ in files that git was told not to look at since the first check.
            if !self.matches_snapshot(&aside, snapshot)? || (!may_hide && self.has_masked_files(&aside)?) {
                let message = "the working tree changed while it was being archived; nothing was removed";
                return Err(GitError::Refused(message.into()));
            }
            let ignored = Ignored::of(&aside, &self.parse(self.full_status(&aside)?)?);
            let keep = [self.converted(&aside, snapshot)?, ignored.keep.clone()].concat();
            let kept = Kept::find(&aside, &keep, &ignored.drop);
            let kept = kept.map_err(|e| GitError::Refused(format!("a file to keep cannot be read: {e}")))?;
            still_free(&aside, is_free)?;
            Ok((ignored, kept))
        })?;
        let clean = ignored::delete_except(&aside, &kept, &seen);
        let kept = aside.symlink_metadata().is_ok();
        if kept {
            snapshot::mark_kept(&aside, snapshot);
        }
        Ok(Retired { leftover: (!clean).then_some(aside), kept, dropped: ignored.drop, ..Retired::default() })
    }

    /// Puts commits that no branch, tag, or remote has on a new branch.
    /// Source: Orca src/main/git/worktrees/removal/detached-worktree-head-preservation.ts
    fn preserve(&self, repo: &Path, worktree: &Path, head: &str) -> Result<Option<String>, GitError> {
        let lost = ["rev-list", "--max-count=1", head, "--not", "--branches", "--tags", "--remotes"];
        if self.ok(Invocation::read(repo, &lost))?.is_empty() {
            return Ok(None);
        }
        let folder = worktree.file_name().unwrap_or_default().to_string_lossy();
        let folder: String = kw_core::name::sanitize_branch(&folder.replace('/', "-")).unwrap_or_default();
        let folder: String = folder.chars().take(40).collect();
        let folder = folder.trim_matches(['-', '.']);
        let folder = if folder.is_empty() { "workspace" } else { folder };
        let base = format!("detached-{folder}-{}", head.get(..7).unwrap_or(head));
        let names = std::iter::once(base.clone()).chain((2..100).map(|number| format!("{base}-{number}")));
        let mut failure = None;
        for name in names {
            // The empty old value makes git refuse to move a branch that is there.
            match self.ok(Invocation::write(repo, &["update-ref", &format!("refs/heads/{name}"), head, ""])) {
                Ok(_) => return Ok(Some(name)),
                Err(e) => failure = Some(e),
            }
        }
        Err(failure.unwrap_or_else(|| GitError::Refused("no free branch name".into())))
    }

    /// `head` is the last commit git knows of a worktree without a branch.
    fn delete(
        &self,
        repo: &Path,
        worktree: &CanonicalPath,
        ignores_case: bool,
        head: Option<&str>,
        seen: &WorktreeInspection,
        is_free: &dyn Fn(&CanonicalPath) -> bool,
    ) -> Result<Retired, GitError> {
        let path = worktree.as_path();
        let mut preserved = None;
        // The branch is only for commits that lose their worktree.
        let undo = |preserved: &Option<String>| {
            if let (Some(name), Some(head)) = (preserved, head) {
                // A branch too many loses nothing.
                let _ = self.ok(Invocation::write(repo, &["update-ref", "-d", &format!("refs/heads/{name}"), head]));
            }
        };
        if matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            preserved = head.map(|head| self.preserve(repo, path, head)).transpose()?.flatten();
            let may_lose_submodules = seen.submodules != Known::Yes(false);
            self.forget_missing(repo, path, ignores_case, may_lose_submodules).inspect_err(|_| undo(&preserved))?;
            // Its disk may have come back just now. Nothing in the folder was touched.
            let leftover = path.symlink_metadata().is_ok().then(|| path.to_path_buf());
            return Ok(Retired { leftover, preserved, ..Retired::default() });
        }
        let changed = || {
            GitError::Refused("the working tree changed after it was checked; nothing was removed. Look again".into())
        };
        let mut name = std::ffi::OsString::from(".");
        name.push(path.file_name().unwrap_or_default());
        name.push(format!(".removed-{}", std::process::id()));
        let aside = path.with_file_name(name);
        let moved = CanonicalPath::new(&aside).map_err(|e| GitError::Refused(e.to_string()))?;
        let files = Seen::of(path);
        // git cannot read a submodule at another place, so this is the last moment to look.
        let has_submodules = seen.submodules == Known::Yes(true);
        if has_submodules && self.inspect(worktree) != *seen {
            return Err(changed());
        }
        let removed = self.set_aside(repo, path, &aside, || {
            // A commit made since then is not in `head`.
            let is_known = head.is_none() || self.commit_of(&aside, "HEAD")?.as_deref() == head;
            if !is_known || !(has_submodules || self.inspect(&moved) == *seen) {
                return Err(changed());
            }
            still_free(&aside, is_free)?;
            preserved = head.map(|head| self.preserve(repo, path, head)).transpose()?.flatten();
            Ok(())
        });
        removed.inspect_err(|error| {
            // git may have forgotten a worktree that is somewhere else now.
            if !matches!(error, GitError::Stranded { .. }) {
                undo(&preserved);
            }
        })?;
        ignored::delete_except(&aside, &Kept::default(), &files);
        // What could not be deleted, or was saved after the last look.
        let leftover = aside.symlink_metadata().is_ok().then_some(aside);
        Ok(Retired { leftover, preserved, ..Retired::default() })
    }

    /// Deletes a branch when the default branch has all of its commits and nobody uses it.
    /// Source: Orca src/main/git/worktrees/removal/worktree-branch-removal.ts
    fn delete_merged_branch(&self, repo: &CanonicalPath, branch: &str) -> Result<bool, GitError> {
        // Its name is not text, and what we have of it may be the name of another branch.
        if branch.contains(char::REPLACEMENT_CHARACTER) {
            return Ok(false);
        }
        let (dir, full) = (repo.as_path(), format!("refs/heads/{branch}"));
        let base = self.default_base(repo)?;
        let is_default =
            base == full || base == format!("refs/remotes/origin/{branch}") || self.is_protected(repo, branch)?;
        let Some(tip) = self.commit_of(dir, &full)?.filter(|_| !is_default) else { return Ok(false) };
        let merged = self.call(Invocation::read(dir, &["merge-base", "--is-ancestor", &tip, &base]))?.success;
        if !merged || self.is_in_use(repo, branch)? {
            return Ok(false);
        }
        // Only if it still points to the commit that was judged.
        self.ok(Invocation::write(dir, &["update-ref", "--no-deref", "-d", &full, &tip]))?;
        // Somebody may have checked it out just now, which left them on a branch without commits.
        if self.is_in_use(repo, branch).unwrap_or(true) {
            // Fails only when somebody has made the branch again.
            let _ = self.ok(Invocation::write(dir, &["update-ref", "--no-deref", &full, &tip, ""]));
            return Ok(false);
        }
        // Fails when the branch had no settings.
        let _ = self.call(Invocation::write(dir, &["config", "--remove-section", &format!("branch.{branch}")]));
        Ok(true)
    }

    /// Is it checked out somewhere, or will a rebase or bisect go back to it?
    fn is_in_use(&self, repo: &CanonicalPath, branch: &str) -> Result<bool, GitError> {
        const RETURNS: &[&str] = &["rebase-merge/head-name", "rebase-apply/head-name", "BISECT_START"];
        for listed in self.worktrees(repo)?.iter().filter(|w| !w.bare) {
            if listed.branch.as_deref() == Some(branch) {
                return Ok(true);
            }
            // One whose folder is missing cannot be asked.
            let git_dir = self.git_dir(&listed.path)?;
            let returns = |name: &&'static str| std::fs::read_to_string(git_dir.join(name)).unwrap_or_default();
            let names = |text: String| text.trim().trim_start_matches("refs/heads/") == branch;
            if RETURNS.iter().map(returns).any(names) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Is it the one that a call which failed was to create, and not one that somebody else has made there meanwhile?
    fn is_created(&self, repo: &CanonicalPath, path: &Path, branch: Option<&str>, head: Option<&str>) -> bool {
        let Ok(path) = real(path) else { return false };
        let is_ours = |w: &ListedWorktree| {
            w.path == path.as_path()
                && w.branch.as_deref() == branch
                && w.head.is_some()
                && (head.is_none() || w.head.as_deref() == head)
        };
        self.worktrees(repo).is_ok_and(|list| list.iter().any(is_ours))
    }

    pub(crate) fn is_worktree(&self, repo: &CanonicalPath, path: &Path) -> bool {
        let Ok(path) = real(path) else { return false };
        self.worktrees(repo).is_ok_and(|list| list.iter().any(|w| w.path == path.as_path() && w.head.is_some()))
    }

    /// Removes a worktree this call has just begun to create. Somebody may already work in it while a hook still runs, so
    /// git decides: it refuses when anything there differs from the commit.
    pub(crate) fn roll_back(&self, repo: &CanonicalPath, path: &Path, branch: Option<&str>, head: &str) {
        if self.is_created(repo, path, branch, Some(head)) {
            // The caller reports the first error. If this fails too, the folder is listed like any other worktree.
            let _ = self.ok(Invocation::write(repo.as_path(), &["worktree", "remove", "--"]).arg(path));
        }
    }

    /// Is it the branch others start from? Its commits being elsewhere is no reason to delete it.
    /// Source: Orca src/main/git/worktrees/removal/verified-merged-branch-guard.ts
    fn is_protected(&self, repo: &CanonicalPath, branch: &str) -> Result<bool, GitError> {
        let is = |name: &str| name.eq_ignore_ascii_case(branch);
        let configured = self.call(Invocation::read(repo.as_path(), &["config", "--get", "init.defaultBranch"]))?;
        if is("main") || is("master") || (configured.success && is(&text(&configured.stdout))) {
            return Ok(true);
        }
        let heads = ["for-each-ref", "--format=%(refname) %(symref)", "refs/remotes/**/HEAD"];
        let heads = text(&self.ok(Invocation::read(repo.as_path(), &heads))?);
        let default = |line: &str| {
            let (head, target) = line.split_once(' ')?;
            Some(is(target.strip_prefix(head.strip_suffix("HEAD")?)?))
        };
        Ok(heads.lines().filter_map(default).any(|is_default| is_default))
    }

    /// Paths of tracked submodules.
    fn gitlinks(&self, worktree: &Path, index: Option<&Path>) -> Result<Vec<PathBuf>, GitError> {
        let mut call = Invocation::read(worktree, &["ls-files", "--stage", "-z"]);
        if let Some(index) = index {
            call = call.env("GIT_INDEX_FILE", index);
        }
        let output = self.ok(call)?;
        let links = output.split(|b| *b == 0).filter(|r| r.starts_with(b"160000 "));
        Ok(links.filter_map(|r| r.splitn(2, |b| *b == b'\t').nth(1)).map(record_path).collect())
    }

    fn has_submodules(&self, worktree: &Path) -> Result<bool, GitError> {
        // Files in the folder of an uninitialized submodule appear in no git output. Unreadable counts as filled.
        let filled = |link: &PathBuf| match std::fs::read_dir(worktree.join(link)) {
            Ok(mut entries) => entries.next().is_some(),
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        };
        Ok(self.git_dir(worktree)?.join("modules").exists() || self.gitlinks(worktree, None)?.iter().any(filled))
    }

    /// Changes `git status` does not mention: assume-unchanged files, and present files hidden by skip-worktree.
    fn has_masked_files(&self, worktree: &Path) -> Result<bool, GitError> {
        let output = self.ok(Invocation::read(worktree, &["ls-files", "-v", "-z"]))?;
        Ok(output.split(|b| *b == 0).filter(|r| r.len() > 2).any(|record| {
            let on_disk = || worktree.join(record_path(&record[2..])).symlink_metadata().is_ok();
            record[0].is_ascii_lowercase() || (record[0] == b'S' && on_disk())
        }))
    }

    fn operation_in_progress(&self, worktree: &Path) -> Result<bool, GitError> {
        let dir = self.git_dir(worktree)?;
        Ok(OPERATION_FILES.iter().any(|name| dir.join(name).symlink_metadata().is_ok()))
    }
}

/// Tells two versions of a file apart without reading it, and of a folder by everything in it.
fn mark(path: &Path, hasher: &mut impl Hasher) {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = path.symlink_metadata() else { return "missing".hash(hasher) };
    (meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec()).hash(hasher);
    if meta.is_dir() {
        let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
        let mut entries: Vec<_> = entries.map(|entry| entry.path()).collect();
        entries.sort();
        entries.iter().for_each(|entry| mark(entry, hasher));
    }
}

fn known(result: Result<bool, GitError>) -> Known<bool> {
    result.map_or(Known::Unknown, Known::Yes)
}

fn counted(n: usize) -> Known<u32> {
    Known::Yes(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Where a worktree is for a moment while git forgets it. A crash can leave it there.
pub(crate) fn second_place(aside: &Path) -> PathBuf {
    let mut name = aside.as_os_str().to_owned();
    name.push("-");
    name.into()
}

/// status prints a nested repository as `folder/` instead of listing its files.
fn is_nested_repository(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().ends_with(b"/")
}

fn still_free(aside: &Path, is_free: &dyn Fn(&CanonicalPath) -> bool) -> Result<(), GitError> {
    if CanonicalPath::new(aside).is_ok_and(|place| is_free(&place)) {
        return Ok(());
    }
    let message = "a program has started in this worktree, or that cannot be checked; nothing was removed. Look again";
    Err(GitError::Refused(message.into()))
}

/// Does the git folder of a worktree hold repositories of submodules?
fn has_modules(git_dir: &Path) -> std::io::Result<bool> {
    match std::fs::read_dir(git_dir.join("modules")) {
        Ok(mut found) => Ok(found.next().is_some()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

impl Git for SystemGit {
    fn locate(&self, dir: &CanonicalPath) -> Result<RepoLocation, GitError> {
        let dir = dir.as_path();
        let (toplevel, common_dir, is_main) = self.place_of(dir)?;
        let main_root = if is_main {
            toplevel.clone()
        } else {
            let list = self.listed(dir)?;
            let first = list.first().ok_or_else(|| GitError::NotARepository(dir.to_path_buf()))?;
            self.main_root(&real(&first.path)?, first.bare)?
        };
        Ok(RepoLocation { toplevel, main_root, common_dir })
    }

    fn worktrees(&self, repo: &CanonicalPath) -> Result<Vec<ListedWorktree>, GitError> {
        let mut list = self.listed(repo.as_path())?;
        if list.is_empty() {
            // There is always the main one.
            return Err(GitError::Failed { command: "worktree".into(), message: "no worktrees were listed".into() });
        }
        // For submodules and separated git directories the first path is the git directory, not the working tree.
        let (root, common, is_main) = self.place_of(repo.as_path())?;
        if let (Some(root), Some(first), true) = (root, list.first_mut(), is_main) {
            first.path = root.as_path().to_path_buf();
        }
        for listed in list.iter_mut().skip(1) {
            // git only looks whether there is a `.git` at all.
            listed.prunable |= is_replaced(&listed.path, common.as_path());
        }
        for listed in &mut list {
            // One whose folder is gone keeps the path git has for it. What is there now is something else.
            let path = if listed.prunable { last_place(&listed.path) } else { real(&listed.path).ok() };
            if let Some(path) = path {
                listed.path = path.as_path().to_path_buf();
            }
        }
        Ok(list)
    }

    fn stamp(&self, repo: &CanonicalPath) -> Option<u64> {
        stamp::stamp(repo.as_path())
    }

    fn status(&self, worktree: &CanonicalPath) -> Result<Status, GitError> {
        let args = ["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"];
        self.parse(self.ok(Invocation::read(worktree.as_path(), &args))?)
    }

    fn default_base(&self, repo: &CanonicalPath) -> Result<String, GitError> {
        let dir = repo.as_path();
        // Full names: a tag called `main` must not be taken for the branch.
        let mut candidates = Vec::from_iter(self.symbolic_ref(dir, "refs/remotes/origin/HEAD")?);
        candidates.extend(BASE_CANDIDATES.iter().map(|name| (*name).to_owned()));
        if self.ok(Invocation::read(dir, &["remote"]))?.is_empty() {
            let configured = self.call(Invocation::read(dir, &["config", "--get", "init.defaultBranch"]))?;
            candidates.extend(configured.success.then(|| format!("refs/heads/{}", text(&configured.stdout))));
            candidates.extend(self.symbolic_ref(dir, "HEAD")?);
        }
        for name in candidates {
            if self.commit_of(dir, &name)?.is_some() {
                return Ok(name);
            }
        }
        Err(GitError::Refused(if self.commit_of(dir, "HEAD")?.is_some() {
            "cannot tell which branch to start from; name a base".into()
        } else {
            "the repository has no commits yet; create the first commit and try again".into()
        }))
    }

    fn remotes(&self, repo: &CanonicalPath) -> Result<Vec<Remote>, GitError> {
        self.addresses(repo, " (fetch)")
    }

    fn branch_exists(&self, repo: &CanonicalPath, branch: &str) -> Result<bool, GitError> {
        let name = format!("refs/heads/{branch}");
        let output = self.call(Invocation::read(repo.as_path(), &["show-ref", "--verify", "--quiet", &name]))?;
        match (output.success, output.stderr.is_empty()) {
            (true, _) => Ok(true),
            (false, true) => Ok(false),
            (false, false) => Err(GitError::Failed { command: "show-ref".into(), message: output.stderr }),
        }
    }

    fn add_worktree(&self, new: &NewWorktree<'_>) -> Result<(), GitError> {
        let Some(head) = self.commit_of(new.repo.as_path(), new.base)? else {
            return Err(GitError::Refused(format!("base commit not found: {}", new.base)));
        };
        let call = Invocation::write(new.repo.as_path(), &["worktree", "add", "--no-track", "-b", new.branch, "--"]);
        let Err(error) = self.ok(call.arg(new.path).arg(new.base)) else { return Ok(()) };
        // git reports a failed post-checkout hook like a failed checkout, but only after a failed checkout is nothing left.
        // The hook may have made a commit.
        if matches!(error, GitError::Failed { .. }) && self.is_created(new.repo, new.path, Some(new.branch), None) {
            return Ok(());
        }
        self.roll_back(new.repo, new.path, Some(new.branch), &head);
        Err(error)
    }

    fn inspect(&self, worktree: &CanonicalPath) -> WorktreeInspection {
        let dir = worktree.as_path();
        let ignored = |kind: &Option<ChangeKind>| *kind == Some(ChangeKind::Ignored);
        let output = self.full_status(dir);
        let mut hasher = std::hash::DefaultHasher::new();
        output.as_ref().ok().hash(&mut hasher);
        let status = output.and_then(|output| self.parse(output));
        if let Ok(status) = &status {
            // The list alone does not change when a file on it is saved again.
            let changed = status.changes.iter().filter(|c| !ignored(&c.unstaged)).map(|c| c.path.clone());
            changed.chain(Ignored::of(dir, status).keep).for_each(|path| mark(&dir.join(path), &mut hasher));
        }
        let nested = status
            .as_ref()
            .is_ok_and(|s| s.changes.iter().any(|c| is_nested_repository(&c.path) && !ignored(&c.unstaged)));
        let masked = self.has_masked_files(dir).map(|masked| masked || nested);
        let (uncommitted, ignored_files, detached, unborn) = match &status {
            Ok(s) => {
                let skipped = s.changes.iter().filter(|c| ignored(&c.unstaged)).count();
                let kept = Ignored::of(dir, s).keep.len();
                (counted(s.changes.len() - skipped), counted(kept), s.branch.is_none(), s.head.is_none())
            }
            Err(_) => (Known::Unknown, Known::Unknown, true, false),
        };
        let commits = |args: &[&str]| if unborn { Known::Yes(0) } else { self.count(dir, args) };
        WorktreeInspection {
            uncommitted,
            ignored_files,
            // Commits on a branch stay on the branch when the worktree goes away.
            orphan_commits: if detached {
                commits(&["rev-list", "--count", "HEAD", "--not", "--branches", "--tags", "--remotes"])
            } else {
                Known::Yes(0)
            },
            unpushed_commits: commits(&["rev-list", "--count", "HEAD", "--not", "--remotes"]),
            operation_in_progress: known(self.operation_in_progress(dir)),
            submodules: known(self.has_submodules(dir)),
            hidden_changes: if status.is_err() { Known::Unknown } else { known(masked) },
            digest: status.is_ok().then(|| hasher.finish()),
        }
    }

    fn snapshot(&self, worktree: &CanonicalPath, ref_name: &str) -> Result<Snapshot, GitError> {
        self.take_snapshot(worktree.as_path(), ref_name)
    }

    fn remove_snapshotted(
        &self,
        repo: &CanonicalPath,
        worktree: &CanonicalPath,
        snapshot: &Snapshot,
        may_hide: bool,
        is_free: &dyn Fn(&CanonicalPath) -> bool,
    ) -> Result<Retired, GitError> {
        self.retire(repo.as_path(), worktree.as_path(), snapshot, may_hide, is_free)
    }

    fn has_left_submodules(&self, repo: &CanonicalPath, worktree: &CanonicalPath, ignores_case: bool) -> Known<bool> {
        let entry = self.left_entry(repo.as_path(), worktree.as_path(), ignores_case);
        entry.ok().and_then(|entry| has_modules(&entry).ok()).map_or(Known::Unknown, Known::Yes)
    }

    fn remove(
        &self,
        repo: &CanonicalPath,
        worktree: &CanonicalPath,
        ignores_case: bool,
        seen: &WorktreeInspection,
        is_free: &dyn Fn(&CanonicalPath) -> bool,
    ) -> Result<Retired, GitError> {
        let mut listed = self.worktrees(repo)?;
        // git may write the name of a folder that is gone in another way than the file system did.
        let is_gone =
            matches!(worktree.as_path().symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        let is_it = |w: &ListedWorktree| w.path == worktree.as_path();
        let may_be_it = |w: &ListedWorktree| {
            is_gone && real_place(&w.path).is_some_and(|path| path.may_have_been(worktree, ignores_case))
        };
        let at = listed.iter().position(is_it).or_else(|| listed.iter().position(may_be_it));
        let listed = at.map(|at| listed.swap_remove(at));
        // Without it nobody can tell which commits would lose their last place.
        let listed = listed.ok_or_else(|| GitError::Refused(format!("git does not list {worktree} as a worktree")))?;
        let (branch, head) = (listed.branch, listed.head);
        let lost = head.as_deref().filter(|_| branch.is_none());
        let retired = self.delete(repo.as_path(), worktree, ignores_case, lost, seen, is_free)?;
        // The worktree is gone. A branch that cannot be judged stays, which loses nothing.
        let branch = branch.filter(|name| self.delete_merged_branch(repo, name).unwrap_or(false));
        Ok(Retired { branch, ..retired })
    }

    fn restore(
        &self,
        repo: &CanonicalPath,
        path: &Path,
        branch: Option<&str>,
        snapshot: &Snapshot,
    ) -> Result<(), GitError> {
        self.restore_snapshot(repo, path, branch, snapshot)
    }

    fn discard_kept(&self, worktree: &CanonicalPath, snapshot: &Snapshot) -> Result<(), GitError> {
        let Some(aside) = Archive::aside(worktree.as_path(), snapshot) else { return Ok(()) };
        for place in [second_place(&aside), aside].iter().filter(|place| snapshot::is_left_by(place, snapshot)) {
            match std::fs::remove_dir_all(place) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(GitError::Refused(format!("cannot delete {}: {e}", place.display())));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn delete_ref(&self, repo: &CanonicalPath, name: &str) -> Result<(), GitError> {
        self.ok(Invocation::write(repo.as_path(), &["update-ref", "-d", name])).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_answer_with_a_line_break_in_a_name_or_an_old_git_when_reading_then_nothing_is_guessed() {
        // Given
        let whole = b"true\n/w/app\n/w/app/.git/worktrees/fix\n/w/app/.git\n";
        let broken: [&[u8]; 5] = [
            b"true\n/w/a\npp\n/w/a\npp/.git\n/w/a\npp/.git\n",
            b"true\n/w/app\n\n/w/app\n/.git\n/w/app\n/.git\n",
            b"true\n--path-format=absolute\n/w/app\n/w/app/.git\n.git\n",
            b"true\n/w/app\n/w/app/.git\n.git\n",
            b"false\n/w/app\n/w/app/.git\n/w/app/.git\n",
        ];

        // When
        let around = parse_around(whole).unwrap();
        let guessed = broken.map(|output| parse_around(output).is_some());

        // Then
        assert_eq!(around.toplevel, Path::new("/w/app"));
        assert_eq!(around.git_dir, Path::new("/w/app/.git/worktrees/fix"));
        assert_eq!(around.common_dir, Path::new("/w/app/.git"));
        assert_eq!(guessed, [false; 5]);
    }
}
