//! Files that git changes when it stores or checks them out: filters, line ends, encodings. What git stores of them may be
//! less than what was on disk, so an archive keeps the files themselves.

use std::collections::BTreeSet;
use std::io::{ErrorKind, Result};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use kw_app::ports::GitError;
use kw_core::archive::Snapshot;

use crate::run::Invocation;
use crate::snapshot::io_failed;
use crate::{SystemGit, output_path, text};

const ATTRIBUTES: &[&str] = &["filter", "ident", "working-tree-encoding"];
/// Exists only for a moment, next to a file that is replaced.
const INCOMING: &str = ".killerwhale-incoming";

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
    let incoming = target.with_file_name(INCOMING);
    match std::fs::remove_file(&incoming) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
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

fn records(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output.split(|b| *b == 0).filter(|record| !record.is_empty())
}

impl SystemGit {
    /// Files of the snapshot that git may not bring back byte for byte.
    pub(crate) fn converted(
        &self,
        worktree: &Path,
        snapshot: &Snapshot,
    ) -> std::result::Result<Vec<PathBuf>, GitError> {
        let (_scratch, index) = self.scratch(&self.git_dir(worktree)?)?;
        self.ok(Invocation::write(worktree, &["read-tree", &snapshot.work]).env("GIT_INDEX_FILE", index.path()))?;
        let list = |args: &[&str]| self.ok(Invocation::read(worktree, args).env("GIT_INDEX_FILE", index.path()));
        let mut found = BTreeSet::new();
        for attribute in ATTRIBUTES {
            let without = format!(":(top,exclude,attr:!{attribute})");
            found.extend(records(&list(&["ls-files", "-z", "--", ":/", &without])?).map(output_path));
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
            if may_change(&String::from_utf8_lossy(&record[..tab]), writes_crlf) {
                found.insert(output_path(&record[tab + 1..]));
            }
        }
        Ok(found.into_iter().filter(|path| is_file(&worktree.join(path))).collect())
    }

    /// Replaces what git has just checked out by the kept files. The index holds the tree of the snapshot.
    pub(crate) fn put_converted_back(&self, worktree: &Path, aside: &Path) -> std::result::Result<(), GitError> {
        if aside.symlink_metadata().is_err() {
            return Ok(());
        }
        let tracked = self.ok(Invocation::read(worktree, &["ls-files", "-z", "--", ":/"]))?;
        for path in records(&tracked).map(output_path).filter(|path| is_file(&aside.join(path))) {
            put(&aside.join(&path), &worktree.join(&path)).map_err(|e| io_failed("bring back a file", e))?;
        }
        Ok(())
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
