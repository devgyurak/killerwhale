//! Lists, compares, stages, and discards the changes of a working tree.

use std::collections::HashSet;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use kw_app::ports::{Gap, GitError, PushPlace, SourceControl};
use kw_core::forge::Remote;
use kw_core::git::{ChangeKind, FileChange};
use kw_core::path::CanonicalPath;
use kw_core::source_control::{
    Area, BaseState, Branch, ChangeSet, ChangedFile, Commit, Comparison, Content, Counts, Digest, Discard, Distance,
    Exchange, LineCount, Operation, Scope, Versions, WorkingTree, by_number, parse_line_counts, parse_log,
    parse_raw_diff, stamp,
};

use crate::run::Invocation;
use crate::{SystemGit, output_path, text};

/// Larger files are not read. Source: Orca src/main/git/git-show-max-bytes.ts
const MAX_FILE: u64 = 10 * 1024 * 1024;
/// A zero byte this early makes a file binary, as in git.
const BINARY_PROBE: usize = 8192;
/// Paths in one command line, far below every limit of a system.
const MOST_ARGUMENTS: usize = 200;
/// More than anybody looks through. The ones with the last commits are kept.
const MOST_BRANCHES: &str = "--count=2000";
const MOST_MESSAGES: &str = "--max-count=100";
const TEMPLATE_CHARS: usize = 20_000;
/// Another git may be at work, for example of an agent.
const LOCK_TRIES: u32 = 15;
const LOCK_PAUSE: Duration = Duration::from_millis(200);
/// Configuration that would run programs of the user or write the index while we only look.
pub(crate) const PLAIN_DIFF: &[&str] =
    &["-c", "diff.autoRefreshIndex=false", "--literal-pathspecs", "diff", "--no-ext-diff"];

fn refused<T>(message: impl Into<String>) -> Result<T, GitError> {
    Err(GitError::Refused(message.into()))
}

pub(crate) fn failed(command: &str, message: impl Into<String>) -> GitError {
    GitError::Failed { command: command.into(), message: message.into() }
}

/// The place of a file, if its path cannot lead out of the working tree or into the data of git.
pub(crate) fn place(worktree: &CanonicalPath, path: &Path) -> Result<PathBuf, GitError> {
    let mut parts = path.components();
    let is_git = |part: &Component<'_>| part.as_os_str().eq_ignore_ascii_case(".git");
    let is_inside = parts.all(|part| matches!(part, Component::Normal(_)) && !is_git(&part));
    if path.as_os_str().is_empty() || !is_inside {
        return refused(format!("not a file of this worktree: {}", path.display()));
    }
    Ok(worktree.as_path().join(path))
}

/// Does the way to a file lead through a link or a file? git looks at what it tracks as gone then, and what is there
/// belongs to somebody else.
pub(crate) fn is_led_away(worktree: &CanonicalPath, path: &Path) -> Result<bool, GitError> {
    let parents = path.ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty());
    for parent in parents {
        match worktree.as_path().join(parent).symlink_metadata() {
            Ok(meta) if !meta.is_dir() => return Ok(true),
            Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Err(failed("status", format!("{}: {e}", parent.display())));
            }
            _ => {}
        }
    }
    Ok(false)
}

fn decoded(bytes: Vec<u8>) -> Content {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<_> = bytes.as_chunks::<2>().0.iter().map(|pair| unit(*pair)).collect();
        Content::Text(String::from_utf16_lossy(&units))
    };
    match bytes.as_slice() {
        [0xff, 0xfe, rest @ ..] => return utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => return utf16(rest, u16::from_be_bytes),
        _ => {}
    }
    if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return Content::Binary;
    }
    Content::Text(String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// How git describes a submodule in a diff.
fn submodule_text(commit: &str) -> Content {
    Content::Text(format!("Subproject commit {commit}\n"))
}

fn separated_by_zero<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    paths.flat_map(|path| [path.as_os_str().as_bytes(), b"\0"].concat()).collect()
}

impl SystemGit {
    /// `there` is the full name of what the branch updates.
    fn push(&self, dir: &Path, branch: &str, remote: &str, there: &str, is_following: bool) -> Result<(), GitError> {
        let follow: &[&str] = if is_following { &[] } else { &["--set-upstream"] };
        let call = Invocation::write(dir, &["push", "--quiet"]).args(follow);
        self.ok(call.args(&["--end-of-options", remote, &format!("refs/heads/{branch}:{there}")])).map(drop)
    }

    /// Tries again for a moment while another git holds the index.
    fn change(&self, call: impl Fn() -> Invocation<'static>, worktree: &Path) -> Result<Vec<u8>, GitError> {
        let mut tries = 0;
        loop {
            let call = call();
            let result = self.ok(Invocation { dir: Some(worktree), ..call });
            tries += 1;
            match &result {
                Err(GitError::Failed { message, .. }) if message.contains("index.lock") && tries < LOCK_TRIES => {
                    std::thread::sleep(LOCK_PAUSE);
                }
                _ => return result,
            }
        }
    }

    /// Runs a command that takes its files from a list. An empty list would mean all files, so nothing is run then.
    fn change_files(&self, worktree: &CanonicalPath, args: &[&str], paths: &[PathBuf]) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        paths.iter().try_for_each(|path| place(worktree, path).map(drop))?;
        let args: Vec<_> = ["--literal-pathspecs"].iter().chain(args).copied().collect();
        let args = [&args[..], &["--pathspec-from-file=-", "--pathspec-file-nul"]].concat();
        let call = || Invocation {
            args: args.iter().map(Into::into).collect(),
            input: Some(separated_by_zero(paths.iter())),
            writes: true,
            ..Invocation::default()
        };
        self.change(call, worktree.as_path()).map(drop)
    }

    fn operation(&self, worktree: &Path) -> Result<Option<Operation>, GitError> {
        let dir = self.git_dir(worktree)?;
        let has = |name: &str| dir.join(name).symlink_metadata().is_ok();
        let todo = || std::fs::read_to_string(dir.join("sequencer/todo")).unwrap_or_default();
        Ok(match () {
            () if has("rebase-merge") => Some(Operation::Rebase),
            () if has("rebase-apply/applying") => Some(Operation::Patches),
            () if has("rebase-apply") => Some(Operation::Rebase),
            () if has("MERGE_HEAD") => Some(Operation::Merge),
            () if has("CHERRY_PICK_HEAD") => Some(Operation::CherryPick),
            () if has("REVERT_HEAD") => Some(Operation::Revert),
            // Between two commits of a series only the list of what is left is there.
            () if has("sequencer") && todo().starts_with("revert") => Some(Operation::Revert),
            () if has("sequencer") => Some(Operation::CherryPick),
            () if has("BISECT_LOG") => Some(Operation::Bisect),
            () => None,
        })
    }

    fn diff(&self, worktree: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
        self.ok(Invocation::read(worktree, PLAIN_DIFF).args(args).arg("--"))
    }

    /// Lines of files git does not know. They are read, which is only worth it for a few small ones.
    fn count_new_lines(&self, worktree: &CanonicalPath, files: &mut [ChangedFile]) {
        const MOST_BYTES: u64 = 2 * 1024 * 1024;
        let mut left = 16 * MOST_BYTES;
        for file in files.iter_mut().filter(|file| file.kind == ChangeKind::Untracked && file.lines.is_none()) {
            let size = worktree.as_path().join(&file.path).symlink_metadata().map_or(u64::MAX, |meta| meta.len());
            if size > MOST_BYTES.min(left) {
                continue;
            }
            left -= size;
            if let Ok(Content::Text(content)) = self.on_disk(worktree, &file.path) {
                let added = u32::try_from(content.lines().count()).unwrap_or(u32::MAX);
                file.lines = Some(LineCount { added, removed: 0 });
            }
        }
    }

    /// The file as it is now.
    fn on_disk(&self, worktree: &CanonicalPath, path: &Path) -> Result<Content, GitError> {
        let file = place(worktree, path)?;
        let unreadable = |e: std::io::Error| failed("diff", format!("cannot read {}: {e}", path.display()));
        if is_led_away(worktree, path)? {
            return Ok(Content::Missing);
        }
        let meta = match file.symlink_metadata() {
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(Content::Missing);
            }
            meta => meta.map_err(unreadable)?,
        };
        if meta.is_symlink() {
            // git stores where it leads.
            return Ok(Content::Text(std::fs::read_link(&file).map_err(unreadable)?.to_string_lossy().into_owned()));
        }
        if meta.is_dir() {
            // A folder that is no repository has replaced the file.
            let has_git = file.join(".git").symlink_metadata().is_ok();
            let head = if has_git { self.commit_of(&file, "HEAD")? } else { None };
            return Ok(head.map_or(Content::Missing, |head| submodule_text(&head)));
        }
        if !meta.is_file() {
            return Ok(Content::Missing);
        }
        if meta.len() > MAX_FILE {
            return Ok(Content::TooLarge);
        }
        let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
        // It may still be growing.
        std::fs::File::open(&file)
            .map_err(unreadable)?
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)
            .map_err(unreadable)?;
        if bytes.len() as u64 > MAX_FILE { Ok(Content::TooLarge) } else { Ok(decoded(bytes)) }
    }

    /// The file in a commit, or as it is staged.
    fn stored(&self, worktree: &CanonicalPath, commit: Option<&str>, path: &Path) -> Result<Content, GitError> {
        place(worktree, path)?;
        let dir = worktree.as_path();
        let args: &[&str] = match commit {
            // The index can have several versions of a file with a conflict. Ours is the one to compare with.
            None => &["--literal-pathspecs", "ls-files", "--stage", "-z", "--full-name", "--"],
            Some(commit) => &["--literal-pathspecs", "ls-tree", "-z", "--full-tree", commit, "--"],
        };
        let output = self.ok(Invocation::read(dir, args).arg(path))?;
        let entry = |record: &[u8]| {
            let (head, name) = record.split_at(record.iter().position(|byte| *byte == b'\t')?);
            let head = String::from_utf8_lossy(head).into_owned();
            let fields: Vec<_> = head.split(' ').map(str::to_owned).collect();
            let [mode, second, third] = <[String; 3]>::try_from(fields).ok()?;
            let is_same = crate::record_path(&name[1..]) == path;
            // `mode id stage` of the index, `mode kind id` of a commit.
            let (id, stage) = if commit.is_some() { (third, "0".to_owned()) } else { (second, third) };
            is_same.then_some((stage, mode, id))
        };
        let entries: Vec<_> = output.split(|byte| *byte == 0).filter_map(entry).collect();
        let found = ["0", "2", "1", "3"].iter().find_map(|stage| entries.iter().find(|entry| entry.0 == *stage));
        let Some((_, mode, id)) = found else { return Ok(Content::Missing) };
        match mode.as_str() {
            "160000" => return Ok(submodule_text(id)),
            // A folder is there now.
            "040000" => return Ok(Content::Missing),
            _ => {}
        }
        let size = text(&self.ok(Invocation::read(dir, &["cat-file", "-s", id]))?);
        let size: u64 = size.parse().map_err(|_| failed("cat-file", format!("no size for {id}")))?;
        if size > MAX_FILE {
            return Ok(Content::TooLarge);
        }
        self.ok(Invocation::read(dir, &["cat-file", "blob", id])).map(decoded)
    }

    /// The state of these files as of now, without the search for renames.
    fn state_of(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<Vec<ChangedFile>, GitError> {
        let args = ["--literal-pathspecs", "status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"];
        let mut files = Vec::new();
        for some in paths.chunks(MOST_ARGUMENTS) {
            let call = Invocation::read(worktree.as_path(), &args).args(&["--no-renames", "--ignore-submodules=none"]);
            let status = self.parse(self.ok(some.iter().fold(call.arg("--"), |call, path| call.arg(path)))?)?;
            files.extend(WorkingTree::new(status, None, &Counts::default()).files);
        }
        stamp_disk(worktree, files.iter_mut());
        Ok(files)
    }

    fn refuse_conflicts(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<(), GitError> {
        let state = self.state_of(worktree, paths)?;
        match state.iter().find(|file| file.area == Area::Conflicts) {
            Some(file) => refused(format!("{} has a conflict; resolve it first", file.path.display())),
            None => Ok(()),
        }
    }

    /// Checks everything before anything is thrown away.
    fn check_discard(&self, worktree: &CanonicalPath, files: &[Discard]) -> Result<(), GitError> {
        let paths: Vec<_> = files.iter().map(|file| file.path.clone()).collect();
        paths.iter().try_for_each(|path| place(worktree, path).map(drop))?;
        let state = self.state_of(worktree, &paths)?;
        for file in files {
            let name = file.path.display();
            let now = state.iter().find(|now| now.path == file.path && now.area == Area::Changes);
            let Some(now) = now.filter(|now| (now.kind, now.on_disk) == (file.kind, file.on_disk)) else {
                return refused(format!("{name} has changed since the list was loaded; nothing was discarded"));
            };
            if !now.can_discard() {
                return refused(format!("{name} is a submodule; discard its changes in there"));
            }
            // What is there instead of a deleted file is not in the list the user has seen.
            let is_occupied = worktree.as_path().join(&file.path).symlink_metadata().is_ok();
            if is_led_away(worktree, &file.path)? || (now.kind == ChangeKind::Deleted && is_occupied) {
                return refused(format!("something else is in the place of {name}; move it, then try again"));
            }
        }
        Ok(())
    }

    /// Where to push the current branch: remote, name there, and whether it already follows a branch. One that follows
    /// the branch it was made from never writes into that. Source: Orca
    /// src/shared/git/remotes/git-push-target-resolution.ts
    fn push_target(&self, worktree: &Path, branch: &str) -> Result<(String, String, bool), GitError> {
        let own = format!("refs/heads/{branch}");
        let format = "--format=%(push:remotename)%09%(push:remoteref)%09%(upstream:remotename)%09%(upstream:remoteref)";
        let output = text(&self.ok(Invocation::read(worktree, &["for-each-ref", format, &own]))?);
        // A pattern also finds the branches below it.
        let fields: Vec<_> = output.lines().next().unwrap_or_default().split('\t').collect();
        let [push, there, upstream, followed] = fields[..] else {
            return refused(format!("the branch {branch} has no commit yet"));
        };
        // A dot stands for this repository.
        let named = |remote: &str| Some(remote.to_owned()).filter(|remote| !remote.is_empty() && remote != ".");
        let (push, upstream) = (named(push), named(upstream));
        let is_following = upstream.is_some();
        let remotes = text(&self.ok(Invocation::read(worktree, &["remote"]))?);
        let remotes: Vec<_> = remotes.lines().collect();
        // The settings of the remote may give it another name there.
        let there = if there.is_empty() { &own } else { there };
        match push {
            Some(push) if there != own => return Ok((push, there.to_owned(), is_following)),
            Some(push) if upstream.as_ref() == Some(&push) => {
                if followed != own {
                    self.check_publish(worktree, branch, &push, followed, &remotes)?;
                    return Ok(("origin".to_owned(), own, false));
                }
                return Ok((push, own, true));
            }
            Some(push) => return Ok((push, own, is_following)),
            // Nothing is configured.
            None => {}
        }
        let remote = match remotes[..] {
            [] => return refused("the repository has no remote to push to"),
            [only] => only,
            _ if remotes.contains(&"origin") => "origin",
            _ => return refused("there are several remotes; push once with git to choose one"),
        };
        Ok((remote.to_owned(), there.to_owned(), false))
    }

    /// May a branch that follows one with another name get a branch of its own on `origin`? Only when it clearly was
    /// made from the main one, and when there is none of that name.
    fn check_publish(
        &self,
        worktree: &Path,
        branch: &str,
        remote: &str,
        followed: &str,
        remotes: &[&str],
    ) -> Result<(), GitError> {
        let name = followed.trim_start_matches("refs/heads/");
        let is_main = |remote: &str, name: &str| -> Result<bool, GitError> {
            let head = self.symbolic_ref(worktree, &format!("refs/remotes/{remote}/HEAD"))?;
            Ok(matches!(name, "main" | "master") || head == Some(format!("refs/remotes/{remote}/{name}")))
        };
        let is_made_from_main = matches!(remote, "origin" | "upstream") && is_main(remote, name)?;
        let is_free = self.commit_of(worktree, &format!("refs/remotes/origin/{branch}"))?.is_none();
        if is_made_from_main && is_free && remotes.contains(&"origin") && !is_main("origin", branch)? {
            return Ok(());
        }
        refused(format!(
            "{branch} follows {remote}/{name}, which has another name; push it with git, or change what it follows"
        ))
    }

    fn is_set(&self, worktree: &Path, name: &str) -> Result<bool, GitError> {
        Ok(self.call(Invocation::read(worktree, &["config", "--get", name]))?.success)
    }

    /// The commit of a name somebody typed, or an error that says which one is missing.
    pub(crate) fn existing_commit(&self, worktree: &CanonicalPath, name: &str) -> Result<String, GitError> {
        let commit = self.commit_of(worktree.as_path(), name)?;
        commit.ok_or_else(|| GitError::Refused(format!("there is no commit {name}")))
    }

    /// The commit where the branch left `base`.
    pub(crate) fn fork_point(&self, worktree: &CanonicalPath, base: &str) -> Result<String, GitError> {
        let base_commit = self.existing_commit(worktree, base)?;
        let head = self.existing_commit(worktree, "HEAD")?;
        let common = self.call(Invocation::read(worktree.as_path(), &["merge-base", &base_commit, &head]))?;
        if !common.success {
            return refused(format!("this branch and {base} have no commit in common"));
        }
        Ok(text(&common.stdout))
    }
}

impl SystemGit {
    /// Without a parent everything is new.
    fn changes_between_files(
        &self,
        dir: &Path,
        parent: Option<String>,
        commit: String,
    ) -> Result<(Comparison, Vec<ChangedFile>), GitError> {
        let list = |kind: &str| {
            let tree = ["-c", "core.quotePath=false", "diff-tree", "-z", "-r", "-M", "--no-commit-id", "--root", kind];
            let ends: Vec<_> = parent.iter().chain([&commit]).map(String::as_str).collect();
            self.ok(Invocation::read(dir, &tree).args(&["--no-ext-diff", "--no-abbrev"]).args(&ends).arg("--"))
        };
        let counts = parse_line_counts(&list("--numstat")?);
        let files = parse_raw_diff(&list("--raw")?, &counts);
        let files = files.ok_or_else(|| failed("diff-tree", "its list cannot be read"))?;
        Ok((Comparison::Between(parent, commit), files))
    }

    fn changes_between(&self, dir: &Path, parent: Option<String>, commit: String) -> Result<ChangeSet, GitError> {
        let (comparison, files) = self.changes_between_files(dir, parent, commit)?;
        Ok(ChangeSet::new(comparison, files))
    }

    fn changes_since_files(
        &self,
        worktree: &CanonicalPath,
        base: &str,
        paths: Option<&[PathBuf]>,
    ) -> Result<(Comparison, Vec<ChangedFile>), GitError> {
        let dir = worktree.as_path();
        let from = self.fork_point(worktree, base)?;
        let counts = parse_line_counts(&self.diff(dir, &["-z", "--numstat", "-M", &from])?);
        let raw = self.diff(dir, &["-z", "--raw", "--no-abbrev", "-M", &from])?;
        let files = parse_raw_diff(&raw, &counts).ok_or_else(|| failed("diff", "its list cannot be read"))?;
        let status = self.status_of_new(worktree)?;
        let mut files: Vec<_> = files.into_iter().chain(status).collect();
        if let Some(paths) = paths {
            files.retain(|file| {
                paths.iter().any(|path| file.path == *path || file.original.as_deref() == Some(path.as_path()))
            });
        }
        self.count_new_lines(worktree, &mut files);
        stamp_disk(worktree, files.iter_mut());
        Ok((Comparison::Since(from), files))
    }
}

impl SourceControl for SystemGit {
    fn working_files(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<WorkingTree, GitError> {
        let dir = worktree.as_path();
        let args = ["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all", "--ignore-submodules=none"];
        let status = self.parse(self.ok(Invocation::read(dir, &args))?)?;
        let has = |side: fn(&kw_core::git::FileChange) -> Option<ChangeKind>| {
            status.changes.iter().filter_map(side).any(|kind| kind != ChangeKind::Untracked)
        };
        let count = |wanted: bool, args: &[&str]| {
            let output = if wanted { self.diff(dir, args).unwrap_or_default() } else { Vec::new() };
            parse_line_counts(&output)
        };
        let counts = Counts {
            changes: count(has(|change| change.unstaged), &["-z", "--numstat", "--no-renames"]),
            staged: count(has(|change| change.staged), &["-z", "--numstat", "-M", "--cached"]),
        };
        let mut tree = WorkingTree::for_paths(status, self.operation(dir)?, &counts, paths);
        self.count_new_lines(worktree, &mut tree.files);
        stamp_disk(worktree, tree.files.iter_mut().filter(|file| file.area != Area::Staged));
        Ok(tree)
    }

    fn working_tree(&self, worktree: &CanonicalPath) -> Result<WorkingTree, GitError> {
        let dir = worktree.as_path();
        let args = ["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all", "--ignore-submodules=none"];
        let status = self.parse(self.ok(Invocation::read(dir, &args))?)?;
        let has = |side: fn(&kw_core::git::FileChange) -> Option<ChangeKind>| {
            status.changes.iter().filter_map(side).any(|kind| kind != ChangeKind::Untracked)
        };
        let count = |wanted: bool, args: &[&str]| {
            // A list without numbers is better than none.
            let output = if wanted { self.diff(dir, args).unwrap_or_default() } else { Vec::new() };
            parse_line_counts(&output)
        };
        let counts = Counts {
            changes: count(has(|change| change.unstaged), &["-z", "--numstat", "--no-renames"]),
            staged: count(has(|change| change.staged), &["-z", "--numstat", "-M", "--cached"]),
        };
        let mut tree = WorkingTree::new(status, self.operation(dir)?, &counts);
        self.count_new_lines(worktree, &mut tree.files);
        // What is staged does not change with the file.
        stamp_disk(worktree, tree.files.iter_mut().filter(|file| file.area != Area::Staged));
        Ok(tree)
    }

    fn ignored(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<HashSet<PathBuf>, GitError> {
        let input = Some(separated_by_zero(paths.iter()));
        let found = self
            .call(Invocation { input, ..Invocation::read(worktree.as_path(), &["check-ignore", "-z", "--stdin"]) })?;
        // It also fails when it ignores none of them.
        if !found.success && !found.stderr.is_empty() {
            return Err(failed("check-ignore", found.stderr));
        }
        Ok(found.stdout.split(|byte| *byte == 0).filter(|it| !it.is_empty()).map(output_path).collect())
    }

    fn versions(
        &self,
        worktree: &CanonicalPath,
        path: &Path,
        original: Option<&Path>,
        comparison: &Comparison,
    ) -> Result<Versions, GitError> {
        let old = original.unwrap_or(path);
        let in_commit = |name: &str, path: &Path| {
            let commit = self.existing_commit(worktree, name)?;
            self.stored(worktree, Some(&commit), path)
        };
        let (before, after) = match comparison {
            Comparison::Unstaged => (self.stored(worktree, None, old)?, self.on_disk(worktree, path)?),
            Comparison::Staged => {
                let head = self.commit_of(worktree.as_path(), "HEAD")?;
                // Before the first commit everything is new.
                let before = head.map_or(Ok(Content::Missing), |head| self.stored(worktree, Some(&head), old))?;
                (before, self.stored(worktree, None, path)?)
            }
            Comparison::Since(from) => (in_commit(from, old)?, self.on_disk(worktree, path)?),
            Comparison::Between(from, to) => {
                let before = from.as_ref().map_or(Ok(Content::Missing), |from| in_commit(from, old))?;
                (before, in_commit(to, path)?)
            }
        };
        Ok(Versions { before, after })
    }

    fn stage(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<(), GitError> {
        self.refuse_conflicts(worktree, paths)?;
        self.change_files(worktree, &["add"], paths)
    }

    fn unstage(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<(), GitError> {
        self.refuse_conflicts(worktree, paths)?;
        self.change_files(worktree, &["reset", "--quiet"], paths)
    }

    fn resolve(&self, worktree: &CanonicalPath, paths: &[PathBuf]) -> Result<(), GitError> {
        self.change_files(worktree, &["add"], paths)
    }

    fn discard(&self, worktree: &CanonicalPath, files: &[Discard]) -> Result<(), GitError> {
        if files.is_empty() {
            return Ok(());
        }
        self.check_discard(worktree, files)?;
        let of = |kinds: &[ChangeKind]| -> Vec<_> {
            files.iter().filter(|file| kinds.contains(&file.kind)).map(|file| file.path.clone()).collect()
        };
        let restored = of(&[ChangeKind::Modified, ChangeKind::Deleted, ChangeKind::TypeChanged]);
        self.change_files(worktree, &["restore", "--worktree"], &restored)?;
        // Only the name of such a file is in the index (`git add -N`).
        self.change_files(worktree, &["reset", "--quiet"], &of(&[ChangeKind::Added]))?;
        for path in of(&[ChangeKind::Added, ChangeKind::Untracked]) {
            let file = place(worktree, &path)?;
            // A folder here is a repository of its own, which this refuses to delete.
            std::fs::remove_file(&file)
                .map_err(|e| failed("clean", format!("cannot delete {}: {e}", path.display())))?;
            // git does not show empty folders, so nobody would find them.
            let parents = path.ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty());
            let _ = parents.map(|parent| std::fs::remove_dir(worktree.as_path().join(parent))).find(Result::is_err);
        }
        Ok(())
    }

    fn commit(&self, worktree: &CanonicalPath, message: &str) -> Result<(), GitError> {
        if message.trim().is_empty() {
            return refused("the commit message is empty");
        }
        if self.operation(worktree.as_path())? == Some(Operation::Patches) {
            return refused("finish or abort git am first");
        }
        let call = || Invocation {
            args: ["commit", "--quiet", "--file=-"].iter().map(Into::into).collect(),
            input: Some(message.as_bytes().to_vec()),
            writes: true,
            ..Invocation::default()
        };
        self.change(call, worktree.as_path()).map(drop)
    }

    fn exchange(&self, worktree: &CanonicalPath, exchange: Exchange) -> Result<(), GitError> {
        let dir = worktree.as_path();
        if exchange == Exchange::Fetch {
            return self.ok(Invocation::write(dir, &["fetch", "--prune", "--quiet"])).map(drop);
        }
        if let Some(operation) = self.operation(dir)? {
            return refused(format!("finish or abort the {} first", operation.label()));
        }
        let Some(branch) = self.symbolic_ref(dir, "HEAD")? else {
            return refused("no branch is checked out");
        };
        let branch = branch.trim_start_matches("refs/heads/");
        if exchange == Exchange::Pull {
            let is_decided = self.is_set(dir, "pull.rebase")?
                || self.is_set(dir, "pull.ff")?
                || self.is_set(dir, &format!("branch.{branch}.rebase"))?;
            // Without a decision of the user git refuses when both sides have commits. A merge changes no commit.
            let how: &[&str] = if is_decided { &[] } else { &["--no-rebase"] };
            return self.ok(Invocation::write(dir, &["pull", "--quiet", "--no-edit"]).args(how)).map(drop);
        }
        let (remote, there, is_following) = self.push_target(dir, branch)?;
        self.push(dir, branch, &remote, &there, is_following)
    }

    fn changes_since(&self, worktree: &CanonicalPath, base: &str) -> Result<ChangeSet, GitError> {
        let (comparison, files) = self.changes_since_files(worktree, base, None)?;
        Ok(ChangeSet::new(comparison, files))
    }

    fn changes_at_many(
        &self,
        worktree: &CanonicalPath,
        scope: &Scope,
        paths: &[PathBuf],
    ) -> Result<ChangeSet, GitError> {
        let (comparison, files) = match scope {
            Scope::Since(Some(base)) => self.changes_since_files(worktree, base, Some(paths))?,
            Scope::Incoming(base) => {
                let from = self.fork_point(worktree, base)?;
                let to = self.existing_commit(worktree, base)?;
                self.changes_between_files(worktree.as_path(), Some(from), to)?
            }
            Scope::Commit(id) => {
                let commit = self.existing_commit(worktree, id)?;
                let parent = self.commit_of(worktree.as_path(), &format!("{commit}^"))?;
                self.changes_between_files(worktree.as_path(), parent, commit)?
            }
            Scope::Since(None) | Scope::Uncommitted => {
                return Err(GitError::Refused("the scope needs a resolved base".into()));
            }
        };
        let mut files: Vec<_> = files
            .into_iter()
            .filter(|file| {
                paths.iter().any(|path| file.path == *path || file.original.as_deref() == Some(path.as_path()))
            })
            .collect();
        files.sort_by(|a, b| by_number(&a.path, &b.path));
        Ok(ChangeSet { comparison, files, left_out: 0, rest: 0 })
    }

    fn changes_in(&self, worktree: &CanonicalPath, commit: &str) -> Result<ChangeSet, GitError> {
        let commit = self.existing_commit(worktree, commit)?;
        let parent = self.commit_of(worktree.as_path(), &format!("{commit}^"))?;
        self.changes_between(worktree.as_path(), parent, commit)
    }

    fn changes_of(&self, worktree: &CanonicalPath, base: &str) -> Result<ChangeSet, GitError> {
        let from = self.fork_point(worktree, base)?;
        self.changes_between(worktree.as_path(), Some(from), self.existing_commit(worktree, base)?)
    }

    fn digest(&self, worktree: &CanonicalPath, base: Option<&str>) -> Result<Digest, GitError> {
        let dir = worktree.as_path();
        let args = ["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all", "--ignore-submodules=none"];
        let status = self.parse(self.ok(Invocation::read(dir, &args))?)?;
        let count = |wanted: fn(&FileChange) -> bool| {
            u32::try_from(status.changes.iter().filter(|change| wanted(change)).count()).unwrap_or(u32::MAX)
        };
        let new: Vec<_> =
            status.changes.iter().filter(|change| change.unstaged == Some(ChangeKind::Untracked)).collect();
        let distance = match base {
            Some(base) if self.commit_of(dir, base)?.is_some() => self.distance(worktree, base, &new)?,
            _ => None,
        };
        let base = if status.head.is_none() {
            BaseState::NoCommits
        } else if base.is_some() && distance.is_some() {
            BaseState::Known
        } else {
            BaseState::Unknown
        };
        Ok(Digest {
            uncommitted: count(|change| change.unstaged != Some(ChangeKind::Ignored)),
            conflicts: count(|change| change.conflict.is_some()),
            operation: self.operation(dir)?,
            distance,
            base,
            branch: status.branch,
            upstream: status.upstream,
            ahead: status.ahead,
            behind: status.behind,
        })
    }

    fn full_name(&self, worktree: &CanonicalPath, name: &str) -> Result<String, GitError> {
        if name.starts_with("refs/") || name.starts_with('-') {
            return Ok(name.to_owned());
        }
        let args = ["rev-parse", "--symbolic-full-name", "--verify", "--quiet", "--end-of-options", name];
        let output = self.call(Invocation::read(worktree.as_path(), &args))?;
        let full = text(&output.stdout);
        if let Some(full) = full.lines().find(|line| line.starts_with("refs/")) {
            return Ok(full.to_owned());
        }
        // It says nothing when several refs have the name. Somebody who writes `origin/main` hardly means a local branch
        // that is called so, and a branch is meant before a tag.
        for folder in ["refs/remotes", "refs/heads"] {
            let full = format!("{folder}/{name}");
            if self.commit_of(worktree.as_path(), &full)?.is_some() {
                return Ok(full);
            }
        }
        Ok(name.to_owned())
    }

    fn branches(&self, worktree: &CanonicalPath) -> Result<Vec<Branch>, GitError> {
        let format = "--format=%(refname)%09%(committerdate:unix)%09%(symref)";
        let args = ["for-each-ref", "--sort=-committerdate", MOST_BRANCHES, format, "refs/heads", "refs/remotes"];
        let output = text(&self.ok(Invocation::read(worktree.as_path(), &args))?);
        let branch = |line: &str| {
            let [name, time, leads_to] = line.split('\t').collect::<Vec<_>>()[..] else { return None };
            // `origin/HEAD` is another name for one of the others.
            leads_to.is_empty().then(|| Some(Branch { name: name.to_owned(), time: time.parse().ok()? }))?
        };
        Ok(output.lines().filter_map(branch).collect())
    }

    fn merge(&self, worktree: &CanonicalPath, base: &str) -> Result<(), GitError> {
        let dir = worktree.as_path();
        if let Some(operation) = self.operation(dir)? {
            return refused(format!("finish or abort the {} first", operation.label()));
        }
        if self.symbolic_ref(dir, "HEAD")?.is_none() {
            return refused("no branch is checked out");
        }
        if let Some((remote, _)) = self.followed(worktree, base)? {
            self.ok(Invocation::write(dir, &["fetch", "--quiet", "--end-of-options", &remote]))?;
        }
        self.existing_commit(worktree, base)?;
        let call = Invocation::write(dir, &["merge", "--quiet", "--no-edit", "--end-of-options", base]);
        let output = self.call(call)?;
        if output.success {
            return Ok(());
        }
        let status = self.parse(self.ok(Invocation::read(dir, &["status", "--porcelain=v2", "-z", "--branch"]))?)?;
        match status.changes.iter().filter(|change| change.conflict.is_some()).count() {
            // git tells some reasons as if they were its answer.
            0 if output.stderr.is_empty() => Err(failed("merge", text(&output.stdout))),
            0 => Err(failed("merge", output.stderr)),
            1 => refused("one file has a conflict; resolve it and commit, or run `git merge --abort`"),
            count => {
                refused(format!("{count} files have conflicts; resolve them and commit, or run `git merge --abort`"))
            }
        }
    }

    fn push_place(&self, worktree: &CanonicalPath) -> Result<PushPlace, GitError> {
        let dir = worktree.as_path();
        let Some(branch) = self.symbolic_ref(dir, "HEAD")? else { return refused("no branch is checked out") };
        let local = branch.strip_prefix("refs/heads/").unwrap_or(&branch).to_owned();
        let (name, there, is_following) = self.push_target(dir, &local)?;
        let Some(branch) = there.strip_prefix("refs/heads/").map(str::to_owned) else {
            return refused(format!("it is pushed to {there}, which is no branch"));
        };
        let remotes = self.addresses(worktree, " (push)")?;
        let Some(remote) = remotes.into_iter().find(|remote| remote.name == name) else {
            return refused(format!("the remote {name} has no address"));
        };
        // Not compared with what the branch follows, which can be another one than where it is pushed to.
        let known = format!("refs/remotes/{name}/{branch}");
        let gap = if self.commit_of(dir, &known)?.is_some() { Some(self.gap(dir, &known)?) } else { None };
        Ok(PushPlace { remote, local, is_following, branch, gap })
    }

    fn push_to(&self, worktree: &CanonicalPath, place: &PushPlace, head: Option<&str>) -> Result<(), GitError> {
        let (dir, PushPlace { remote, local, is_following, branch, .. }) = (worktree.as_path(), place);
        if self.commit_of(dir, &format!("refs/heads/{local}"))?.as_deref() != head {
            return refused(format!("{local} has changed in the meantime"));
        }
        self.push(dir, local, &remote.name, &format!("refs/heads/{branch}"), *is_following)
    }

    fn sources(&self, worktree: &CanonicalPath) -> Result<Vec<Remote>, GitError> {
        self.addresses(worktree, " (fetch)")
    }

    fn gap_to(&self, worktree: &CanonicalPath, remote: &str, branch: &str) -> Result<Option<Gap>, GitError> {
        let name = format!("refs/remotes/{remote}/{branch}");
        // `rev-parse` would also find `Main` for `main` where files have no letter case. `HEAD` is a name for another
        // branch, and none the remote has.
        let format = "--format=%(refname)%09%(symref)";
        let found = self.ok(Invocation::read(worktree.as_path(), &["for-each-ref", format, &name]))?;
        if !text(&found).lines().any(|line| line.strip_suffix('\t') == Some(&name)) {
            return Ok(None);
        }
        self.gap(worktree.as_path(), &name).map(Some)
    }

    fn followed(&self, worktree: &CanonicalPath, name: &str) -> Result<Option<(String, String)>, GitError> {
        let Some(name) = name.strip_prefix("refs/remotes/") else { return Ok(None) };
        let remotes = text(&self.ok(Invocation::read(worktree.as_path(), &["remote"]))?);
        // Names of remotes can have slashes, and one can begin like another.
        let there = |remote: &str| Some((remote.to_owned(), name.strip_prefix(remote)?.strip_prefix('/')?.to_owned()));
        Ok(remotes.lines().filter_map(there).max_by_key(|(remote, _)| remote.len()))
    }

    fn messages(&self, worktree: &CanonicalPath, base: &str) -> Result<Vec<String>, GitError> {
        let from = self.fork_point(worktree, base)?;
        let range = format!("{from}..HEAD");
        let args = ["log", "-z", "--no-merges", "--no-show-signature", "--format=%B", MOST_MESSAGES, &range, "--"];
        let output = self.ok(Invocation::read(worktree.as_path(), &args))?;
        let messages =
            output.split(|byte| *byte == 0).map(|message| String::from_utf8_lossy(message).trim().to_owned());
        Ok(messages.filter(|message| !message.is_empty()).collect())
    }

    fn pull_template(&self, worktree: &CanonicalPath) -> Option<String> {
        let read = |path: &Path| {
            let name = path.file_name()?.to_ascii_lowercase();
            // What a link leads to is not the project's to show, and git knows only its address.
            let is_file = path.symlink_metadata().is_ok_and(|meta| meta.is_file());
            if !is_file || (name != "pull_request_template.md" && name != "pull_request_template.txt") {
                return None;
            }
            match self.on_disk(worktree, path.strip_prefix(worktree.as_path()).ok()?) {
                Ok(Content::Text(text)) => Some(text.chars().take(TEMPLATE_CHARS).collect()),
                _ => None,
            }
        };
        [".github", "", "docs"].iter().find_map(|folder| {
            let entries = std::fs::read_dir(worktree.as_path().join(folder)).ok()?.flatten();
            entries.into_iter().find_map(|entry| read(&entry.path()))
        })
    }

    fn log(&self, worktree: &CanonicalPath, most: u32) -> Result<Vec<Commit>, GitError> {
        let dir = worktree.as_path();
        if self.commit_of(dir, "HEAD")?.is_none() {
            return Ok(Vec::new());
        }
        let format = "--format=%H%x1f%P%x1f%an%x1f%at%x1f%s";
        let args =
            ["log", "-z", "--topo-order", "--no-show-signature", format, &format!("--max-count={most}"), "HEAD", "--"];
        self.ok(Invocation::read(dir, &args)).map(|output| parse_log(&output))
    }
}

impl SystemGit {
    /// What only the current commit has, and what only the other one.
    fn gap(&self, dir: &Path, other: &str) -> Result<Gap, GitError> {
        let sides = format!("{other}...HEAD");
        let counts = text(&self.ok(Invocation::read(dir, &["rev-list", "--left-right", "--count", &sides, "--"]))?);
        let count = |at: usize| counts.split_whitespace().nth(at).and_then(|count| count.parse().ok());
        let (Some(behind), Some(ahead)) = (count(0), count(1)) else {
            return Err(failed("rev-list", "its counts cannot be read"));
        };
        Ok(Gap { ahead, behind })
    }

    /// None when both have no commit in common.
    fn distance(
        &self,
        worktree: &CanonicalPath,
        base: &str,
        new: &[&FileChange],
    ) -> Result<Option<Distance>, GitError> {
        let dir = worktree.as_path();
        let from = match self.fork_point(worktree, base) {
            Ok(from) => from,
            Err(GitError::Refused(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Gap { ahead, behind } = self.gap(dir, base)?;
        let known = parse_line_counts(&self.diff(dir, &["-z", "--numstat", "-M", &from])?);
        let mut new: Vec<_> = new.iter().map(|change| new_file(change.path.clone())).collect();
        self.count_new_lines(worktree, &mut new);
        let mut lines = LineCount::default();
        for count in known.values().copied().chain(new.iter().filter_map(|file| file.lines)) {
            lines.added = lines.added.saturating_add(count.added);
            lines.removed = lines.removed.saturating_add(count.removed);
        }
        Ok(Some(Distance { base: base.to_owned(), ahead, behind, lines }))
    }

    fn status_of_new(&self, worktree: &CanonicalPath) -> Result<Vec<ChangedFile>, GitError> {
        let output = self.ok(Invocation::read(
            worktree.as_path(),
            &["ls-files", "-z", "--others", "--exclude-standard", "--full-name"],
        ))?;
        let new = output.split(|byte| *byte == 0).filter(|record| !record.is_empty());
        Ok(new.map(|record| new_file(output_path(record))).collect())
    }
}

/// A file git does not know.
fn new_file(path: PathBuf) -> ChangedFile {
    ChangedFile {
        path,
        original: None,
        area: Area::Changes,
        kind: ChangeKind::Untracked,
        conflict: None,
        submodule: None,
        lines: None,
        stamp: 0,
        on_disk: 0,
    }
}

/// Adds the state of the file on disk to the stamps, without reading it.
fn stamp_disk<'a>(worktree: &CanonicalPath, files: impl Iterator<Item = &'a mut ChangedFile>) {
    for file in files {
        let meta = worktree.as_path().join(&file.path).symlink_metadata().ok();
        let state = meta.map(|meta| (meta.ino(), meta.size(), meta.mtime(), meta.mtime_nsec(), meta.ctime_nsec()));
        file.on_disk = stamp(state);
        file.stamp = stamp((file.stamp, file.on_disk));
    }
}
