#![allow(unsafe_code, reason = "kqueue and statfs are system call boundaries")]

//! Watches visible paths of a worktree without following folders.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kw_app::ports::{WatchError, WatchPaths, Watched, Watches};
use kw_core::files::is_inside;
use kw_core::path::CanonicalPath;

/// The most watched paths that all connections of a daemon share.
const MOST_WATCHES: usize = 64;
/// Watch connections need sockets and a kqueue besides the watched paths.
const MOST_CONNECTIONS: usize = 8;
/// Quiet time after an event before a batch goes out.
const SETTLE: Duration = Duration::from_millis(20);
/// Longest time that a batch waits for more events.
const MOST_SETTLE: Duration = Duration::from_millis(100);
/// How often watched paths are resolved again although the kernel reports nothing.
const REVALIDATE: Duration = Duration::from_secs(30);
/// How often an unreadable path is tried again, so a permission change is noticed soon.
const RETRY_SKIPPED: Duration = Duration::from_secs(2);

pub struct FileWatches {
    used: Arc<Mutex<usize>>,
    connections: Arc<Mutex<usize>>,
    pending: Arc<Mutex<HashSet<PathBuf>>>,
    #[cfg(target_os = "linux")]
    inotify: Mutex<Option<Arc<linux::LinuxInotify>>>,
}

impl Default for FileWatches {
    fn default() -> Self {
        Self::new()
    }
}

impl FileWatches {
    pub fn new() -> Self {
        Self {
            used: Arc::new(Mutex::new(0)),
            connections: Arc::new(Mutex::new(0)),
            pending: Arc::new(Mutex::new(HashSet::new())),
            #[cfg(target_os = "linux")]
            inotify: Mutex::new(None),
        }
    }

    fn claim(&self, root: &Path) -> Result<Pending, WatchError> {
        let mut pending = self.pending.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
        if !pending.insert(root.to_path_buf()) {
            return Err(WatchError::Pending);
        }
        Ok(Pending { pending: self.pending.clone(), root: root.to_path_buf() })
    }

    #[cfg(target_os = "macos")]
    fn open_watch(&self, resolved: Resolved, reservation: Reservation) -> Result<Box<dyn Watched>, WatchError> {
        let watch = mac::KqueueWatch::new(resolved, reservation)?;
        Ok(Box::new(watch))
    }

    #[cfg(target_os = "linux")]
    fn open_watch(&self, resolved: Resolved, reservation: Reservation) -> Result<Box<dyn Watched>, WatchError> {
        let inotify = {
            let mut slot = self.inotify.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
            if let Some(existing) = slot.as_ref().filter(|own| own.is_alive()) {
                existing.clone()
            } else {
                let fresh = Arc::new(linux::LinuxInotify::new().map_err(|_| WatchError::Unavailable)?);
                *slot = Some(fresh.clone());
                fresh
            }
        };
        let watch = linux::LinuxWatch::new(inotify, &resolved, reservation)?;
        Ok(Box::new(watch))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn open_watch(&self, _resolved: Resolved, _reservation: Reservation) -> Result<Box<dyn Watched>, WatchError> {
        Err(WatchError::Unavailable)
    }
}

impl Watches for FileWatches {
    fn watch(&self, root: &CanonicalPath, paths: &WatchPaths) -> Result<Box<dyn Watched>, WatchError> {
        // Claim the root and a connection before touching the disk, so a hung mount cannot pile up threads without
        // bound and cannot take every connection slot from other workspaces.
        let _pending = self.claim(root.as_path())?;
        let reservation = reserve(&self.used, &self.connections)?;
        if is_remote(root.as_path()) {
            return Err(WatchError::Remote);
        }
        let resolved = resolve(root.as_path(), paths)?;
        if resolved.count() == 0 {
            return Err(invalid("no paths to watch"));
        }
        if resolved.is_remote() {
            return Err(WatchError::Remote);
        }
        if !descriptors_available(resolved.count() + 4) {
            return Err(WatchError::LowDescriptors);
        }
        reservation.resize(resolved.count())?;
        self.open_watch(resolved, reservation)
    }
}

fn descriptors_available(needed: usize) -> bool {
    let limit = rustix::process::getrlimit(rustix::process::Resource::Nofile).current;
    let Some(limit) = limit else { return true };
    let dir = if cfg!(target_os = "macos") { "/dev/fd" } else { "/proc/self/fd" };
    let Ok(open) = std::fs::read_dir(dir).map(Iterator::count) else { return true };
    open.saturating_add(needed).saturating_add(64) <= usize::try_from(limit).unwrap_or(usize::MAX)
}

struct Pending {
    pending: Arc<Mutex<HashSet<PathBuf>>>,
    root: PathBuf,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&self.root);
        }
    }
}

struct Reservation {
    used: Arc<Mutex<usize>>,
    connections: Arc<Mutex<usize>>,
    count: Arc<AtomicUsize>,
    owner: bool,
}

impl Reservation {
    #[cfg(target_os = "linux")]
    fn branch(&self) -> Self {
        Self { used: self.used.clone(), connections: self.connections.clone(), count: self.count.clone(), owner: false }
    }

    fn resize(&self, new_count: usize) -> Result<(), WatchError> {
        if new_count > MOST_WATCHES {
            return Err(WatchError::TooMany);
        }
        let mut used = self.used.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
        let old = self.count.load(Ordering::Relaxed);
        if new_count > old {
            let extra = new_count - old;
            if used.saturating_add(extra) > MOST_WATCHES {
                return Err(WatchError::Busy);
            }
            *used += extra;
        } else {
            *used = used.saturating_sub(old - new_count);
        }
        self.count.store(new_count, Ordering::Relaxed);
        Ok(())
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.owner {
            return;
        }
        let count = self.count.load(Ordering::Relaxed);
        if let Ok(mut used) = self.used.lock() {
            *used = used.saturating_sub(count);
        }
        if let Ok(mut connections) = self.connections.lock() {
            *connections = connections.saturating_sub(1);
        }
    }
}

fn reserve(used: &Arc<Mutex<usize>>, connections: &Arc<Mutex<usize>>) -> Result<Reservation, WatchError> {
    let mut open = connections.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
    if *open >= MOST_CONNECTIONS {
        return Err(WatchError::Busy);
    }
    *open += 1;
    Ok(Reservation {
        used: used.clone(),
        connections: connections.clone(),
        count: Arc::new(AtomicUsize::new(0)),
        owner: true,
    })
}

type Identity = (u64, u64);

#[derive(Clone)]
struct DirTarget {
    folders: Vec<PathBuf>,
    helpers: BTreeMap<std::ffi::OsString, Vec<PathBuf>>,
    identity: Option<Identity>,
}

#[derive(Clone)]
struct FileTarget {
    relatives: Vec<PathBuf>,
    exists: bool,
    identity: Option<Identity>,
}

#[derive(Clone)]
struct Resolved {
    root: PathBuf,
    root_identity: Option<Identity>,
    requested: WatchPaths,
    dirs: BTreeMap<PathBuf, DirTarget>,
    files: BTreeMap<PathBuf, FileTarget>,
    skipped: BTreeSet<PathBuf>,
    waiting: Vec<PathBuf>,
    dropped_folders: Vec<PathBuf>,
    dropped_files: Vec<PathBuf>,
    missing: Vec<PathBuf>,
}

impl Resolved {
    fn count(&self) -> usize {
        self.dirs.len() + self.files.len()
    }

    fn is_remote(&self) -> bool {
        self.dirs.keys().any(|path| is_remote(path)) || self.files.keys().any(|path| is_remote(path))
    }
}

fn is_missing(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
        || e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error())
}

fn failed(why: impl Into<String>) -> WatchError {
    WatchError::Failed(why.into())
}

fn invalid(why: impl Into<String>) -> WatchError {
    WatchError::Invalid(why.into())
}

fn identity(path: &Path) -> Option<Identity> {
    use std::os::unix::fs::MetadataExt as _;

    let meta = std::fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

fn dir_entry(path: &Path) -> DirTarget {
    DirTarget { folders: Vec::new(), helpers: BTreeMap::new(), identity: identity(path) }
}

fn note_dir(dirs: &mut BTreeMap<PathBuf, DirTarget>, path: PathBuf, missing_name: std::ffi::OsString, relative: &Path) {
    let dir = dirs.entry(path).or_insert_with_key(|key| dir_entry(key));
    let outputs = dir.helpers.entry(missing_name).or_default();
    if !outputs.iter().any(|own| own == relative) {
        outputs.push(relative.to_path_buf());
    }
}

fn check_relative(path: &Path, is_folder: bool) -> Result<(), WatchError> {
    let is_root = is_folder && path.as_os_str().is_empty();
    if !is_root && !is_inside(path) {
        return Err(invalid(format!("{} is not inside the workspace", path.display())));
    }
    if path.components().any(|part| part.as_os_str().eq_ignore_ascii_case(".git")) {
        return Err(invalid(format!("{} is the data of git", path.display())));
    }
    Ok(())
}

fn inside_root(root: &Path, path: &Path) -> Result<PathBuf, WatchError> {
    if !path.starts_with(root) {
        return Err(failed(format!("{} leads outside the workspace", path.display())));
    }
    Ok(path.to_path_buf())
}

/// Turns an absolute target into a path relative to the root, following existing ancestors so a link may spell the
/// root through another path.
fn relative_inside_root(root: &Path, target: &Path) -> Option<PathBuf> {
    for ancestor in target.ancestors() {
        let Ok(real) = std::fs::canonicalize(ancestor) else { continue };
        let rest = target.strip_prefix(ancestor).ok()?;
        let resolved = if rest.as_os_str().is_empty() { real } else { real.join(rest) };
        return resolved.strip_prefix(root).ok().map(Path::to_path_buf);
    }
    None
}

/// Watches the folder that holds every link on the way to `relative`, including links inside link targets.
fn note_links(root: &Path, relative: &Path, dirs: &mut BTreeMap<PathBuf, DirTarget>) -> Result<(), WatchError> {
    let mut pending: std::collections::VecDeque<std::ffi::OsString> =
        relative.components().map(|part| part.as_os_str().to_os_string()).collect();
    let mut current = root.to_path_buf();
    let mut steps = 0usize;
    while let Some(name) = pending.pop_front() {
        steps += 1;
        if steps > 128 || !current.starts_with(root) {
            break;
        }
        if name == "." {
            continue;
        }
        if name == ".." {
            current.pop();
            continue;
        }
        let next = current.join(&name);
        let meta = match std::fs::symlink_metadata(&next) {
            Ok(meta) => meta,
            Err(e) if is_missing(&e) => {
                if std::fs::metadata(&current).is_ok_and(|meta| meta.is_dir()) {
                    note_dir(dirs, current.clone(), name.clone(), relative);
                }
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => break,
            Err(e) => return Err(failed(e.to_string())),
        };
        if meta.file_type().is_symlink() {
            check_git(root, &current, relative)?;
            note_dir(dirs, current.clone(), name.clone(), relative);
            let Ok(target) = std::fs::read_link(&next) else { break };
            let mut parts: std::collections::VecDeque<std::ffi::OsString> = if target.is_absolute() {
                if let Some(stripped) = relative_inside_root(root, &target) {
                    current = root.to_path_buf();
                    stripped.components().map(|part| part.as_os_str().to_os_string()).collect()
                } else {
                    break;
                }
            } else {
                target.components().map(|part| part.as_os_str().to_os_string()).collect()
            };
            while let Some(part) = parts.pop_back() {
                pending.push_front(part);
            }
        } else {
            if meta.is_dir() {
                note_dir(dirs, current.clone(), name.clone(), relative);
            }
            current = next;
        }
    }
    Ok(())
}

/// Watches every folder above a path, so renaming or replacing an ancestor is noticed without waiting for revalidation.
fn note_ancestors(
    root: &Path,
    relative: &Path,
    dirs: &mut BTreeMap<PathBuf, DirTarget>,
    include_leaf: bool,
) -> Result<(), WatchError> {
    let parts: Vec<_> = relative.components().collect();
    let last = if include_leaf { parts.len() } else { parts.len().saturating_sub(1) };
    let mut current = root.to_path_buf();
    for component in parts.iter().take(last) {
        let name = component.as_os_str().to_os_string();
        let next = current.join(&name);
        let real = match std::fs::canonicalize(&next) {
            Ok(real) if real.starts_with(root) && real.is_dir() => real,
            _ => break,
        };
        check_git(root, &real, relative)?;
        note_dir(dirs, current, name, relative);
        current = real;
    }
    Ok(())
}

fn check_git(root: &Path, real: &Path, relative: &Path) -> Result<(), WatchError> {
    let own = real.strip_prefix(root).unwrap_or(real);
    let named = own.components().any(|part| part.as_os_str().eq_ignore_ascii_case(".git"));
    let inside_git = std::fs::canonicalize(root.join(".git")).is_ok_and(|git| real == git || real.starts_with(&git));
    if named || inside_git {
        return Err(failed(format!("{} is the data of git", relative.display())));
    }
    Ok(())
}

/// The nearest folder of a missing path that exists inside the workspace, and the name that comes after it.
fn nearest_existing(root: &Path, target: &Path) -> Result<Option<(PathBuf, std::ffi::OsString)>, WatchError> {
    for ancestor in target.ancestors() {
        let Ok(real) = std::fs::canonicalize(ancestor) else { continue };
        if !real.starts_with(root) {
            return Err(failed(format!("{} leads outside the workspace", target.display())));
        }
        if !std::fs::metadata(ancestor).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let Ok(rest) = target.strip_prefix(ancestor) else { continue };
        let Some(component) = rest.components().next() else { continue };
        return Ok(Some((real, component.as_os_str().to_os_string())));
    }
    Ok(None)
}

#[derive(Default)]
struct ResolvePart {
    dirs: BTreeMap<PathBuf, DirTarget>,
    files: BTreeMap<PathBuf, FileTarget>,
    skipped: BTreeSet<PathBuf>,
    waiting: Vec<PathBuf>,
}

fn merge_dir(target: &mut DirTarget, added: DirTarget) {
    for folder in added.folders {
        if !target.folders.iter().any(|own| own == &folder) {
            target.folders.push(folder);
        }
    }
    for (name, outputs) in added.helpers {
        let own = target.helpers.entry(name).or_default();
        for output in outputs {
            if !own.iter().any(|known| known == &output) {
                own.push(output);
            }
        }
    }
    if target.identity.is_none() {
        target.identity = added.identity;
    }
}

fn merge_part(
    part: ResolvePart,
    dirs: &mut BTreeMap<PathBuf, DirTarget>,
    files: &mut BTreeMap<PathBuf, FileTarget>,
    skipped: &mut BTreeSet<PathBuf>,
    waiting: &mut Vec<PathBuf>,
) {
    for (path, added) in part.dirs {
        match dirs.get_mut(&path) {
            Some(target) => merge_dir(target, added),
            None => {
                dirs.insert(path, added);
            }
        }
    }
    for (path, added) in part.files {
        match files.get_mut(&path) {
            Some(target) => {
                for relative in added.relatives {
                    if !target.relatives.iter().any(|own| own == &relative) {
                        target.relatives.push(relative);
                    }
                }
                target.exists |= added.exists;
                if target.identity.is_none() {
                    target.identity = added.identity;
                }
            }
            None => {
                files.insert(path, added);
            }
        }
    }
    skipped.extend(part.skipped);
    waiting.extend(part.waiting);
}

fn note_skipped_parent(
    root: &Path,
    relative: &Path,
    dirs: &mut BTreeMap<PathBuf, DirTarget>,
) -> Result<(), WatchError> {
    if let Some((ancestor, missing_name)) = nearest_existing(root, &root.join(relative))? {
        check_git(root, &ancestor, relative)?;
        note_dir(dirs, ancestor, missing_name, relative);
    }
    Ok(())
}

fn resolve(root: &Path, paths: &WatchPaths) -> Result<Resolved, WatchError> {
    let mut dirs: BTreeMap<PathBuf, DirTarget> = BTreeMap::new();
    let mut files: BTreeMap<PathBuf, FileTarget> = BTreeMap::new();
    let mut skipped: BTreeSet<PathBuf> = BTreeSet::new();
    let mut waiting: Vec<PathBuf> = Vec::new();
    let mut dropped_folders = Vec::new();
    let mut dropped_files = Vec::new();
    let mut first_error = None;

    for relative in &paths.folders {
        let mut part = ResolvePart::default();
        let outcome = (|| -> Result<(), WatchError> {
            check_relative(relative, true)?;
            note_ancestors(root, relative, &mut part.dirs, true)?;
            let full = if relative.as_os_str().is_empty() { root.to_path_buf() } else { root.join(relative) };
            let canonical = match std::fs::canonicalize(&full) {
                Ok(canonical) => canonical,
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    part.skipped.insert(relative.clone());
                    note_skipped_parent(root, relative, &mut part.dirs)?;
                    return Ok(());
                }
                Err(e) if is_missing(&e) => {
                    part.waiting.push(root.join(relative));
                    note_links(root, relative, &mut part.dirs)?;
                    if let Some((ancestor, missing_name)) = nearest_existing(root, &root.join(relative))? {
                        check_git(root, &ancestor, relative)?;
                        note_dir(&mut part.dirs, ancestor, missing_name, relative);
                    }
                    return Ok(());
                }
                Err(e) => return Err(failed(e.to_string())),
            };
            let canonical = inside_root(root, &canonical)?;
            check_git(root, &canonical, relative)?;
            note_links(root, relative, &mut part.dirs)?;
            if !canonical.is_dir() {
                if let Some((ancestor, missing_name)) = nearest_existing(root, &root.join(relative))? {
                    check_git(root, &ancestor, relative)?;
                    note_dir(&mut part.dirs, ancestor, missing_name, relative);
                }
                return Ok(());
            }
            let target = part.dirs.entry(canonical).or_insert_with_key(|key| dir_entry(key));
            if !target.folders.iter().any(|own| own == relative) {
                target.folders.push(relative.clone());
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => merge_part(part, &mut dirs, &mut files, &mut skipped, &mut waiting),
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
                dropped_folders.push(relative.clone());
            }
        }
    }

    for relative in &paths.files {
        let mut part = ResolvePart::default();
        let outcome = (|| -> Result<(), WatchError> {
            check_relative(relative, false)?;
            note_ancestors(root, relative, &mut part.dirs, false)?;
            let name = relative.file_name().ok_or_else(|| invalid("a file needs a name"))?.to_os_string();
            let parent_relative = relative.parent().unwrap_or(Path::new(""));
            let parent_full =
                if parent_relative.as_os_str().is_empty() { root.to_path_buf() } else { root.join(parent_relative) };
            let parent = match std::fs::canonicalize(&parent_full) {
                Ok(parent) => {
                    let parent = inside_root(root, &parent)?;
                    check_git(root, &parent, relative)?;
                    parent.is_dir().then_some(parent)
                }
                Err(e) if is_missing(&e) => {
                    part.waiting.push(root.join(relative));
                    None
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    part.skipped.insert(relative.clone());
                    note_skipped_parent(root, relative, &mut part.dirs)?;
                    return Ok(());
                }
                Err(e) => return Err(failed(e.to_string())),
            };
            let Some(parent) = parent else {
                note_links(root, relative, &mut part.dirs)?;
                if let Some((ancestor, missing_name)) = nearest_existing(root, &root.join(relative))? {
                    check_git(root, &ancestor, relative)?;
                    note_dir(&mut part.dirs, ancestor, missing_name, relative);
                }
                return Ok(());
            };
            let file = parent.join(&name);
            let mut exists = false;
            match std::fs::symlink_metadata(&file) {
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    part.skipped.insert(relative.clone());
                    note_skipped_parent(root, relative, &mut part.dirs)?;
                    return Ok(());
                }
                _ => {}
            }
            if let Ok(link_meta) = std::fs::symlink_metadata(&file) {
                match std::fs::canonicalize(&file) {
                    Ok(canonical) => {
                        let canonical = inside_root(root, &canonical)?;
                        check_git(root, &canonical, relative)?;
                        let meta = match std::fs::metadata(&file) {
                            Ok(meta) => meta,
                            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                                part.skipped.insert(relative.clone());
                                note_skipped_parent(root, relative, &mut part.dirs)?;
                                return Ok(());
                            }
                            Err(e) => return Err(failed(e.to_string())),
                        };
                        exists = meta.is_file();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                        part.skipped.insert(relative.clone());
                        note_skipped_parent(root, relative, &mut part.dirs)?;
                        return Ok(());
                    }
                    Err(e) if is_missing(&e) => {
                        part.waiting.push(root.join(relative));
                        if link_meta.file_type().is_symlink()
                            && let Ok(link_target) = std::fs::read_link(&file)
                        {
                            let target = if link_target.is_absolute() {
                                link_target
                            } else {
                                file.parent().unwrap_or(root).join(link_target)
                            };
                            if let Some((ancestor, missing_name)) = nearest_existing(root, &target)? {
                                check_git(root, &ancestor, relative)?;
                                note_dir(&mut part.dirs, ancestor, missing_name, relative);
                            }
                        }
                    }
                    Err(e) => return Err(failed(e.to_string())),
                }
            }
            note_links(root, relative, &mut part.dirs)?;
            {
                let dir = part.dirs.entry(parent).or_insert_with_key(|key| dir_entry(key));
                let outputs = dir.helpers.entry(name).or_default();
                if !outputs.iter().any(|own| own == relative) {
                    outputs.push(relative.clone());
                }
            }
            let file_identity = if exists { identity(&file) } else { None };
            let target = part.files.entry(file).or_insert_with(|| FileTarget {
                relatives: Vec::new(),
                exists: false,
                identity: None,
            });
            if !target.relatives.iter().any(|own| own == relative) {
                target.relatives.push(relative.clone());
            }
            target.exists |= exists;
            if target.identity.is_none() {
                target.identity = file_identity;
            }
            Ok(())
        })();
        match outcome {
            Ok(()) => merge_part(part, &mut dirs, &mut files, &mut skipped, &mut waiting),
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
                dropped_files.push(relative.clone());
            }
        }
    }

    if dirs.is_empty()
        && files.is_empty()
        && let Some(e) = first_error
    {
        return Err(e);
    }
    let missing: Vec<PathBuf> = dirs
        .iter()
        .flat_map(|(path, dir)| {
            dir.helpers.keys().filter_map(|name| {
                let candidate = path.join(name);
                match std::fs::symlink_metadata(&candidate) {
                    Err(e) if is_missing(&e) => Some(candidate),
                    _ => None,
                }
            })
        })
        .collect();
    let root_identity = identity(root);
    Ok(Resolved {
        root: root.to_path_buf(),
        root_identity,
        requested: paths.clone(),
        dirs,
        files,
        skipped,
        waiting,
        dropped_folders,
        dropped_files,
        missing,
    })
}

#[cfg(target_os = "macos")]
fn is_remote(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;

    // Orca treats every mount under /Volumes as unwatchable: vnode events miss changes made elsewhere.
    if path.starts_with("/Volumes") {
        return true;
    }
    for ancestor in path.ancestors() {
        let Ok(cpath) = std::ffi::CString::new(ancestor.as_os_str().as_bytes()) else { continue };
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: `cpath` is a valid C string, and `stat` points to writable memory of the right size.
        if unsafe { libc::statfs(cpath.as_ptr(), stat.as_mut_ptr()) } != 0 {
            continue;
        }
        // SAFETY: statfs filled the struct because it returned success.
        let stat = unsafe { stat.assume_init() };
        if stat.f_flags & (libc::MNT_LOCAL as u32) == 0 {
            return true;
        }
        // SAFETY: the kernel ends the name with a zero byte.
        let name = unsafe { std::ffi::CStr::from_ptr(stat.f_fstypename.as_ptr()) }.to_bytes();
        return matches!(
            name,
            b"nfs"
                | b"smbfs"
                | b"cifs"
                | b"afpfs"
                | b"webdav"
                | b"osxfuse"
                | b"macfuse"
                | b"fuse"
                | b"sshfs"
                | b"ftp"
                | b"9p"
                | b"davfs"
        );
    }
    true
}

#[cfg(target_os = "linux")]
fn remote_file_system(magic: u64) -> bool {
    matches!(
        magic,
        0x6969        // nfs
            | 0x517b  // smb
            | 0xff534d42 // cifs
            | 0xfe534d42 // smb2
            | 0x65735546 // fuse, including sshfs
            | 0x73757245 // coda
            | 0x5346414f // afs
            | 0x564c     // ncp
            | 0x01021997 // 9p
            | 0x00c36400 // ceph
    )
}

#[cfg(target_os = "linux")]
fn is_remote(path: &Path) -> bool {
    for ancestor in path.ancestors() {
        let Ok(stat) = rustix::fs::statfs(ancestor) else { continue };
        return remote_file_system(stat.f_type as u64);
    }
    true
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn is_remote(_: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::ffi::c_void;
    use std::io::{Read as _, Write as _};
    use std::mem::MaybeUninit;
    use std::os::fd::{AsRawFd as _, OwnedFd};
    use std::os::unix::fs::MetadataExt as _;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use kw_app::ports::{WatchError, WatchPaths, Watched};
    use rustix::event::kqueue::{self, Event, EventFilter, EventFlags, VnodeEvents};
    use rustix::fs::{Mode, OFlags, fstat, open};
    use rustix::io::Errno;

    use super::{
        DirTarget, FileTarget, Identity, MOST_SETTLE, RETRY_SKIPPED, REVALIDATE, Reservation, Resolved, SETTLE,
        descriptors_available, is_missing, resolve,
    };

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct ChangeStamp {
        size: u64,
        mtime: i64,
        mtime_nsec: i64,
        ctime: i64,
        ctime_nsec: i64,
    }

    fn change_stamp(fd: &OwnedFd) -> Option<ChangeStamp> {
        let stat = fstat(fd).ok()?;
        Some(ChangeStamp {
            size: stat.st_size as u64,
            mtime: stat.st_mtime as i64,
            mtime_nsec: stat.st_mtime_nsec as i64,
            ctime: stat.st_ctime as i64,
            ctime_nsec: stat.st_ctime_nsec as i64,
        })
    }

    struct Registration {
        fd: OwnedFd,
        direct: Vec<PathBuf>,
        helpers: Vec<PathBuf>,
        is_dir: bool,
        stamp: Option<ChangeStamp>,
    }

    pub(super) struct KqueueWatch {
        // Dropped before the registrations: a registered descriptor must not outlive the kqueue.
        kqueue: OwnedFd,
        wake_read: UnixStream,
        wake_write: Arc<Mutex<UnixStream>>,
        woken: Arc<AtomicBool>,
        regs: HashMap<u64, Registration>,
        dir_ids: HashMap<PathBuf, u64>,
        file_ids: HashMap<PathBuf, u64>,
        next_id: u64,
        root: PathBuf,
        root_identity: Option<Identity>,
        requested: WatchPaths,
        dirs: BTreeMap<PathBuf, DirTarget>,
        files: BTreeMap<PathBuf, FileTarget>,
        skipped: BTreeSet<PathBuf>,
        waiting: Vec<PathBuf>,
        missing: Vec<PathBuf>,
        dropped_folders: Vec<PathBuf>,
        dropped_files: Vec<PathBuf>,
        reservation: Reservation,
        last_check: Instant,
        last_retry: Instant,
        last_reserve: Instant,
        retry_reconcile: bool,
    }

    fn failed(why: impl Into<String>) -> WatchError {
        WatchError::Failed(why.into())
    }

    fn vnode_events() -> VnodeEvents {
        VnodeEvents::WRITE
            | VnodeEvents::DELETE
            | VnodeEvents::RENAME
            | VnodeEvents::EXTEND
            | VnodeEvents::ATTRIBUTES
            | VnodeEvents::LINK
            | VnodeEvents::REVOKE
    }

    fn dir_outputs(dir: &DirTarget) -> Vec<PathBuf> {
        let mut outputs = dir.folders.clone();
        for files in dir.helpers.values() {
            outputs.extend(files.iter().cloned());
        }
        outputs
    }

    impl KqueueWatch {
        pub(super) fn new(resolved: Resolved, reserved: Reservation) -> Result<Self, WatchError> {
            let kqueue = kqueue::kqueue().map_err(|e| failed(e.to_string()))?;
            let (wake_read, wake_write) = UnixStream::pair().map_err(|e| failed(e.to_string()))?;
            wake_read.set_nonblocking(true).map_err(|e| failed(e.to_string()))?;
            let woken = Arc::new(AtomicBool::new(false));
            let mut watch = Self {
                kqueue,
                wake_read,
                wake_write: Arc::new(Mutex::new(wake_write)),
                woken,
                regs: HashMap::new(),
                dir_ids: HashMap::new(),
                file_ids: HashMap::new(),
                next_id: 1,
                root: resolved.root,
                root_identity: resolved.root_identity,
                requested: resolved.requested,
                dirs: resolved.dirs,
                files: resolved.files,
                skipped: resolved.skipped,
                waiting: resolved.waiting,
                missing: resolved.missing,
                dropped_folders: resolved.dropped_folders,
                dropped_files: resolved.dropped_files,
                reservation: reserved,
                last_check: Instant::now(),
                last_retry: Instant::now(),
                last_reserve: Instant::now(),
                retry_reconcile: false,
            };
            let wake = Event::new(
                EventFilter::Read(watch.wake_read.as_raw_fd()),
                EventFlags::ADD | EventFlags::CLEAR,
                std::ptr::null_mut(),
            );
            let mut empty: [MaybeUninit<Event>; 0] = [];
            // SAFETY: the kqueue is open and the wake socket stays owned by `self` until the kqueue is dropped.
            match unsafe { kqueue::kevent(&watch.kqueue, &[wake], &mut empty, None) } {
                Ok(_) => {}
                Err(e) => return Err(failed(e.to_string())),
            }
            let dirs: Vec<_> = watch.dirs.keys().cloned().collect();
            for path in dirs {
                watch.ensure_dir(&path)?;
            }
            if watch.waiting.iter().any(|path| std::fs::metadata(path).is_ok())
                || watch.missing.iter().any(|path| std::fs::symlink_metadata(path).is_ok())
                || watch
                    .files
                    .iter()
                    .any(|(path, file)| !file.exists && std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
            {
                return Err(WatchError::Changed);
            }
            let files: Vec<_> = watch.files.keys().cloned().collect();
            for path in files {
                watch.ensure_file(&path)?;
            }
            Ok(watch)
        }

        fn open_path(path: &Path) -> Result<Option<OwnedFd>, WatchError> {
            let flags = OFlags::from_bits_retain(libc::O_EVTONLY.cast_unsigned()) | OFlags::CLOEXEC | OFlags::NONBLOCK;
            match open(path, flags, Mode::empty()) {
                Ok(fd) => Ok(Some(fd)),
                Err(Errno::ACCESS | Errno::PERM) => Ok(None),
                Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => Err(WatchError::Changed),
                Err(e) => Err(failed(e.to_string())),
            }
        }

        fn identity(fd: &OwnedFd) -> Result<(u64, u64), WatchError> {
            let stat = fstat(fd).map_err(|e| failed(e.to_string()))?;
            Ok((stat.st_dev as u64, stat.st_ino as u64))
        }

        fn path_identity(path: &Path) -> Option<(u64, u64)> {
            let meta = std::fs::metadata(path).ok()?;
            Some((meta.dev(), meta.ino()))
        }

        fn add_registration(
            &mut self,
            path: &Path,
            is_dir: bool,
            direct: Vec<PathBuf>,
            helpers: Vec<PathBuf>,
            expected: Option<Identity>,
        ) -> Result<Option<u64>, WatchError> {
            let Some(fd) = Self::open_path(path)? else { return Ok(None) };
            if let Some(expected) = expected
                && Self::identity(&fd)? != expected
            {
                return Err(WatchError::Changed);
            }
            let id = self.next_id.max(1);
            self.next_id = id.wrapping_add(1).max(1);
            let token = id as usize as *mut c_void;
            let event = Event::new(
                EventFilter::Vnode { vnode: fd.as_raw_fd(), flags: vnode_events() },
                EventFlags::ADD | EventFlags::CLEAR,
                token,
            );
            let mut empty: [MaybeUninit<Event>; 0] = [];
            // SAFETY: the kqueue is open, and the registered descriptor stays owned by `self` until it is removed with
            // EV_DELETE in `remove_registration` or the kqueue itself is dropped first.
            match unsafe { kqueue::kevent(&self.kqueue, &[event], &mut empty, None) } {
                Ok(_) => {}
                Err(e) => return Err(failed(e.to_string())),
            }
            let stamp = change_stamp(&fd);
            self.regs.insert(id, Registration { fd, direct, helpers, is_dir, stamp });
            if is_dir {
                self.dir_ids.insert(path.to_path_buf(), id);
            } else {
                self.file_ids.insert(path.to_path_buf(), id);
            }
            Ok(Some(id))
        }

        fn remove_registration(&mut self, id: u64) -> Result<(), WatchError> {
            let Some(reg) = self.regs.get(&id) else { return Ok(()) };
            let event = Event::new(
                EventFilter::Vnode { vnode: reg.fd.as_raw_fd(), flags: VnodeEvents::empty() },
                EventFlags::DELETE,
                id as usize as *mut c_void,
            );
            let mut empty: [MaybeUninit<Event>; 0] = [];
            // SAFETY: the descriptor is still owned by `self` and is closed only after this delete request.
            match unsafe { kqueue::kevent(&self.kqueue, &[event], &mut empty, None) } {
                Ok(_) | Err(Errno::NOENT) => {}
                Err(e) => return Err(failed(e.to_string())),
            }
            self.regs.remove(&id);
            Ok(())
        }

        fn ensure_dir(&mut self, path: &Path) -> Result<(), WatchError> {
            if let Some(id) = self.dir_ids.get(path).copied() {
                let same = match (self.regs.get(&id), Self::path_identity(path)) {
                    (Some(reg), Some(now)) => Self::identity(&reg.fd).is_ok_and(|held| held == now),
                    _ => false,
                };
                if same {
                    if let Some(reg) = self.regs.get_mut(&id) {
                        let (direct, helpers) = self
                            .dirs
                            .get(path)
                            .map(|dir| {
                                (dir.folders.clone(), dir.helpers.values().flatten().cloned().collect::<Vec<_>>())
                            })
                            .unwrap_or_default();
                        reg.direct = direct;
                        reg.helpers = helpers;
                    }
                    return Ok(());
                }
                self.remove_registration(id)?;
                self.dir_ids.remove(path);
            }
            let canonical = match std::fs::canonicalize(path) {
                Ok(canonical) => canonical,
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Ok(()),
                Err(e) if is_missing(&e) => return Err(WatchError::Changed),
                Err(e) => return Err(failed(e.to_string())),
            };
            if !canonical.starts_with(&self.root) {
                return Err(failed(format!("{} leads outside the workspace", path.display())));
            }
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return Err(WatchError::Changed),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Ok(()),
                Err(e) if is_missing(&e) => return Err(WatchError::Changed),
                Err(e) => return Err(failed(e.to_string())),
            }
            let (direct, helpers) = self
                .dirs
                .get(path)
                .map(|dir| (dir.folders.clone(), dir.helpers.values().flatten().cloned().collect::<Vec<_>>()))
                .unwrap_or_default();
            let expected = self.dirs.get(path).and_then(|dir| dir.identity);
            self.add_registration(path, true, direct, helpers, expected)?;
            Ok(())
        }

        fn ensure_file(&mut self, path: &Path) -> Result<(), WatchError> {
            if let Some(id) = self.file_ids.get(path).copied() {
                let same = match (self.regs.get(&id), Self::path_identity(path)) {
                    (Some(reg), Some(now)) => Self::identity(&reg.fd).is_ok_and(|held| held == now),
                    _ => false,
                };
                if same {
                    if let Some(reg) = self.regs.get_mut(&id) {
                        reg.direct = self.files.get(path).map(|file| file.relatives.clone()).unwrap_or_default();
                    }
                    return Ok(());
                }
                self.remove_registration(id)?;
                self.file_ids.remove(path);
            }
            if !self.files.get(path).is_some_and(|file| file.exists) {
                return Ok(());
            }
            let canonical = match std::fs::canonicalize(path) {
                Ok(canonical) => canonical,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(WatchError::Changed),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Ok(()),
                Err(e) if is_missing(&e) => return Err(WatchError::Changed),
                Err(e) => return Err(failed(e.to_string())),
            };
            if !canonical.starts_with(&self.root) {
                return Err(failed(format!("{} leads outside the workspace", path.display())));
            }
            let meta = match std::fs::metadata(path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Ok(()),
                Err(e) if is_missing(&e) => return Err(WatchError::Changed),
                Err(e) => return Err(failed(e.to_string())),
            };
            if !meta.is_file() {
                return Err(WatchError::Changed);
            }
            let direct = self.files.get(path).map(|file| file.relatives.clone()).unwrap_or_default();
            let expected = self.files.get(path).and_then(|file| file.identity);
            self.add_registration(path, false, direct, Vec::new(), expected)?;
            Ok(())
        }

        fn has_skipped(&self) -> bool {
            self.retry_reconcile
                || !self.skipped.is_empty()
                || self.dirs.keys().any(|path| !self.dir_ids.contains_key(path))
                || self.files.iter().any(|(path, file)| file.exists && !self.file_ids.contains_key(path))
        }

        fn wait_events(
            &mut self,
            timeout: Duration,
            events: &mut BTreeSet<PathBuf>,
            needs_reconcile: &mut bool,
        ) -> Result<usize, WatchError> {
            let mut buffer = [MaybeUninit::<Event>::uninit(); 64];
            // SAFETY: `self.kqueue` is open, all registered descriptors are alive, and `buffer` is writable memory.
            let (ready, _) = match unsafe { kqueue::kevent(&self.kqueue, &[], &mut buffer, Some(timeout)) } {
                Ok(events) => events,
                Err(Errno::INTR) => return Ok(0),
                Err(e) => return Err(failed(e.to_string())),
            };
            let count = ready.len();
            for event in ready {
                if event.flags().contains(EventFlags::ERROR) {
                    continue;
                }
                let id = event.udata() as usize as u64;
                if id == 0 {
                    let mut buf = [0u8; 64];
                    while matches!((&self.wake_read).read(&mut buf), Ok(n) if n > 0) {}
                    self.woken.store(true, Ordering::Release);
                    continue;
                }
                if let Some(registration) = self.regs.get_mut(&id) {
                    let flags = match event.filter() {
                        EventFilter::Vnode { flags, .. } => flags,
                        _ => VnodeEvents::empty(),
                    };
                    let current = change_stamp(&registration.fd);
                    if flags == VnodeEvents::ATTRIBUTES && current.is_some() && registration.stamp == current {
                        continue;
                    }
                    registration.stamp = current;
                    let changes_bindings = if registration.is_dir {
                        flags.contains(VnodeEvents::WRITE)
                            || flags.contains(VnodeEvents::DELETE)
                            || flags.contains(VnodeEvents::RENAME)
                            || flags.contains(VnodeEvents::LINK)
                            || flags.contains(VnodeEvents::REVOKE)
                            || flags.contains(VnodeEvents::ATTRIBUTES)
                    } else {
                        flags.contains(VnodeEvents::DELETE)
                            || flags.contains(VnodeEvents::RENAME)
                            || flags.contains(VnodeEvents::LINK)
                            || flags.contains(VnodeEvents::REVOKE)
                    };
                    if changes_bindings {
                        *needs_reconcile = true;
                    }
                    for path in &registration.direct {
                        events.insert(path.clone());
                    }
                    if registration.is_dir && flags.contains(VnodeEvents::ATTRIBUTES) {
                        for path in &registration.helpers {
                            events.insert(path.clone());
                        }
                    }
                }
                // An id that is not there belongs to a closed descriptor whose number was used again.
            }
            Ok(count)
        }

        fn reconcile(&mut self) -> Result<BTreeSet<PathBuf>, WatchError> {
            let mut changed = BTreeSet::new();
            for _ in 0..3 {
                match self.reconcile_once(&mut changed) {
                    Ok(()) => {
                        self.retry_reconcile = false;
                        return Ok(changed);
                    }
                    Err(WatchError::Changed) => continue,
                    Err(e) => return Err(e),
                }
            }
            self.retry_reconcile = true;
            Ok(changed)
        }

        fn reconcile_once(&mut self, changed: &mut BTreeSet<PathBuf>) -> Result<(), WatchError> {
            let fresh = resolve(Path::new(&self.root), &self.requested)?;
            if fresh.is_remote() {
                return Err(WatchError::Remote);
            }
            if fresh.root_identity != self.root_identity {
                return Err(failed("the workspace folder changed"));
            }
            if fresh.dropped_folders != self.dropped_folders || fresh.dropped_files != self.dropped_files {
                return Err(failed("the watched paths changed"));
            }
            self.reservation.resize(fresh.count())?;
            for (path, old) in &self.dirs {
                match fresh.dirs.get(path) {
                    Some(new)
                        if old.identity == new.identity && old.folders == new.folders && old.helpers == new.helpers => {
                    }
                    _ => changed.extend(dir_outputs(old)),
                }
            }
            for (path, new) in &fresh.dirs {
                if !self.dirs.contains_key(path) {
                    changed.extend(dir_outputs(new));
                }
            }
            for (path, old) in &self.files {
                match fresh.files.get(path) {
                    Some(new)
                        if old.identity == new.identity
                            && old.relatives == new.relatives
                            && old.exists == new.exists => {}
                    _ => changed.extend(old.relatives.iter().cloned()),
                }
            }
            for (path, new) in &fresh.files {
                if !self.files.contains_key(path) {
                    changed.extend(new.relatives.iter().cloned());
                }
            }
            let old_dirs: Vec<_> = self.dir_ids.keys().cloned().collect();
            for path in old_dirs {
                if !fresh.dirs.contains_key(&path)
                    && let Some(id) = self.dir_ids.remove(&path)
                {
                    self.remove_registration(id)?;
                }
            }
            let old_files: Vec<_> = self.file_ids.keys().cloned().collect();
            for path in old_files {
                if !fresh.files.contains_key(&path)
                    && let Some(id) = self.file_ids.remove(&path)
                {
                    self.remove_registration(id)?;
                }
            }
            self.dirs = fresh.dirs;
            self.files = fresh.files;
            self.skipped = fresh.skipped;
            self.waiting = fresh.waiting;
            self.missing = fresh.missing;
            let dirs: Vec<_> = self.dirs.keys().cloned().collect();
            for path in dirs {
                let was = self.dir_ids.contains_key(&path);
                self.ensure_dir(&path)?;
                if !was
                    && self.dir_ids.contains_key(&path)
                    && let Some(dir) = self.dirs.get(&path)
                {
                    changed.extend(dir_outputs(dir));
                }
            }
            if self.waiting.iter().any(|path| std::fs::metadata(path).is_ok())
                || self.missing.iter().any(|path| std::fs::symlink_metadata(path).is_ok())
                || self
                    .files
                    .iter()
                    .any(|(path, file)| !file.exists && std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
            {
                return Err(WatchError::Changed);
            }
            let files: Vec<_> = self.files.keys().cloned().collect();
            for path in files {
                let was = self.file_ids.contains_key(&path);
                self.ensure_file(&path)?;
                if !was
                    && self.file_ids.contains_key(&path)
                    && let Some(file) = self.files.get(&path)
                {
                    changed.extend(file.relatives.iter().cloned());
                }
            }
            Ok(())
        }
    }

    impl Watched for KqueueWatch {
        fn dropped(&self) -> WatchPaths {
            WatchPaths { folders: self.dropped_folders.clone(), files: self.dropped_files.clone() }
        }

        fn next(&mut self, timeout: Duration) -> Result<Option<Vec<PathBuf>>, WatchError> {
            let mut paths = BTreeSet::new();
            let mut needs_reconcile = false;
            let deadline = Instant::now() + timeout;
            loop {
                if self.woken.load(Ordering::Acquire) {
                    return Err(failed("the watch was stopped"));
                }
                if self.last_reserve.elapsed() >= RETRY_SKIPPED {
                    self.last_reserve = Instant::now();
                    if !descriptors_available(0) {
                        return Err(failed("too few descriptors remain for this watch"));
                    }
                }
                let now = Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    return Ok(None);
                }
                let until_check = REVALIDATE.saturating_sub(self.last_check.elapsed());
                let until_reserve = RETRY_SKIPPED.saturating_sub(self.last_reserve.elapsed());
                let skipped = self.has_skipped();
                let until_retry =
                    if skipped { RETRY_SKIPPED.saturating_sub(self.last_retry.elapsed()) } else { remaining };
                let count = self.wait_events(
                    remaining.min(until_check).min(until_retry).min(until_reserve),
                    &mut paths,
                    &mut needs_reconcile,
                )?;
                if self.woken.load(Ordering::Acquire) {
                    return Err(failed("the watch was stopped"));
                }
                if count > 0 {
                    break;
                }
                if self.last_reserve.elapsed() >= RETRY_SKIPPED {
                    self.last_reserve = Instant::now();
                    if !descriptors_available(0) {
                        return Err(failed("too few descriptors remain for this watch"));
                    }
                }
                if self.last_check.elapsed() >= REVALIDATE {
                    self.last_check = Instant::now();
                    let changed = self.reconcile()?;
                    if !changed.is_empty() {
                        return Ok(Some(changed.into_iter().collect()));
                    }
                } else if skipped && self.last_retry.elapsed() >= RETRY_SKIPPED {
                    self.last_retry = Instant::now();
                    let changed = self.reconcile()?;
                    if !changed.is_empty() {
                        return Ok(Some(changed.into_iter().collect()));
                    }
                }
                if Instant::now() >= deadline {
                    return Ok(None);
                }
            }
            let mut quiet = Instant::now() + SETTLE;
            let longest = Instant::now() + MOST_SETTLE;
            while Instant::now() < longest {
                let until = quiet.min(longest);
                let now = Instant::now();
                if now >= until {
                    break;
                }
                let more = self.wait_events(until - now, &mut paths, &mut needs_reconcile)?;
                if self.woken.load(Ordering::Acquire) {
                    return Err(failed("the watch was stopped"));
                }
                if more > 0 {
                    quiet = Instant::now() + SETTLE;
                } else if Instant::now() >= quiet {
                    break;
                }
            }
            if needs_reconcile || self.last_check.elapsed() >= REVALIDATE {
                let changed = self.reconcile()?;
                self.last_check = Instant::now();
                paths.extend(changed);
            }
            if paths.is_empty() {
                return Ok(None);
            }
            Ok(Some(paths.into_iter().collect()))
        }

        fn waker(&self) -> Box<dyn Fn() + Send + Sync> {
            let wake = self.wake_write.clone();
            let woken = self.woken.clone();
            Box::new(move || {
                woken.store(true, Ordering::Release);
                let mut write = wake.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = write.write_all(&[1]);
            })
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::ffi::OsString;
    use std::io::{self, Write as _};
    use std::mem::MaybeUninit;
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStringExt as _;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, SyncSender};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use kw_app::ports::{WatchError, WatchPaths, Watched};
    use kw_core::files::{HIDDEN, is_inside};
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
    use rustix::io::Errno;

    use super::{
        Identity, MOST_SETTLE, RETRY_SKIPPED, REVALIDATE, Reservation, Resolved, SETTLE, descriptors_available, resolve,
    };

    const READ_SIZE: usize = 16 * 1024;
    const MOST_EVENTS: usize = 256;
    const QUEUE: usize = 64;

    fn directory_mask() -> WatchFlags {
        WatchFlags::CREATE
            | WatchFlags::DELETE
            | WatchFlags::MOVED_FROM
            | WatchFlags::MOVED_TO
            | WatchFlags::DELETE_SELF
            | WatchFlags::MOVE_SELF
            | WatchFlags::ATTRIB
    }

    fn file_mask() -> WatchFlags {
        WatchFlags::MODIFY | WatchFlags::ATTRIB | WatchFlags::DELETE_SELF | WatchFlags::MOVE_SELF
    }

    #[derive(Clone)]
    struct Owner {
        group: u64,
        path: PathBuf,
        kind: OwnerKind,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum OwnerKind {
        Dir,
        File,
    }

    struct DirState {
        wd: Option<i32>,
        folders: Vec<PathBuf>,
        helpers: BTreeMap<OsString, Vec<PathBuf>>,
        identity: Option<Identity>,
    }

    struct FileState {
        wd: Option<i32>,
        relatives: Vec<PathBuf>,
        exists: bool,
        identity: Option<Identity>,
    }

    fn dir_state_outputs(state: &DirState) -> Vec<PathBuf> {
        let mut outputs = state.folders.clone();
        for files in state.helpers.values() {
            outputs.extend(files.iter().cloned());
        }
        outputs
    }

    fn dir_target_outputs(target: &super::DirTarget) -> Vec<PathBuf> {
        let mut outputs = target.folders.clone();
        for files in target.helpers.values() {
            outputs.extend(files.iter().cloned());
        }
        outputs
    }

    struct Batch {
        paths: Vec<PathBuf>,
        needs_sync: bool,
        stop: bool,
    }

    #[derive(Default)]
    struct Pending {
        paths: BTreeSet<PathBuf>,
        needs_sync: bool,
    }

    struct Group {
        sender: SyncSender<Batch>,
        overflowed: Arc<AtomicBool>,
        reservation: Reservation,
        dirs: BTreeMap<PathBuf, DirState>,
        files: BTreeMap<PathBuf, FileState>,
        skipped: BTreeSet<PathBuf>,
        waiting: Vec<PathBuf>,
    }

    fn changes_bindings(flags: ReadFlags) -> bool {
        flags.contains(ReadFlags::CREATE)
            || flags.contains(ReadFlags::DELETE)
            || flags.contains(ReadFlags::MOVED_FROM)
            || flags.contains(ReadFlags::MOVED_TO)
            || flags.contains(ReadFlags::DELETE_SELF)
            || flags.contains(ReadFlags::MOVE_SELF)
    }

    #[derive(Default)]
    struct Registry {
        next_group: u64,
        groups: HashMap<u64, Group>,
        wds: HashMap<i32, Vec<Owner>>,
    }

    fn single_name(raw: &[u8]) -> Option<OsString> {
        if raw.is_empty() || raw.contains(&b'/') || raw == b"." || raw == b".." {
            return None;
        }
        Some(OsString::from_vec(raw.to_vec()))
    }

    fn hidden_name(name: &OsString) -> bool {
        let raw = name.as_encoded_bytes();
        HIDDEN.iter().any(|hidden| hidden.as_bytes() == raw) || crate::bring::is_part(name.as_os_str())
    }

    fn check_paths(fresh: &Resolved) -> Result<(), WatchError> {
        if fresh.waiting.iter().any(|path| std::fs::metadata(path).is_ok())
            || fresh.missing.iter().any(|path| std::fs::symlink_metadata(path).is_ok())
            || fresh
                .files
                .iter()
                .any(|(path, target)| !target.exists && std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
        {
            return Err(WatchError::Changed);
        }
        for (path, target) in &fresh.dirs {
            if target.identity.is_some_and(|expected| super::identity(path) != Some(expected)) {
                return Err(WatchError::Changed);
            }
        }
        for (path, target) in &fresh.files {
            if target.exists && target.identity.is_some_and(|expected| super::identity(path) != Some(expected)) {
                return Err(WatchError::Changed);
            }
        }
        Ok(())
    }

    impl Registry {
        fn remove_owner(&mut self, fd: &OwnedFd, group: u64, path: &Path, kind: OwnerKind) {
            let mut gone = Vec::new();
            for (wd, owners) in self.wds.iter_mut() {
                owners.retain(|owner| !(owner.group == group && owner.path == path && owner.kind == kind));
                if owners.is_empty() {
                    gone.push(*wd);
                }
            }
            for wd in gone {
                self.wds.remove(&wd);
                // The kernel may already have removed the watch when its file was deleted.
                let _ = inotify::remove_watch(fd, wd);
            }
        }

        fn add_owner(&mut self, wd: i32, owner: Owner) {
            let owners = self.wds.entry(wd).or_default();
            if !owners.iter().any(|own| own.group == owner.group && own.path == owner.path && own.kind == owner.kind) {
                owners.push(owner);
            }
        }

        fn sync_group(
            &mut self,
            fd: &OwnedFd,
            group_id: u64,
            fresh: Resolved,
            changed: &mut BTreeSet<PathBuf>,
        ) -> Result<(), WatchError> {
            let Some(mut group) = self.groups.remove(&group_id) else { return Ok(()) };
            let fresh_skipped = fresh.skipped.clone();
            let fresh_waiting = fresh.waiting.clone();
            let result = (|| {
                group.reservation.resize(fresh.count())?;
                for (path, target) in &fresh.dirs {
                    match group.dirs.get(path) {
                        Some(state)
                            if state.identity == target.identity
                                && state.folders == target.folders
                                && state.helpers == target.helpers => {}
                        Some(state) => changed.extend(dir_state_outputs(state)),
                        None => changed.extend(dir_target_outputs(target)),
                    }
                }
                for (path, state) in &group.dirs {
                    if !fresh.dirs.contains_key(path) {
                        changed.extend(dir_state_outputs(state));
                    }
                }
                for (path, target) in &fresh.files {
                    match group.files.get(path) {
                        Some(state)
                            if state.identity == target.identity
                                && state.relatives == target.relatives
                                && state.exists == target.exists => {}
                        Some(state) => changed.extend(state.relatives.iter().cloned()),
                        None => changed.extend(target.relatives.iter().cloned()),
                    }
                }
                for (path, state) in &group.files {
                    if !fresh.files.contains_key(path) {
                        changed.extend(state.relatives.iter().cloned());
                    }
                }
                let old_dirs: Vec<_> = group.dirs.keys().cloned().collect();
                for path in old_dirs {
                    if !fresh.dirs.contains_key(&path)
                        && let Some(state) = group.dirs.remove(&path)
                        && state.wd.is_some()
                    {
                        self.remove_owner(fd, group_id, &path, OwnerKind::Dir);
                    }
                }
                let old_files: Vec<_> = group.files.keys().cloned().collect();
                for path in old_files {
                    if !fresh.files.contains_key(&path)
                        && let Some(state) = group.files.remove(&path)
                        && state.wd.is_some()
                    {
                        self.remove_owner(fd, group_id, &path, OwnerKind::File);
                    }
                }
                for (path, target) in fresh.dirs {
                    match group.dirs.get_mut(&path) {
                        Some(state) => {
                            state.folders = target.folders;
                            state.helpers = target.helpers;
                            state.identity = target.identity;
                        }
                        None => {
                            group.dirs.insert(
                                path,
                                DirState {
                                    wd: None,
                                    folders: target.folders,
                                    helpers: target.helpers,
                                    identity: target.identity,
                                },
                            );
                        }
                    }
                }
                for (path, target) in fresh.files {
                    match group.files.get_mut(&path) {
                        Some(state) => {
                            state.relatives = target.relatives;
                            state.exists = target.exists;
                            state.identity = target.identity;
                        }
                        None => {
                            group.files.insert(
                                path,
                                FileState {
                                    wd: None,
                                    relatives: target.relatives,
                                    exists: target.exists,
                                    identity: target.identity,
                                },
                            );
                        }
                    }
                }
                for (path, state) in group.dirs.iter_mut() {
                    let new = match inotify::add_watch(fd, path.as_path(), directory_mask()) {
                        Ok(wd) => Some(wd),
                        Err(Errno::NOENT | Errno::NOTDIR) => return Err(WatchError::Changed),
                        Err(Errno::ACCESS | Errno::PERM) => None,
                        Err(e) => return Err(WatchError::Failed(e.to_string())),
                    };

                    let old = state.wd;
                    if old != new {
                        if old.is_some() {
                            self.remove_owner(fd, group_id, path, OwnerKind::Dir);
                        }
                        state.wd = new;
                    }
                    if old.is_none() && new.is_some() {
                        changed.extend(dir_state_outputs(state));
                    }
                    if let Some(wd) = new {
                        self.add_owner(wd, Owner { group: group_id, path: path.clone(), kind: OwnerKind::Dir });
                    }
                }
                for (path, state) in group.files.iter_mut() {
                    let new = if state.exists {
                        match inotify::add_watch(fd, path.as_path(), file_mask()) {
                            Ok(wd) => Some(wd),
                            Err(Errno::NOENT | Errno::NOTDIR) => return Err(WatchError::Changed),
                            Err(Errno::ACCESS | Errno::PERM) => None,
                            Err(e) => return Err(WatchError::Failed(e.to_string())),
                        }
                    } else {
                        None
                    };

                    let old = state.wd;
                    if old != new {
                        if old.is_some() {
                            self.remove_owner(fd, group_id, path, OwnerKind::File);
                        }
                        state.wd = new;
                    }
                    if old.is_none() && new.is_some() {
                        changed.extend(state.relatives.iter().cloned());
                    }
                    if let Some(wd) = new {
                        self.add_owner(wd, Owner { group: group_id, path: path.clone(), kind: OwnerKind::File });
                    }
                }
                Ok(())
            })();
            group.skipped = fresh_skipped;
            group.waiting = fresh_waiting;
            self.groups.insert(group_id, group);
            result
        }

        fn add_group(
            &mut self,
            fd: &OwnedFd,
            resolved: &Resolved,
            reservation: &Reservation,
            overflowed: Arc<AtomicBool>,
        ) -> Result<(u64, Receiver<Batch>, SyncSender<Batch>), WatchError> {
            let id = self.next_group.max(1);
            self.next_group = id.wrapping_add(1).max(1);
            let (sender, receiver) = mpsc::sync_channel(QUEUE);
            let wake = sender.clone();
            let mut dirs = BTreeMap::new();
            for (path, target) in &resolved.dirs {
                dirs.insert(
                    path.clone(),
                    DirState {
                        wd: None,
                        folders: target.folders.clone(),
                        helpers: target.helpers.clone(),
                        identity: target.identity,
                    },
                );
            }
            let mut files = BTreeMap::new();
            for (path, target) in &resolved.files {
                files.insert(
                    path.clone(),
                    FileState {
                        wd: None,
                        relatives: target.relatives.clone(),
                        exists: target.exists,
                        identity: target.identity,
                    },
                );
            }
            let skipped = resolved.skipped.clone();
            let waiting = resolved.waiting.clone();
            self.groups.insert(
                id,
                Group { sender, overflowed, reservation: reservation.branch(), dirs, files, skipped, waiting },
            );
            let mut changed = BTreeSet::new();
            if let Err(e) = self.sync_group(fd, id, resolved.clone(), &mut changed) {
                self.remove_group(fd, id);
                return Err(e);
            }
            Ok((id, receiver, wake))
        }

        fn remove_group(&mut self, fd: &OwnedFd, id: u64) {
            let mut gone = Vec::new();
            for (wd, owners) in self.wds.iter_mut() {
                owners.retain(|owner| owner.group != id);
                if owners.is_empty() {
                    gone.push(*wd);
                }
            }
            for wd in gone {
                self.wds.remove(&wd);
                let _ = inotify::remove_watch(fd, wd);
            }
            self.groups.remove(&id);
        }

        fn handle(&mut self, wd: i32, flags: ReadFlags, name: Option<Vec<u8>>) {
            if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                for group in self.groups.values() {
                    group.overflowed.store(true, Ordering::Release);
                    let _ = group.sender.try_send(Batch { paths: Vec::new(), needs_sync: false, stop: false });
                }
                return;
            }
            if wd < 0 {
                return;
            }
            let owners = self.wds.get(&wd).cloned().unwrap_or_default();
            if owners.is_empty() {
                return;
            }
            let binding = changes_bindings(flags);
            let mut pending: BTreeMap<u64, Pending> = BTreeMap::new();
            for owner in &owners {
                let Some(group) = self.groups.get(&owner.group) else { continue };
                match owner.kind {
                    OwnerKind::Dir => {
                        let Some(dir) = group.dirs.get(&owner.path) else { continue };
                        let entry = pending.entry(owner.group).or_default();
                        if binding {
                            entry.needs_sync = true;
                        }
                        match &name {
                            Some(raw) => {
                                let Some(os) = single_name(raw) else { continue };
                                if !hidden_name(&os) {
                                    for folder in &dir.folders {
                                        let child = if folder.as_os_str().is_empty() {
                                            PathBuf::from(&os)
                                        } else {
                                            folder.join(&os)
                                        };
                                        if is_inside(&child) {
                                            entry.paths.insert(child);
                                        }
                                    }
                                }
                                if let Some(helpers) = dir.helpers.get(&os) {
                                    for relative in helpers {
                                        entry.paths.insert(relative.clone());
                                    }
                                }
                            }
                            None => {
                                for folder in &dir.folders {
                                    entry.paths.insert(folder.clone());
                                }
                                for helpers in dir.helpers.values() {
                                    for relative in helpers {
                                        entry.paths.insert(relative.clone());
                                    }
                                }
                            }
                        }
                    }
                    OwnerKind::File => {
                        if let Some(file) = group.files.get(&owner.path) {
                            let entry = pending.entry(owner.group).or_default();
                            if flags.contains(ReadFlags::DELETE_SELF)
                                || flags.contains(ReadFlags::MOVE_SELF)
                                || flags.contains(ReadFlags::ATTRIB)
                            {
                                entry.needs_sync = true;
                            }
                            for relative in &file.relatives {
                                entry.paths.insert(relative.clone());
                            }
                        }
                    }
                }
            }
            for (group, batch) in pending {
                if batch.paths.is_empty() && !batch.needs_sync {
                    continue;
                }
                if let Some(entry) = self.groups.get(&group) {
                    let sent = entry.sender.try_send(Batch {
                        paths: batch.paths.into_iter().collect(),
                        needs_sync: batch.needs_sync,
                        stop: false,
                    });
                    if sent.is_err() {
                        entry.overflowed.store(true, Ordering::Release);
                    }
                }
            }
            if flags.contains(ReadFlags::IGNORED) {
                self.wds.remove(&wd);
                for group in self.groups.values_mut() {
                    let mut affected = false;
                    for dir in group.dirs.values_mut() {
                        if dir.wd == Some(wd) {
                            dir.wd = None;
                            affected = true;
                        }
                    }
                    for file in group.files.values_mut() {
                        if file.wd == Some(wd) {
                            file.wd = None;
                            affected = true;
                        }
                    }
                    if affected
                        && group.sender.try_send(Batch { paths: Vec::new(), needs_sync: true, stop: false }).is_err()
                    {
                        group.overflowed.store(true, Ordering::Release);
                    }
                }
            }
        }
    }

    pub(super) struct LinuxInotify {
        fd: OwnedFd,
        registry: Arc<Mutex<Registry>>,
        stop: UnixStream,
        stopping: Arc<AtomicBool>,
        alive: Arc<AtomicBool>,
        thread: Mutex<Option<JoinHandle<()>>>,
    }

    impl LinuxInotify {
        pub(super) fn new() -> io::Result<Self> {
            let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
            // A terminal's child must not inherit this descriptor, also when it starts between the two calls.
            let read_fd = rustix::io::fcntl_dupfd_cloexec(&fd, 0)?;
            let (stop, stop_read) = UnixStream::pair()?;
            let registry = Arc::new(Mutex::new(Registry::default()));
            let own = registry.clone();
            let stopping = Arc::new(AtomicBool::new(false));
            let stops = stopping.clone();
            let alive = Arc::new(AtomicBool::new(true));
            let lives = alive.clone();
            let thread = thread::Builder::new()
                .name("inotify".into())
                .spawn(move || watch_loop(read_fd, stop_read, own, stops, lives))?;
            Ok(Self { fd, registry, stop, stopping, alive, thread: Mutex::new(Some(thread)) })
        }

        pub(super) fn is_alive(&self) -> bool {
            self.alive.load(Ordering::Acquire)
        }
    }

    impl Drop for LinuxInotify {
        fn drop(&mut self) {
            self.stopping.store(true, Ordering::Release);
            let _ = (&self.stop).write(&[1]);
            if let Ok(mut guard) = self.thread.lock()
                && let Some(thread) = guard.take()
            {
                let _ = thread.join();
            }
        }
    }

    fn watch_loop(
        fd: OwnedFd,
        stop: UnixStream,
        registry: Arc<Mutex<Registry>>,
        stopping: Arc<AtomicBool>,
        alive: Arc<AtomicBool>,
    ) {
        let mut buffer = [MaybeUninit::<u8>::uninit(); READ_SIZE];
        let mut reader = inotify::Reader::new(&fd, &mut buffer);
        'watch: loop {
            if stopping.load(Ordering::Acquire) {
                break 'watch;
            }
            if reader.is_buffer_empty() {
                let mut fds = [PollFd::new(&fd, PollFlags::IN), PollFd::new(&stop, PollFlags::IN)];
                match poll(&mut fds, None) {
                    Ok(0) => continue,
                    Ok(_) => {}
                    Err(Errno::INTR) => continue,
                    Err(_) => break 'watch,
                }
                if !fds[1].revents().is_empty() {
                    break 'watch;
                }
                if !fds[0].revents().contains(PollFlags::IN) {
                    continue;
                }
            }
            let mut events = Vec::with_capacity(MOST_EVENTS);
            for _ in 0..MOST_EVENTS {
                match reader.next() {
                    Ok(event) => {
                        let name = event.file_name().map(|name| name.to_bytes().to_vec());
                        events.push((event.wd(), event.events(), name));
                    }
                    Err(Errno::WOULDBLOCK | Errno::INTR) => break,
                    Err(_) => break 'watch,
                }
            }
            if events.is_empty() {
                continue;
            }
            let mut registry = registry.lock().unwrap_or_else(PoisonError::into_inner);
            for (wd, flags, name) in events {
                registry.handle(wd, flags, name);
            }
        }
        let mut registry = registry.lock().unwrap_or_else(PoisonError::into_inner);
        for group in registry.groups.values() {
            let _ = group.sender.try_send(Batch { paths: Vec::new(), needs_sync: false, stop: true });
        }
        registry.groups.clear();
        registry.wds.clear();
        drop(registry);
        alive.store(false, Ordering::Release);
    }

    pub(super) struct LinuxWatch {
        inner: Arc<LinuxInotify>,
        group: u64,
        root: PathBuf,
        root_identity: Option<Identity>,
        requested: WatchPaths,
        receiver: Receiver<Batch>,
        wake: SyncSender<Batch>,
        overflowed: Arc<AtomicBool>,
        last_check: Instant,
        last_retry: Instant,
        last_reserve: Instant,
        retry_sync: AtomicBool,
        dropped_folders: Vec<PathBuf>,
        dropped_files: Vec<PathBuf>,
        _reservation: Reservation,
    }

    impl LinuxWatch {
        pub(super) fn new(
            inner: Arc<LinuxInotify>,
            resolved: &Resolved,
            reservation: Reservation,
        ) -> Result<Self, WatchError> {
            check_paths(resolved)?;
            let overflowed = Arc::new(AtomicBool::new(false));
            let (group, receiver, wake) = {
                let mut registry =
                    inner.registry.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
                registry.add_group(&inner.fd, resolved, &reservation, overflowed.clone())?
            };
            if check_paths(resolved).is_err() {
                let mut registry =
                    inner.registry.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
                registry.remove_group(&inner.fd, group);
                return Err(WatchError::Changed);
            }
            Ok(Self {
                inner,
                group,
                root: resolved.root.clone(),
                root_identity: resolved.root_identity,
                requested: resolved.requested.clone(),
                receiver,
                wake,
                overflowed,
                last_check: Instant::now(),
                last_retry: Instant::now(),
                last_reserve: Instant::now(),
                retry_sync: AtomicBool::new(false),
                dropped_folders: resolved.dropped_folders.clone(),
                dropped_files: resolved.dropped_files.clone(),
                _reservation: reservation,
            })
        }

        fn has_skipped(&self) -> bool {
            if self.retry_sync.load(Ordering::Acquire) {
                return true;
            }
            let Ok(registry) = self.inner.registry.lock() else { return false };
            let Some(group) = registry.groups.get(&self.group) else { return false };
            !group.skipped.is_empty()
                || group.dirs.values().any(|dir| dir.wd.is_none())
                || group.files.values().any(|file| file.exists && file.wd.is_none())
        }

        fn all_paths(&self) -> Vec<PathBuf> {
            let Ok(registry) = self.inner.registry.lock() else { return Vec::new() };
            let Some(group) = registry.groups.get(&self.group) else { return Vec::new() };
            let mut paths = BTreeSet::new();
            for dir in group.dirs.values() {
                paths.extend(dir.folders.iter().cloned());
                for relatives in dir.helpers.values() {
                    paths.extend(relatives.iter().cloned());
                }
            }
            for file in group.files.values() {
                paths.extend(file.relatives.iter().cloned());
            }
            paths.into_iter().collect()
        }

        fn overflowed_paths(&mut self) -> Result<Option<Vec<PathBuf>>, WatchError> {
            if !self.overflowed.swap(false, Ordering::AcqRel) {
                return Ok(None);
            }
            let mut paths = self.sync()?;
            paths.extend(self.all_paths());
            self.last_check = Instant::now();
            Ok(Some(paths.into_iter().collect()))
        }

        fn sync(&self) -> Result<BTreeSet<PathBuf>, WatchError> {
            let mut changed = BTreeSet::new();
            for _ in 0..3 {
                let fresh = resolve(&self.root, &self.requested)?;
                if fresh.is_remote() {
                    return Err(WatchError::Remote);
                }
                if fresh.root_identity != self.root_identity {
                    return Err(WatchError::Failed("the workspace folder changed".into()));
                }
                if let Err(e) = check_paths(&fresh) {
                    match e {
                        WatchError::Changed => continue,
                        e => return Err(e),
                    }
                }
                if fresh.dropped_folders != self.dropped_folders || fresh.dropped_files != self.dropped_files {
                    return Err(WatchError::Failed("the watched paths changed".into()));
                }
                let check = fresh.clone();
                let mut registry =
                    self.inner.registry.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
                let result = registry.sync_group(&self.inner.fd, self.group, fresh, &mut changed);
                drop(registry);
                match result {
                    Ok(()) => {
                        if check_paths(&check).is_err() {
                            continue;
                        }
                        self.retry_sync.store(false, Ordering::Release);
                        return Ok(changed);
                    }
                    Err(WatchError::Changed) => continue,
                    Err(e) => return Err(e),
                }
            }
            self.retry_sync.store(true, Ordering::Release);
            Ok(changed)
        }
    }

    impl Watched for LinuxWatch {
        fn dropped(&self) -> WatchPaths {
            WatchPaths { folders: self.dropped_folders.clone(), files: self.dropped_files.clone() }
        }

        fn next(&mut self, timeout: Duration) -> Result<Option<Vec<PathBuf>>, WatchError> {
            let deadline = Instant::now() + timeout;
            let mut paths = BTreeSet::new();
            let mut needs_sync = false;
            loop {
                if !self.inner.is_alive() {
                    return Err(WatchError::Failed("the watcher ended".into()));
                }
                if self.last_reserve.elapsed() >= RETRY_SKIPPED {
                    self.last_reserve = Instant::now();
                    if !descriptors_available(0) {
                        return Err(WatchError::Failed("too few descriptors remain for this watch".into()));
                    }
                }
                if let Some(paths) = self.overflowed_paths()? {
                    return Ok(Some(paths));
                }
                let now = Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    return Ok(None);
                }
                let until_check = REVALIDATE.saturating_sub(self.last_check.elapsed());
                let until_reserve = RETRY_SKIPPED.saturating_sub(self.last_reserve.elapsed());
                let skipped = self.has_skipped();
                let until_retry =
                    if skipped { RETRY_SKIPPED.saturating_sub(self.last_retry.elapsed()) } else { remaining };
                match self.receiver.recv_timeout(remaining.min(until_check).min(until_retry).min(until_reserve)) {
                    Ok(batch) => {
                        if batch.stop {
                            return Err(WatchError::Failed("the watch was stopped".into()));
                        }
                        if !self.inner.is_alive() {
                            return Err(WatchError::Failed("the watcher ended".into()));
                        }
                        needs_sync |= batch.needs_sync;
                        paths.extend(batch.paths);
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if self.last_reserve.elapsed() >= RETRY_SKIPPED {
                            self.last_reserve = Instant::now();
                            if !descriptors_available(0) {
                                return Err(WatchError::Failed("too few descriptors remain for this watch".into()));
                            }
                        }
                        if self.last_check.elapsed() >= REVALIDATE {
                            self.last_check = Instant::now();
                            let changed = self.sync()?;
                            if !changed.is_empty() {
                                return Ok(Some(changed.into_iter().collect()));
                            }
                        } else if skipped && self.last_retry.elapsed() >= RETRY_SKIPPED {
                            self.last_retry = Instant::now();
                            let changed = self.sync()?;
                            if !changed.is_empty() {
                                return Ok(Some(changed.into_iter().collect()));
                            }
                        }
                        if Instant::now() >= deadline {
                            return Ok(None);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(WatchError::Failed("the watcher ended".into()));
                    }
                }
            }
            let mut quiet = Instant::now() + SETTLE;
            let longest = Instant::now() + MOST_SETTLE;
            while Instant::now() < longest {
                if let Some(paths) = self.overflowed_paths()? {
                    return Ok(Some(paths));
                }
                let until = quiet.min(longest);
                let now = Instant::now();
                if now >= until {
                    break;
                }
                match self.receiver.recv_timeout(until - now) {
                    Ok(batch) => {
                        if batch.stop {
                            return Err(WatchError::Failed("the watch was stopped".into()));
                        }
                        if !self.inner.is_alive() {
                            return Err(WatchError::Failed("the watcher ended".into()));
                        }
                        needs_sync |= batch.needs_sync;
                        paths.extend(batch.paths);
                        quiet = Instant::now() + SETTLE;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if let Some(paths) = self.overflowed_paths()? {
                            return Ok(Some(paths));
                        }
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            if let Some(paths) = self.overflowed_paths()? {
                return Ok(Some(paths));
            }
            if needs_sync || self.last_check.elapsed() >= REVALIDATE {
                let changed = self.sync()?;
                self.last_check = Instant::now();
                paths.extend(changed);
            }
            if paths.is_empty() {
                return Ok(None);
            }
            Ok(Some(paths.into_iter().collect()))
        }

        fn waker(&self) -> Box<dyn Fn() + Send + Sync> {
            let wake = self.wake.clone();
            Box::new(move || {
                let _ = wake.send(Batch { paths: Vec::new(), needs_sync: false, stop: true });
            })
        }
    }

    impl Drop for LinuxWatch {
        fn drop(&mut self) {
            if let Ok(mut registry) = self.inner.registry.lock() {
                registry.remove_group(&self.inner.fd, self.group);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::AtomicUsize;

        #[test]
        fn given_queue_overflow_when_handling_then_every_group_is_woken_with_an_overflow() {
            // Given
            let mut registry = Registry::default();
            let (sender, receiver) = mpsc::sync_channel(1);
            let overflowed = Arc::new(AtomicBool::new(false));
            let reservation = Reservation {
                used: Arc::new(Mutex::new(0)),
                connections: Arc::new(Mutex::new(0)),
                count: Arc::new(AtomicUsize::new(0)),
                owner: false,
            };
            registry.groups.insert(
                1,
                Group {
                    sender,
                    overflowed: overflowed.clone(),
                    reservation,
                    dirs: BTreeMap::new(),
                    files: BTreeMap::new(),
                    skipped: BTreeSet::new(),
                    waiting: Vec::new(),
                },
            );

            // When
            registry.handle(-1, ReadFlags::QUEUE_OVERFLOW, None);
            let batch = receiver.recv_timeout(Duration::from_millis(100)).unwrap();

            // Then
            assert!(overflowed.load(Ordering::Acquire));
            assert!(batch.paths.is_empty() && !batch.needs_sync && !batch.stop);
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn given_volume_below_volumes_when_checking_remote_then_it_is_remote_and_tmp_is_local() {
        // Given
        let remote = Path::new("/Volumes/any");
        let local = Path::new("/tmp");

        // When
        let is_remote_volume = is_remote(remote);
        let is_local_volume = is_remote(local);

        // Then
        assert!(is_remote_volume);
        assert!(!is_local_volume);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn given_network_file_system_kind_when_checking_remote_then_it_is_remote_and_ext4_is_not() {
        // Given
        let network = 0x6969;
        let local = 0xef53;

        // When
        let is_network_remote = remote_file_system(network);
        let is_local_remote = remote_file_system(local);

        // Then
        assert!(is_network_remote);
        assert!(!is_local_remote);
    }
}
