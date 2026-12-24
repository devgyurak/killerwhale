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

/// Something else as soon as `git worktree list` would say something else. None when the repository is not there.
pub fn stamp(root: &Path) -> Option<u64> {
    let data = data(root)?;
    let mut stamp = DefaultHasher::new();
    read(&data.join("HEAD")).hash(&mut stamp);
    let entries = std::fs::read_dir(data.join("worktrees")).into_iter().flatten().flatten();
    let mut entries: Vec<_> = entries.map(|entry| entry.path()).collect();
    entries.sort();
    for entry in entries {
        let place = read(&entry.join("gitdir"));
        let link = place.as_deref().map(|place| entry.join(crate::output_path(place)));
        // Another worktree may be in its place by now.
        let content = link.as_deref().and_then(read);
        let is_locked = entry.join("locked").symlink_metadata().is_ok();
        let head = read(&entry.join("HEAD"));
        (entry, head, place, content, is_locked).hash(&mut stamp);
    }
    Some(stamp.finish())
}
