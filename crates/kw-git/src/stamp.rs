//! Notices worktrees that somebody else makes, removes, or switches to another branch. Asked every few seconds for every
//! project, so no git runs for it.

use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Longer than any path or branch.
const LARGEST: u64 = 16 * 1024;

fn read(path: &Path) -> Option<Vec<u8>> {
    // A pipe would make us wait for a writer.
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut content = Vec::new();
    File::open(path).ok()?.take(LARGEST).read_to_end(&mut content).ok()?;
    Some(content)
}

/// Where the repository keeps its data, for the root of its main working tree or of a bare one.
fn data(root: &Path) -> Option<PathBuf> {
    let link = root.join(".git");
    let own = match read(&link) {
        Some(content) => root.join(crate::output_path(content.strip_prefix(b"gitdir: ")?)),
        None if link.is_dir() => link,
        None => root.to_path_buf(),
    };
    own.join("HEAD").is_file().then_some(own)
}

/// The branch, for a repository or one of its worktrees. With reftables `HEAD` always says the same, and the list of
/// tables is another one after every change.
fn head(data: &Path) -> [Option<Vec<u8>>; 2] {
    [data.join("HEAD"), data.join("reftable/tables.list")].map(|file| read(&file))
}

/// Something else as soon as `git worktree list` would say something else. None when the repository is not there.
pub fn stamp(root: &Path) -> Option<u64> {
    let data = data(root)?;
    let mut stamp = DefaultHasher::new();
    head(&data).hash(&mut stamp);
    let entries = std::fs::read_dir(data.join("worktrees")).into_iter().flatten().flatten();
    let mut entries: Vec<_> = entries.map(|entry| entry.path()).collect();
    entries.sort();
    for entry in entries {
        let place = read(&entry.join("gitdir"));
        let link = place.as_deref().map(|place| entry.join(crate::output_path(place)));
        // Another worktree may be in its place by now.
        let content = link.as_deref().and_then(read);
        let is_locked = entry.join("locked").symlink_metadata().is_ok();
        let head = head(&entry);
        (entry, head, place, content, is_locked).hash(&mut stamp);
    }
    Some(stamp.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_repository_with_reftables_when_a_branch_is_switched_then_the_stamp_is_another_one() {
        // Given: as git 2.45 and newer write it.
        let dir = tempfile::tempdir().unwrap();
        let (own, linked) = (dir.path().join(".git"), dir.path().join(".git/worktrees/fix"));
        [&own, &linked].into_iter().for_each(|data| {
            std::fs::create_dir_all(data.join("reftable")).unwrap();
            std::fs::write(data.join("HEAD"), "ref: refs/heads/.invalid\n").unwrap();
            std::fs::write(data.join("reftable/tables.list"), "1.ref\n").unwrap();
        });
        let before = stamp(dir.path());

        // When
        std::fs::write(linked.join("reftable/tables.list"), "1.ref\n2.ref\n").unwrap();
        let in_linked = stamp(dir.path());
        std::fs::write(own.join("reftable/tables.list"), "1.ref\n2.ref\n").unwrap();
        let in_main = stamp(dir.path());

        // Then
        assert!(before.is_some() && before != in_linked && in_linked != in_main);
    }
}
