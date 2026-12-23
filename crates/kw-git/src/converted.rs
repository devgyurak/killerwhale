//! Files that git changes when it stores or checks them out: filters, line ends, encodings. What git stores of them may be
//! less than what was on disk, so an archive keeps the files themselves.

use std::collections::BTreeSet;
use std::fs::{DirEntry, Permissions};
use std::io::Result;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use kw_app::ports::GitError;
use kw_core::archive::Snapshot;

use crate::run::Invocation;
use crate::snapshot::io_failed;
use crate::{SystemGit, record_path, text};

const ATTRIBUTES: &[&str] = &["filter", "ident", "working-tree-encoding"];

/// `i/<ends in git> w/<ends on disk> attr/<attributes>`. Can the bytes differ after git has written the file again?
fn may_change(ends: &str, writes_crlf: bool) -> bool {
    let mut words = ends.split_whitespace();
    let stored = words.next().and_then(|word| word.strip_prefix("i/"));
    let on_disk = words.next().and_then(|word| word.strip_prefix("w/"));
    let attributes: Vec<_> = words.collect();
    let gets_crlf = writes_crlf || attributes.contains(&"eol=crlf");
    stored != on_disk
        || (gets_crlf && matches!(on_disk, Some("lf" | "mixed")))
        // Declared as text, so git converts it although it looks like something else.
        || (on_disk == Some("-text") && attributes.first() == Some(&"attr/text"))
}

/// Puts a file in the place of another without ever leaving neither. The kept one stays where it is.
fn put(kept: &Path, target: &Path) -> Result<()> {
    if is_same_inode(kept, target) {
        return Ok(());
    }
    // A folder of our own, on the same file system, so no name is taken.
    let parent = target.parent().unwrap_or(Path::new("."));
    // A sparse checkout makes no folders outside of its patterns.
    std::fs::create_dir_all(parent)?;
    let folder = tempfile::Builder::new().prefix(".killerwhale-").tempdir_in(parent)?;
    let incoming = folder.path().join("incoming");
    // Not every file system has links.
    std::fs::hard_link(kept, &incoming).or_else(|_| std::fs::copy(kept, &incoming).map(drop))?;
    std::fs::rename(incoming, target)
}

pub(crate) fn is_same_inode(a: &Path, b: &Path) -> bool {
    let id = |path: &Path| path.symlink_metadata().ok().map(|meta| (meta.dev(), meta.ino()));
    id(a).is_some_and(|a| Some(a) == id(b))
}

fn is_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_file())
}

pub(crate) fn records(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output.split(|b| *b == 0).filter(|record| !record.is_empty())
}

/// Can others not open this file, although they could open a new one? `usual` is the mode of a new one.
fn is_closed(worktree: &Path, path: &Path, usual: u32) -> bool {
    let lacks = |path: &Path, wanted: u32| path.symlink_metadata().is_ok_and(|meta| wanted & !meta.mode() & 0o077 != 0);
    let folders = path.ancestors().skip(1).filter(|folder| !folder.as_os_str().is_empty());
    // Whoever may read files may enter folders. For the worktree itself see `private`.
    lacks(&worktree.join(path), usual)
        || folders.into_iter().any(|dir| lacks(&worktree.join(dir), (usual & 0o044) >> 2))
}

/// Permissions of a folder.
pub(crate) fn mode_of(folder: &Path) -> std::result::Result<u32, GitError> {
    let meta = folder.symlink_metadata().map_err(|e| io_failed("read the folder", e))?;
    Ok(meta.mode() & 0o7777)
}

/// Closes a folder to everybody the kept one is closed to.
pub(crate) fn close_like(kept: &Path, folder: &Path) -> Result<()> {
    let (wanted, now) = (kept.symlink_metadata()?.mode(), folder.symlink_metadata()?.mode());
    let mode = now & (wanted | 0o700) & 0o7777;
    if mode == now & 0o7777 { Ok(()) } else { std::fs::set_permissions(folder, Permissions::from_mode(mode)) }
}

/// Same for all folders in it that are in both.
fn close_folders(kept: &Path, folder: &Path) -> Result<()> {
    let is_folder = |path: &Path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    for entry in std::fs::read_dir(kept)? {
        let (own, there) = (entry.as_ref().map(DirEntry::path), entry.as_ref().map(|e| folder.join(e.file_name())));
        if let (Ok(own), Ok(there)) = (own, there)
            && is_folder(&own)
            && is_folder(&there)
        {
            close_like(&own, &there)?;
            close_folders(&own, &there)?;
        }
    }
    Ok(())
}

/// Permissions a new file gets here.
fn usual_mode(folder: &Path) -> Result<u32> {
    let file = folder.join("mode");
    std::fs::File::create(&file)?;
    let mode = file.metadata()?.mode();
    std::fs::remove_file(file)?;
    Ok(mode)
}

impl SystemGit {
    /// Files whose content git does not have yet and that are closed to others. What git stores can be read by everybody
    /// who can read the repository, so they are left out of the snapshot. `index` is a copy of the index. `mode` is that of
    /// the worktree, which is closed for a while when it is being restored. Folders above it do not count: ours are in
    /// the data folder of killerwhale, which is closed for other reasons.
    pub(crate) fn private(
        &self,
        worktree: &Path,
        index: &Path,
        mode: u32,
    ) -> std::result::Result<BTreeSet<PathBuf>, GitError> {
        let folder = index.parent().unwrap_or(worktree);
        let usual = usual_mode(folder).map_err(|e| io_failed("temporary file", e))?;
        let changed = ["ls-files", "-z", "--modified", "--others", "--exclude-standard", "--", ":/"];
        let changed = self.ok(Invocation::read(worktree, &changed).env("GIT_INDEX_FILE", index))?;
        // git does not look at files outside of a sparse checkout, but `add --sparse` does.
        let hidden = if self.flag(worktree, "core.sparseCheckout")? == Some(true) {
            self.ok(Invocation::read(worktree, &["ls-files", "-z", "-t", "--", ":/"]).env("GIT_INDEX_FILE", index))?
        } else {
            Vec::new()
        };
        let hidden = records(&hidden).filter_map(|record| record.strip_prefix(b"S "));
        let files = records(&changed).chain(hidden).map(record_path).filter(|path| is_file(&worktree.join(path)));
        let is_all_closed = (usual & 0o044) >> 2 & !mode != 0;
        Ok(files.filter(|path| is_all_closed || is_closed(worktree, path, usual)).collect())
    }

    /// Files that git may not bring back as they were: byte for byte, and closed to others.
    pub(crate) fn converted(
        &self,
        worktree: &Path,
        snapshot: &Snapshot,
    ) -> std::result::Result<Vec<PathBuf>, GitError> {
        let (scratch, index) = self.scratch(&self.git_dir(worktree)?)?;
        let usual = usual_mode(scratch.path()).map_err(|e| io_failed("temporary file", e))?;
        self.ok(Invocation::write(worktree, &["read-tree", &snapshot.work]).env("GIT_INDEX_FILE", index.path()))?;
        let list = |args: &[&str]| self.ok(Invocation::read(worktree, args).env("GIT_INDEX_FILE", index.path()));
        let mut found = {
            let (_scratch, index) = self.scratch_index(worktree)?;
            self.private(worktree, index.path(), mode_of(worktree)?)?
        };
        for attribute in ATTRIBUTES {
            let without = format!(":(top,exclude,attr:!{attribute})");
            found.extend(records(&list(&["ls-files", "-z", "--", ":/", &without])?).map(record_path));
        }
        let setting = |name: &str| {
            let value = self.call(Invocation::read(worktree, &["config", "--get", name]))?;
            Ok::<_, GitError>(text(&value.stdout).to_ascii_lowercase())
        };
        let writes_crlf = !matches!(setting("core.autocrlf")?.as_str(), "" | "input" | "false" | "no" | "off" | "0")
            || setting("core.eol")? == "crlf";
        for record in records(&list(&["ls-files", "-z", "--eol", "--", ":/"])?) {
            let Some(tab) = record.iter().position(|b| *b == b'\t') else {
                return Err(GitError::Failed { command: "ls-files".into(), message: "unexpected output".into() });
            };
            let path = record_path(&record[tab + 1..]);
            if may_change(&String::from_utf8_lossy(&record[..tab]), writes_crlf) || is_closed(worktree, &path, usual) {
                found.insert(path);
            }
        }
        Ok(found.into_iter().filter(|path| is_file(&worktree.join(path))).collect())
    }

    /// Is every kept file that is in the worktree already as it was kept, or as git writes it? git may not see an edit there.
    pub(crate) fn is_free_of_edits(
        &self,
        worktree: &Path,
        aside: &Path,
        snapshot: &Snapshot,
    ) -> std::result::Result<bool, GitError> {
        if aside.symlink_metadata().is_err() {
            return Ok(true);
        }
        let stored = self.ok(Invocation::read(worktree, &["ls-tree", "-r", "-z", "--name-only", &snapshot.work]))?;
        for path in records(&stored).map(record_path).filter(|path| is_file(&aside.join(path))) {
            let is_there = is_file(&worktree.join(&path));
            if is_there && !self.is_as_archived(worktree, aside, &path, &[&snapshot.work, &snapshot.head])? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Is this file what was kept of it, or what git writes for one of the commits?
    pub(crate) fn is_as_archived(
        &self,
        worktree: &Path,
        aside: &Path,
        path: &Path,
        commits: &[&str],
    ) -> std::result::Result<bool, GitError> {
        let (kept, target) = (aside.join(path), worktree.join(path));
        if !is_file(&target) {
            return Ok(false);
        }
        if is_same_inode(&kept, &target) {
            return Ok(true);
        }
        let read = |file: &Path| std::fs::read(file).map_err(|e| io_failed("compare a file", e));
        let now = read(&target)?;
        if is_file(&kept) && read(&kept)? == now {
            return Ok(true);
        }
        for commit in commits {
            let mut object = std::ffi::OsString::from(format!("{commit}:"));
            object.push(path);
            let written = self.call(Invocation::read(worktree, &["cat-file", "--filters"]).arg(object))?;
            if written.success && written.stdout == now {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Replaces what git has just checked out by the kept files. The index holds the tree of the snapshot.
    pub(crate) fn put_converted_back(&self, worktree: &Path, aside: &Path) -> std::result::Result<(), GitError> {
        if aside.symlink_metadata().is_err() {
            return Ok(());
        }
        let tracked = self.ok(Invocation::read(worktree, &["ls-files", "-z", "--", ":/"]))?;
        for path in records(&tracked).map(record_path).filter(|path| is_file(&aside.join(path))) {
            put(&aside.join(&path), &worktree.join(&path)).map_err(|e| io_failed("bring back a file", e))?;
        }
        close_folders(aside, worktree).map_err(|e| io_failed("close a folder", e))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::same("i/lf w/lf attr/", false, false)]
    #[case::crlf_in_git_too("i/crlf w/crlf attr/text=auto", true, false)]
    #[case::link("i/ w/ attr/", true, false)]
    #[case::binary("i/-text w/-text attr/text=auto eol=lf", true, false)]
    #[case::crlf_only_on_disk("i/lf w/crlf attr/text=auto", false, true)]
    #[case::binary_declared_as_text("i/-text w/-text attr/text", false, true)]
    #[case::lf_that_becomes_crlf("i/lf w/lf attr/text eol=crlf", false, true)]
    #[case::lf_that_becomes_crlf_by_a_setting("i/lf w/lf attr/", true, true)]
    fn given_line_ends_when_judging_then_only_what_git_may_change_is_kept(
        #[case] ends: &str,
        #[case] writes_crlf: bool,
        #[case] expected: bool,
    ) {
        // Given
        let judge = |ends| may_change(ends, writes_crlf);

        // When
        let result = judge(ends);

        // Then
        assert_eq!(result, expected);
    }
}
