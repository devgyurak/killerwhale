//! Copies files and folders from elsewhere, so that a half copy is never seen under its name.

use std::ffi::OsStr;
use std::fs::{File, Metadata, OpenOptions, Permissions};
use std::io::{Error, ErrorKind, Read, Result};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rustix::fs::OFlags;

/// Names that are tried for a copy that is not whole yet.
const MOST_PARTS: u32 = 100;
/// How much of a file is copied before somebody can stop it again.
const PIECE: u64 = 64 * 1024 * 1024;
/// No two copies of this process ever have the same name, or one could take away the other.
static NEXT: AtomicU64 = AtomicU64::new(0);

fn beginning() -> String {
    format!(".killerwhale-copy-{}-", std::process::id())
}

/// Is it a copy that this process is making? What another one has left behind can be seen, and deleted.
pub(crate) fn is_part(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(beginning().as_bytes())
}

/// A copy under a name of its own. Goes away unless it is kept.
pub(crate) struct Part {
    path: PathBuf,
    is_kept: bool,
}

impl Part {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// It has got its real name.
    pub(crate) fn keep(mut self) {
        self.is_kept = true;
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if self.is_kept {
            return;
        }
        // Neither follows links. When it fails, the reason of the copy that failed is still what the user has to know.
        let _ = match self.path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&self.path),
            _ => std::fs::remove_file(&self.path),
        };
    }
}

/// What it was that failed, and why.
type Failed = (PathBuf, Error);

/// Never open to more people than the first one. The user can always write it, as in Orca: a folder that is read-only
/// could not be deleted again.
fn mode(meta: &Metadata) -> u32 {
    meta.mode() & 0o777 | if meta.is_dir() { 0o700 } else { 0o200 }
}

fn go_on(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Relaxed) { Err(Error::other("it was stopped")) } else { Ok(()) }
}

fn make_folder(path: &Path) -> Result<()> {
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

fn copy_file(from: &Path, to: &Path, stop: &AtomicBool) -> Result<()> {
    go_on(stop)?;
    // A device or pipe would block, and by now it may be a link.
    let careful = (OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::NOFOLLOW).bits().cast_signed();
    let mut source = OpenOptions::new().read(true).custom_flags(careful).open(from)?;
    let meta = source.metadata()?;
    if !meta.is_file() {
        return Err(Error::new(ErrorKind::InvalidInput, "it is no file any more"));
    }
    let mut target: File = OpenOptions::new().write(true).create_new(true).mode(0o600).open(to)?;
    while std::io::copy(&mut Read::by_ref(&mut source).take(PIECE), &mut target)? > 0 {
        go_on(stop)?;
    }
    target.set_permissions(Permissions::from_mode(mode(&meta)))
}

/// Finds a name in the folder that nobody has, and makes a file or folder with it.
fn begin(folder: &Path, make: impl Fn(&Path) -> Result<()>) -> Result<Part> {
    for _ in 0..MOST_PARTS {
        let path = folder.join(format!("{}{}", beginning(), NEXT.fetch_add(1, Ordering::Relaxed)));
        // Left behind by an earlier process with the same number.
        if path.symlink_metadata().is_ok() {
            continue;
        }
        match make(&path) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => {
                drop(Part { path, is_kept: false });
                return Err(e);
            }
            Ok(()) => return Ok(Part { path, is_kept: false }),
        }
    }
    Err(Error::new(ErrorKind::AlreadyExists, "copies that were never finished are in the way"))
}

/// Copies a file or folder into `folder`, under a name for the time being. Tells how much was left out.
pub(crate) fn copy_whole(from: &Path, folder: &Path, stop: &AtomicBool) -> std::result::Result<(Part, usize), Failed> {
    let at = |path: &Path| {
        let path = path.to_path_buf();
        move |e| (path, e)
    };
    let meta = from.symlink_metadata().map_err(at(from))?;
    if !meta.is_dir() {
        return begin(folder, |path| copy_file(from, path, stop)).map(|part| (part, 0)).map_err(at(from));
    }
    let part = begin(folder, make_folder).map_err(at(from))?;
    let mut left_out = 0;
    let mut waiting = vec![(from.to_path_buf(), part.path.clone())];
    // Others may get in only once everything is there.
    let mut modes = vec![(part.path.clone(), mode(&meta))];
    while let Some((source, target)) = waiting.pop() {
        for entry in std::fs::read_dir(&source).map_err(at(&source))? {
            let entry = entry.map_err(at(&source))?;
            go_on(stop).map_err(at(from))?;
            let (path, to) = (entry.path(), target.join(entry.file_name()));
            let kind = entry.file_type().map_err(at(&path))?;
            if kind.is_dir() {
                make_folder(&to).map_err(at(&path))?;
                modes.push((to.clone(), mode(&entry.metadata().map_err(at(&path))?)));
                waiting.push((path, to));
            } else if kind.is_file() {
                copy_file(&path, &to, stop).map_err(at(&path))?;
            } else {
                left_out += 1;
            }
        }
    }
    for (path, mode) in modes {
        std::fs::set_permissions(&path, Permissions::from_mode(mode)).map_err(at(&path))?;
    }
    Ok((part, left_out))
}
