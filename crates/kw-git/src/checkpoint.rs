//! Keeps the files of a worktree in a folder outside of the repository, and brings them back.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use kw_app::ports::{Checkpoints, GitError};
use kw_core::checkpoint::{MOST_CLOSED, Saved};
use kw_core::evidence::Changed;
use kw_core::path::{CanonicalPath, FileName};
use kw_core::source_control::parse_line_counts;

use crate::converted::records;
use crate::rehearsal::{failed, has_git, large_among, left_out, name_status};
use crate::run::Invocation;
use crate::snapshot::copy_with_time;
use crate::{SystemGit, record_path, text};

/// After that nothing has the same time as an index that is made then, also where clocks of file systems are coarse.
const SECOND: Duration = Duration::from_millis(1100);

/// The filters of git-lfs and git-annex keep what they are given in the repository. Without them the files themselves are
/// kept here, and when they are brought back these filters pass on what is not one of their pointers.
const TAKING: &[&str] = &[
    "filter.lfs.clean=",
    "filter.lfs.process=",
    "filter.lfs.required=false",
    "filter.annex.clean=",
    "filter.annex.process=",
    "filter.annex.required=false",
    "advice.addEmbeddedRepo=false",
];

/// An index of ours with all files as they are now.
struct Capture {
    scratch: tempfile::TempDir,
    index: PathBuf,
    saved: Saved,
    /// A file is not older than the index, by the seconds that git goes by. Git would compare it by its content, for which it
    /// runs the filters that were left out here.
    is_fresh: bool,
}

/// Git beside the repository: it writes objects only to `store`, and finds the others where they are.
struct Aside<'a> {
    git: &'a SystemGit,
    worktree: &'a Path,
    store: &'a Path,
}

fn mode_at(path: &Path) -> Option<u32> {
    path.symlink_metadata().ok().filter(std::fs::Metadata::is_file).map(|file| file.permissions().mode() & 0o7777)
}

fn seconds_of(path: &Path) -> Option<i64> {
    path.symlink_metadata().ok().map(|file| file.mtime())
}

fn is_closed(mode: u32) -> bool {
    mode & 0o077 == 0
}

impl Aside<'_> {
    fn call(&self, index: &Path, settings: &[&str], command: &[&str]) -> Invocation<'_> {
        let mut call = Invocation::write(self.worktree, &[]);
        for setting in
            ["core.fsmonitor=false", "core.splitIndex=false", "core.hooksPath=/dev/null"].iter().chain(settings)
        {
            call = call.args(&["-c", setting]);
        }
        let call = call.args(command).env("GIT_INDEX_FILE", index).env("GIT_NO_LAZY_FETCH", "1");
        call.env("GIT_OBJECT_DIRECTORY", self.store.join("objects"))
    }

    fn open(&self) -> Result<(), GitError> {
        let info = self.store.join("objects/info");
        std::fs::create_dir_all(&info).map_err(failed("folder for checkpoints"))?;
        let objects = ["rev-parse", "--path-format=absolute", "--git-path", "objects"];
        let mut objects = crate::output_path(&self.git.ok(Invocation::read(self.worktree, &objects))?).into_os_string();
        objects.push("\n");
        std::fs::write(info.join("alternates"), objects.as_bytes()).map_err(failed("folder for checkpoints"))
    }

    fn capture(&self) -> Result<Capture, GitError> {
        if !has_git(self.worktree) {
            return Err(GitError::Refused("it is no worktree of git any more".into()));
        }
        // Git would neither store nor bring back what such a checkout does not show, and would not say so.
        if self.git.flag(self.worktree, "core.sparseCheckout")? == Some(true) {
            return Err(GitError::Refused("a sparse checkout has no checkpoints".into()));
        }
        self.open()?;
        let head = self.git.commit_of(self.worktree, "HEAD")?;
        let head = head.ok_or_else(|| GitError::Refused("its branch has no commit".into()))?;
        let scratch = tempfile::tempdir_in(self.store).map_err(failed("temporary index"))?;
        let index = scratch.path().join("index");
        match copy_with_time(&self.git.git_dir(self.worktree)?.join("index"), &index) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed("copy index")(e)),
            _ => {}
        }
        let new = self.git.ok(self.call(&index, TAKING, &["ls-files", "--others", "--exclude-standard", "-z"]))?;
        let changed = self.git.ok(self.call(&index, TAKING, &["diff-files", "--name-only", "-z"]))?;
        let mut omitted = left_out(self.worktree, &new)?;
        omitted.extend(large_among(self.worktree, &changed));
        let mut wanted = b":/".to_vec();
        for path in &omitted {
            wanted.extend([b"\0:(top,exclude,literal)", path.as_os_str().as_bytes()].concat());
        }
        let list = scratch.path().join("paths");
        std::fs::write(&list, wanted).map_err(failed("list of files"))?;
        let add = ["add", "--all", "--pathspec-file-nul", "--pathspec-from-file"];
        self.git.ok(self.call(&index, TAKING, &add).arg(&list))?;
        let tree = text(&self.git.ok(self.call(&index, TAKING, &["write-tree"]))?);
        // Also of files that are committed: git would bring them back open to everybody.
        let all = self.git.ok(self.call(&index, &[], &["ls-files", "-z"]))?;
        let closed = records(&all).map(record_path).filter_map(|path| {
            let mode = mode_at(&self.worktree.join(&path)).filter(|mode| is_closed(*mode))?;
            Some((FileName(path), mode))
        });
        let mut closed: Vec<_> = closed.take(MOST_CLOSED + 1).collect();
        let is_closed = closed.len() > MOST_CLOSED;
        if is_closed {
            closed.clear();
        }
        // Folders in the list are other repositories, which nobody expects to go back.
        let omitted = omitted.into_iter().filter(|path| !path.as_os_str().as_bytes().ends_with(b"/"));
        let saved = Saved { head, tree, omitted: omitted.map(FileName).collect(), closed, is_closed };
        let taken = seconds_of(&index).unwrap_or_default();
        let mut own = records(&new).chain(records(&changed)).map(record_path);
        let is_fresh = own.any(|path| seconds_of(&self.worktree.join(path)).is_some_and(|time| time >= taken));
        Ok(Capture { scratch, index, saved, is_fresh })
    }

    /// The tree of a checkpoint, with `staying` as they are now, also when one of them is a folder by now.
    fn goal(
        &self,
        capture: &Capture,
        other: &Path,
        tree: &str,
        staying: &BTreeSet<FileName>,
    ) -> Result<String, GitError> {
        if staying.is_empty() {
            return Ok(tree.to_owned());
        }
        let index = capture.scratch.path().join("goal");
        let call = |command: &[&str]| {
            self.call(&index, &[], command).env("GIT_ALTERNATE_OBJECT_DIRECTORIES", other.join("objects"))
        };
        self.git.ok(call(&["read-tree", tree]))?;
        let staying: HashSet<&Path> = staying.iter().map(|name| name.0.as_path()).collect();
        let stays = |path: &Path| path.ancestors().any(|place| staying.contains(place));
        let theirs = self.git.ok(call(&["ls-files", "-z"]))?;
        let own = self.git.ok(self.call(&capture.index, &[], &["ls-files", "--stage", "-z"]))?;
        let mut wanted = Vec::new();
        for path in records(&theirs).map(record_path).filter(|path| stays(path)) {
            // Without a mode it is taken out, whatever object is named.
            wanted.extend([format!("0 {tree}\t").as_bytes(), path.as_os_str().as_bytes(), b"\0"].concat());
        }
        for entry in records(&own) {
            let Some(at) = entry.iter().position(|byte| *byte == b'\t') else { continue };
            if stays(&record_path(&entry[at + 1..])) {
                wanted.extend([entry, b"\0"].concat());
            }
        }
        let mut change = call(&["update-index", "-z", "--index-info"]);
        change.input = Some(wanted);
        self.git.ok(change)?;
        self.git.ok(call(&["write-tree"])).map(|tree| text(&tree))
    }
}

/// The folder on the way to a file that has become a repository of its own, whose files are not ours to change.
fn repository_above<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    let parents = path.ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty());
    parents.filter(|parent| root.join(parent).join(".git").symlink_metadata().is_ok()).last()
}

/// The first thing at a place where a file has to go, or on the way to it, that is not in `kept`. Git would delete what it
/// ignores there.
fn in_the_way(root: &Path, path: &Path, kept: &HashSet<PathBuf>) -> Result<Option<PathBuf>, GitError> {
    let parents: Vec<_> = path.ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty()).collect();
    for parent in parents.into_iter().rev() {
        match root.join(parent).symlink_metadata() {
            Ok(found) if found.is_dir() => {}
            Ok(_) => return Ok((!kept.contains(parent)).then(|| parent.to_owned())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed("look at a file")(e)),
        }
    }
    let mut open = vec![path.to_owned()];
    while let Some(path) = open.pop() {
        match root.join(&path).symlink_metadata() {
            Ok(found) if found.is_dir() => {
                for entry in std::fs::read_dir(root.join(&path)).map_err(failed("look at a folder"))? {
                    open.push(path.join(entry.map_err(failed("look at a folder"))?.file_name()));
                }
            }
            Ok(_) if !kept.contains(&path) => return Ok(Some(path)),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(failed("look at a file")(e)),
        }
    }
    Ok(None)
}

impl Checkpoints for SystemGit {
    fn save(&self, worktree: &CanonicalPath, store: &Path) -> Result<Saved, GitError> {
        let aside = Aside { git: self, worktree: worktree.as_path(), store };
        aside.capture().map(|capture| capture.saved)
    }

    fn between(
        &self,
        worktree: &CanonicalPath,
        stores: [&Path; 2],
        from: &str,
        to: &str,
    ) -> Result<Vec<Changed>, GitError> {
        let aside = Aside { git: self, worktree: worktree.as_path(), store: stores[1] };
        let compare = ["diff-tree", "-r", "--name-status", "--no-renames", "-z", from, to, "--"];
        let call = aside.call(Path::new("no-index"), &[], &compare);
        let call = call.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", stores[0].join("objects"));
        self.ok(call).map(|names| name_status(&names))
    }

    fn lines(&self, worktree: &CanonicalPath, stores: [&Path; 2], from: &str, to: &str) -> Result<u32, GitError> {
        let aside = Aside { git: self, worktree: worktree.as_path(), store: stores[1] };
        let count =
            ["diff-tree", "-r", "--numstat", "--no-renames", "--no-textconv", "--no-ext-diff", "-z", from, to, "--"];
        let call = aside.call(Path::new("no-index"), &[], &count);
        let counts = self.ok(call.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", stores[0].join("objects")))?;
        let lines = parse_line_counts(&counts).into_values();
        Ok(lines.fold(0, |sum: u32, count| sum.saturating_add(count.added).saturating_add(count.removed)))
    }

    fn discard(&self, folder: &Path) -> Result<(), GitError> {
        match std::fs::remove_dir_all(folder) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed("delete checkpoints")(e)),
            _ => Ok(()),
        }
    }

    fn bring_back(
        &self,
        worktree: &CanonicalPath,
        stores: [&Path; 2],
        now: &Saved,
        then: &Saved,
    ) -> Result<Vec<Changed>, GitError> {
        let place = worktree.as_path();
        let aside = Aside { git: self, worktree: place, store: stores[0] };
        let mut capture = aside.capture()?;
        if capture.is_fresh {
            std::thread::sleep(SECOND);
            capture = aside.capture()?;
        }
        if capture.saved.tree != now.tree {
            return Err(GitError::Refused("somebody is changing files there; try again".into()));
        }
        let goal = aside.goal(&capture, stores[1], &then.tree, &then.staying(now))?;
        let changes = self.between(worktree, [stores[1], stores[0]], &now.tree, &goal)?;
        let kept = self.ok(aside.call(&capture.index, &[], &["ls-files", "-z"]))?;
        let kept: HashSet<_> = records(&kept).map(record_path).collect();
        if let Some(folder) = changes.iter().find_map(|file| repository_above(place, &file.path.0)) {
            let name = FileName(folder.to_owned()).shown();
            let message = format!("{name} is another repository by now; move it away first");
            return Err(GitError::Refused(message));
        }
        for file in changes.iter().filter(|file| !file.is_gone) {
            if let Some(path) = in_the_way(place, &file.path.0, &kept)? {
                let name = FileName(path).shown();
                let message = format!("{name} is there and is not in any checkpoint; move it away first");
                return Err(GitError::Refused(message));
            }
        }
        let closed: HashMap<_, _> = then.closed.iter().map(|(name, mode)| (name, *mode)).collect();
        let modes: Vec<_> = changes
            .iter()
            .filter(|file| !file.is_gone)
            .map(|file| {
                let path = place.join(&file.path.0);
                let known = closed.get(&file.path).copied().or(then.is_closed.then_some(0o600));
                (known.or_else(|| mode_at(&path).filter(|mode| is_closed(*mode))), path)
            })
            .collect();
        // Reads all that is going to be written. Git deletes the old files first, and only then notices that the repository has
        // cleaned up what a checkpoint had in common with it.
        let read = ["diff-tree", "-r", "--numstat", "--no-renames", "--no-textconv", "--no-ext-diff", "-z"];
        let read = aside.call(&capture.index, &[], &read).args(&[&now.tree, &goal, "--"]);
        let read = self.ok(read.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", stores[1].join("objects")));
        read.map_err(|_| GitError::Refused("git has cleaned up files of this checkpoint".into()))?;
        // Git checks each file again before it writes, and changes none when one is not as in the index.
        let read = aside.call(&capture.index, &[], &["read-tree", "-m", "-u", &now.tree, &goal]);
        self.ok(read.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", stores[1].join("objects")))?;
        for (mode, path) in modes {
            if let Some((mode, now)) = mode.zip(mode_at(&path)) {
                // Whether it can be run comes from the checkpoint.
                let mode = mode & 0o666 | now & 0o100;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
                    .map_err(failed("mode of a file"))?;
            }
        }
        Ok(changes)
    }
}
