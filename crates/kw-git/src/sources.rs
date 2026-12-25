//! Which files a project has before and after a change, and what is in them. For whoever reads all of them, so the text of
//! many files comes from one git.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use kw_app::ports::GitError;
use kw_core::path::CanonicalPath;
use kw_core::source_control::Scope;

use crate::run::Invocation;
use crate::source_control::{PLAIN_DIFF, failed, is_led_away, place};
use crate::{SystemGit, record_path, text};

/// Where one version of a file is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Version {
    Disk,
    Stored(String),
}

/// A file that is the same before and after has the same version twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub path: PathBuf,
    pub before: Option<Version>,
    pub after: Option<Version>,
}

impl SourceFile {
    pub fn is_changed(&self) -> bool {
        self.before != self.after
    }
}

/// Ordinary files of a commit, by path. Links and submodules are left out.
type Tree = HashMap<PathBuf, String>;

impl SystemGit {
    /// The files that `wants` takes. `scope` names its base. None compares nothing, and lists the files as they are.
    pub fn sources(
        &self,
        worktree: &CanonicalPath,
        scope: Option<&Scope>,
        wants: impl Fn(&Path) -> bool,
    ) -> Result<Vec<SourceFile>, GitError> {
        let dir = worktree.as_path();
        let from = match scope {
            None => None,
            Some(Scope::Uncommitted) => self.commit_of(dir, "HEAD")?,
            Some(Scope::Since(base)) => Some(self.fork_point(worktree, base.as_deref().unwrap_or("HEAD"))?),
            Some(Scope::Incoming(base)) => {
                let before = self.tree(dir, &self.fork_point(worktree, base)?, &wants)?;
                return Ok(paired(before, self.tree(dir, &self.existing_commit(worktree, base)?, &wants)?));
            }
            Some(Scope::Commit(commit)) => {
                let commit = self.existing_commit(worktree, commit)?;
                let parent = self.commit_of(dir, &format!("{commit}^"))?;
                let before = parent.map_or_else(|| Ok(Tree::new()), |parent| self.tree(dir, &parent, &wants))?;
                return Ok(paired(before, self.tree(dir, &commit, &wants)?));
            }
        };
        let list = ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--full-name"];
        let now = self.ok(Invocation::read(dir, &list))?;
        let now: HashSet<_> =
            now.split(|byte| *byte == 0).filter(|record| !record.is_empty()).map(record_path).collect();
        let mut before = from.as_ref().map_or_else(|| Ok(Tree::new()), |from| self.tree(dir, from, &wants))?;
        let changed: HashSet<_> = match &from {
            None => HashSet::new(),
            Some(from) => {
                let diff = Invocation::read(dir, PLAIN_DIFF).args(&["-z", "--name-only", "--no-renames", from, "--"]);
                self.ok(diff)?.split(|byte| *byte == 0).map(record_path).collect()
            }
        };
        let mut files: Vec<_> = now
            .into_iter()
            .filter(|path| wants(path))
            .map(|path| {
                let old = before.remove(&path).map(Version::Stored);
                let is_same = scope.is_none() || old.is_some() && !changed.contains(&path);
                SourceFile { before: if is_same { Some(Version::Disk) } else { old }, after: Some(Version::Disk), path }
            })
            .collect();
        files.extend(before.into_iter().map(|(path, id)| SourceFile {
            path,
            before: Some(Version::Stored(id)),
            after: None,
        }));
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    fn tree(&self, dir: &Path, commit: &str, wants: &impl Fn(&Path) -> bool) -> Result<Tree, GitError> {
        let output = self.ok(Invocation::read(dir, &["ls-tree", "-r", "-z", "--full-tree", commit]))?;
        let entry = |record: &[u8]| {
            // `mode kind id`, then the path after a tab.
            let (head, path) = record.split_at(record.iter().position(|byte| *byte == b'\t')?);
            let head = std::str::from_utf8(head).ok()?;
            let [mode, "blob", id] = head.split(' ').collect::<Vec<_>>()[..] else { return None };
            let path = record_path(&path[1..]);
            (mode.starts_with("100") && wants(&path)).then(|| (path, id.to_owned()))
        };
        Ok(output.split(|byte| *byte == 0).filter_map(entry).collect())
    }

    /// The contents, in the same order. None for what is gone, no ordinary file, or larger than `most` bytes.
    pub fn contents(
        &self,
        worktree: &CanonicalPath,
        files: &[(&Path, &Version)],
        most: u64,
    ) -> Result<Vec<Option<Vec<u8>>>, GitError> {
        let ids: BTreeSet<&str> = files
            .iter()
            .filter_map(|(_, version)| match version {
                Version::Stored(id) => Some(id.as_str()),
                Version::Disk => None,
            })
            .collect();
        let stored = self.blobs(worktree.as_path(), &ids.into_iter().collect::<Vec<_>>(), most)?;
        let content = |(path, version): &(&Path, &Version)| match version {
            // Two files with the same content have the same id.
            Version::Stored(id) => Ok(stored.get(id.as_str()).cloned()),
            Version::Disk => on_disk(worktree, path, most),
        };
        files.iter().map(content).collect()
    }

    fn blobs(&self, dir: &Path, ids: &[&str], most: u64) -> Result<HashMap<String, Vec<u8>>, GitError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ask = |how: &str, ids: &[&str]| {
            let input = Some((ids.join("\n") + "\n").into_bytes());
            self.ok(Invocation { input, ..Invocation::read(dir, &["cat-file", how]) })
        };
        // Sizes first: one large file would take the memory for all.
        let sizes = text(&ask("--batch-check", ids)?);
        let is_small = |line: &&str| {
            let mut fields = line.split(' ').skip(1);
            fields.next() == Some("blob")
                && fields.next().and_then(|size| size.parse().ok()).is_some_and(|size: u64| size <= most)
        };
        let small: Vec<_> = sizes.lines().filter(is_small).filter_map(|line| line.split(' ').next()).collect();
        if small.is_empty() {
            return Ok(HashMap::new());
        }
        let output = ask("--batch", &small)?;
        let broken = || failed("cat-file", "its answer cannot be read");
        let (mut rest, mut blobs) = (&output[..], HashMap::new());
        while !rest.is_empty() {
            let end = rest.iter().position(|byte| *byte == b'\n').ok_or_else(broken)?;
            let head = std::str::from_utf8(&rest[..end]).map_err(|_| broken())?;
            let [id, "blob", size] = head.split(' ').collect::<Vec<_>>()[..] else { return Err(broken()) };
            let size: usize = size.parse().map_err(|_| broken())?;
            let content = rest.get(end + 1..end + 1 + size).ok_or_else(broken)?;
            blobs.insert(id.to_owned(), content.to_vec());
            rest = rest.get(end + size + 2..).unwrap_or_default();
        }
        Ok(blobs)
    }
}

fn paired(before: Tree, after: Tree) -> Vec<SourceFile> {
    let mut files: BTreeMap<PathBuf, (Option<String>, Option<String>)> = BTreeMap::new();
    for (path, id) in before {
        files.entry(path).or_default().0 = Some(id);
    }
    for (path, id) in after {
        files.entry(path).or_default().1 = Some(id);
    }
    let file = |(path, (before, after)): (PathBuf, (Option<String>, Option<String>))| SourceFile {
        path,
        before: before.map(Version::Stored),
        after: after.map(Version::Stored),
    };
    files.into_iter().map(file).collect()
}

/// An agent may be writing or deleting it right now, so one that cannot be read is no reason to give up on the others.
fn on_disk(worktree: &CanonicalPath, path: &Path, most: u64) -> Result<Option<Vec<u8>>, GitError> {
    let file = place(worktree, path)?;
    let is_small = |meta: std::fs::Metadata| meta.is_file() && meta.len() <= most;
    if is_led_away(worktree, path)? || !file.symlink_metadata().is_ok_and(is_small) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(&file).and_then(|file| file.take(most + 1).read_to_end(&mut bytes));
    Ok((read.is_ok() && bytes.len() as u64 <= most).then_some(bytes))
}
