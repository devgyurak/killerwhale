#![allow(unsafe_code, reason = "kqueue and statfs are system call boundaries")]

//! Watches visible paths of a worktree without following folders.

use std::collections::BTreeMap;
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

pub struct FileWatches {
    used: Arc<Mutex<usize>>,
    connections: Arc<Mutex<usize>>,
    #[cfg(target_os = "linux")]
    inotify: Option<Arc<linux::LinuxInotify>>,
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
            #[cfg(target_os = "linux")]
            inotify: linux::LinuxInotify::new().ok().map(Arc::new),
        }
    }

    #[cfg(target_os = "macos")]
    fn open_watch(&self, resolved: Resolved, reservation: Reservation) -> Result<Box<dyn Watched>, WatchError> {
        let watch = mac::KqueueWatch::new(resolved, reservation)?;
        Ok(Box::new(watch))
    }

    #[cfg(target_os = "linux")]
    fn open_watch(&self, resolved: Resolved, reservation: Reservation) -> Result<Box<dyn Watched>, WatchError> {
        let inotify = self.inotify.clone().ok_or(WatchError::Unavailable)?;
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
        let resolved = resolve(root.as_path(), paths)?;
        if resolved.count() == 0 {
            return Err(WatchError::Failed("no paths to watch".into()));
        }
        if resolved.is_remote() {
            return Err(WatchError::Remote);
        }
        let reservation = reserve(&self.used, &self.connections, resolved.count())?;
        self.open_watch(resolved, reservation)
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

fn reserve(used: &Arc<Mutex<usize>>, connections: &Arc<Mutex<usize>>, count: usize) -> Result<Reservation, WatchError> {
    if count > MOST_WATCHES {
        return Err(WatchError::TooMany);
    }
    let mut current = used.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
    if current.saturating_add(count) > MOST_WATCHES {
        return Err(WatchError::Busy);
    }
    let mut open = connections.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
    if *open >= MOST_CONNECTIONS {
        return Err(WatchError::Busy);
    }
    *current += count;
    *open += 1;
    Ok(Reservation {
        used: used.clone(),
        connections: connections.clone(),
        count: Arc::new(AtomicUsize::new(count)),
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
}

impl Resolved {
    fn count(&self) -> usize {
        self.dirs.len() + self.files.len()
    }

    fn is_remote(&self) -> bool {
        self.dirs.keys().any(|path| is_remote(path)) || self.files.keys().any(|path| is_remote(path))
    }
}

fn failed(why: impl Into<String>) -> WatchError {
    WatchError::Failed(why.into())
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
        return Err(failed(format!("{} is not inside the workspace", path.display())));
    }
    if path.components().any(|part| part.as_os_str().eq_ignore_ascii_case(".git")) {
        return Err(failed(format!("{} is the data of git", path.display())));
    }
    Ok(())
}

fn inside_root(root: &Path, path: &Path) -> Result<PathBuf, WatchError> {
    if !path.starts_with(root) {
        return Err(failed(format!("{} leads outside the workspace", path.display())));
    }
    Ok(path.to_path_buf())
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
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(failed(e.to_string())),
        };
        if meta.file_type().is_symlink() {
            check_git(root, &current, relative)?;
            note_dir(dirs, current.clone(), name.clone(), relative);
            let Ok(target) = std::fs::read_link(&next) else { break };
            let mut parts: std::collections::VecDeque<std::ffi::OsString> = if target.is_absolute() {
                if let Ok(stripped) = target.strip_prefix(root) {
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
            current = next;
        }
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

fn resolve(root: &Path, paths: &WatchPaths) -> Result<Resolved, WatchError> {
    let mut dirs: BTreeMap<PathBuf, DirTarget> = BTreeMap::new();
    let mut files: BTreeMap<PathBuf, FileTarget> = BTreeMap::new();

    for relative in &paths.folders {
        check_relative(relative, true)?;
        let full = if relative.as_os_str().is_empty() { root.to_path_buf() } else { root.join(relative) };
        let canonical = match std::fs::canonicalize(&full) {
            Ok(canonical) => canonical,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                note_links(root, relative, &mut dirs)?;
                if let Some((ancestor, missing_name)) = nearest_existing(root, &root.join(relative))? {
                    check_git(root, &ancestor, relative)?;
                    note_dir(&mut dirs, ancestor, missing_name, relative);
                }
                continue;
            }
            Err(e) => return Err(failed(e.to_string())),
        };
        let canonical = inside_root(root, &canonical)?;
        check_git(root, &canonical, relative)?;
        note_links(root, relative, &mut dirs)?;
        if !canonical.is_dir() {
            if let Some((ancestor, missing_name)) = nearest_existing(root, &root.join(relative))? {
                check_git(root, &ancestor, relative)?;
                note_dir(&mut dirs, ancestor, missing_name, relative);
            }
            continue;
        }
        let target = dirs.entry(canonical).or_insert_with_key(|key| dir_entry(key));
        if !target.folders.iter().any(|own| own == relative) {
            target.folders.push(relative.clone());
        }
    }

    for relative in &paths.files {
        check_relative(relative, false)?;
        let name = relative.file_name().ok_or_else(|| failed("a file needs a name"))?.to_os_string();
        let parent_relative = relative.parent().unwrap_or(Path::new(""));
        let parent_full =
            if parent_relative.as_os_str().is_empty() { root.to_path_buf() } else { root.join(parent_relative) };
        let parent = match std::fs::canonicalize(&parent_full) {
            Ok(parent) => {
                let parent = inside_root(root, &parent)?;
                check_git(root, &parent, relative)?;
                if !parent.is_dir() {
                    return Err(failed(format!("{} is not a folder", parent_relative.display())));
                }
                Some(parent)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(failed(e.to_string())),
        };
        let Some(parent) = parent else {
            note_links(root, relative, &mut dirs)?;
            if let Some((ancestor, missing_name)) = nearest_existing(root, &root.join(relative))? {
                check_git(root, &ancestor, relative)?;
                note_dir(&mut dirs, ancestor, missing_name, relative);
            }
            continue;
        };
        let file = parent.join(&name);
        let mut exists = false;
        if let Ok(link_meta) = std::fs::symlink_metadata(&file) {
            match std::fs::canonicalize(&file) {
                Ok(canonical) => {
                    let canonical = inside_root(root, &canonical)?;
                    check_git(root, &canonical, relative)?;
                    let meta = std::fs::metadata(&file).map_err(|e| failed(e.to_string()))?;
                    exists = meta.is_file();
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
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
                            note_dir(&mut dirs, ancestor, missing_name, relative);
                        }
                    }
                }
                Err(e) => return Err(failed(e.to_string())),
            }
        }
        note_links(root, relative, &mut dirs)?;
        {
            let dir = dirs.entry(parent).or_insert_with_key(|key| dir_entry(key));
            let outputs = dir.helpers.entry(name).or_default();
            if !outputs.iter().any(|own| own == relative) {
                outputs.push(relative.clone());
            }
        }
        let file_identity = if exists { identity(&file) } else { None };
        let target =
            files.entry(file).or_insert_with(|| FileTarget { relatives: Vec::new(), exists: false, identity: None });
        if !target.relatives.iter().any(|own| own == relative) {
            target.relatives.push(relative.clone());
        }
        target.exists |= exists;
        if target.identity.is_none() {
            target.identity = file_identity;
        }
    }

    let root_identity = identity(root);
    Ok(Resolved { root: root.to_path_buf(), root_identity, requested: paths.clone(), dirs, files })
}

#[cfg(target_os = "macos")]
fn is_remote(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;

    let Ok(cpath) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `cpath` is a valid C string, and `stat` points to writable memory of the right size.
    if unsafe { libc::statfs(cpath.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return false;
    }
    // SAFETY: statfs filled the struct because it returned success.
    let stat = unsafe { stat.assume_init() };
    // SAFETY: the kernel ends the name with a zero byte.
    let name = unsafe { std::ffi::CStr::from_ptr(stat.f_fstypename.as_ptr()) }.to_bytes();
    matches!(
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
    )
}

#[cfg(target_os = "linux")]
fn is_remote(path: &Path) -> bool {
    let Ok(stat) = rustix::fs::statfs(path) else { return false };
    let magic = stat.f_type as u64;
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

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn is_remote(_: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::ffi::c_void;
    use std::mem::MaybeUninit;
    use std::os::fd::{AsRawFd as _, OwnedFd};
    use std::os::unix::fs::MetadataExt as _;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use kw_app::ports::{WatchError, WatchPaths, Watched};
    use rustix::event::kqueue::{self, Event, EventFilter, EventFlags, VnodeEvents};
    use rustix::fs::{Mode, OFlags, fstat, open};
    use rustix::io::Errno;

    use super::{DirTarget, FileTarget, Identity, MOST_SETTLE, REVALIDATE, Reservation, Resolved, SETTLE, resolve};

    struct Registration {
        fd: OwnedFd,
        outputs: Vec<PathBuf>,
    }

    pub(super) struct KqueueWatch {
        // Dropped before the registrations: a registered descriptor must not outlive the kqueue.
        kqueue: OwnedFd,
        regs: HashMap<u64, Registration>,
        dir_ids: HashMap<PathBuf, u64>,
        file_ids: HashMap<PathBuf, u64>,
        next_id: u64,
        root: PathBuf,
        root_identity: Option<Identity>,
        requested: WatchPaths,
        dirs: BTreeMap<PathBuf, DirTarget>,
        files: BTreeMap<PathBuf, FileTarget>,
        reservation: Reservation,
        last_check: Instant,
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
            let mut watch = Self {
                kqueue,
                regs: HashMap::new(),
                dir_ids: HashMap::new(),
                file_ids: HashMap::new(),
                next_id: 1,
                root: resolved.root,
                root_identity: resolved.root_identity,
                requested: resolved.requested,
                dirs: resolved.dirs,
                files: resolved.files,
                reservation: reserved,
                last_check: Instant::now(),
            };
            let dirs: Vec<_> = watch.dirs.keys().cloned().collect();
            for path in dirs {
                watch.ensure_dir(&path)?;
            }
            let files: Vec<_> = watch.files.keys().cloned().collect();
            for path in files {
                watch.ensure_file(&path)?;
            }
            Ok(watch)
        }

        fn open_path(path: &Path) -> Result<OwnedFd, WatchError> {
            let flags = OFlags::from_bits_retain(libc::O_EVTONLY.cast_unsigned()) | OFlags::CLOEXEC;
            open(path, flags, Mode::empty()).map_err(|e| failed(e.to_string()))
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
            outputs: Vec<PathBuf>,
            expected: Option<Identity>,
        ) -> Result<u64, WatchError> {
            let fd = Self::open_path(path)?;
            if let Some(expected) = expected
                && Self::identity(&fd)? != expected
            {
                return Err(failed(format!("{} changed while it was registered", path.display())));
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
            self.regs.insert(id, Registration { fd, outputs });
            if is_dir {
                self.dir_ids.insert(path.to_path_buf(), id);
            } else {
                self.file_ids.insert(path.to_path_buf(), id);
            }
            Ok(id)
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
                        reg.outputs = self.dirs.get(path).map(dir_outputs).unwrap_or_default();
                    }
                    return Ok(());
                }
                self.remove_registration(id)?;
                self.dir_ids.remove(path);
            }
            let canonical = match std::fs::canonicalize(path) {
                Ok(canonical) => canonical,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(failed(format!("watched folder is gone: {}", path.display())));
                }
                Err(e) => return Err(failed(e.to_string())),
            };
            if !canonical.starts_with(&self.root) {
                return Err(failed(format!("{} leads outside the workspace", path.display())));
            }
            if !std::fs::metadata(path).is_ok_and(|meta| meta.is_dir()) {
                return Err(failed(format!("{} is not a folder", path.display())));
            }
            let outputs = self.dirs.get(path).map(dir_outputs).unwrap_or_default();
            let expected = self.dirs.get(path).and_then(|dir| dir.identity);
            self.add_registration(path, true, outputs, expected)?;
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
                        reg.outputs = self.files.get(path).map(|file| file.relatives.clone()).unwrap_or_default();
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
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(failed(e.to_string())),
            };
            if !canonical.starts_with(&self.root) {
                return Err(failed(format!("{} leads outside the workspace", path.display())));
            }
            let meta = std::fs::metadata(path).map_err(|e| failed(e.to_string()))?;
            if !meta.is_file() {
                return Err(failed(format!("{} is not a file", path.display())));
            }
            let outputs = self.files.get(path).map(|file| file.relatives.clone()).unwrap_or_default();
            let expected = self.files.get(path).and_then(|file| file.identity);
            self.add_registration(path, false, outputs, expected)?;
            Ok(())
        }

        fn wait_events(&self, timeout: Duration, events: &mut BTreeSet<PathBuf>) -> Result<usize, WatchError> {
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
                if let Some(registration) = self.regs.get(&id) {
                    for path in &registration.outputs {
                        events.insert(path.clone());
                    }
                }
                // An id that is not there belongs to a closed descriptor whose number was used again.
            }
            Ok(count)
        }

        fn reconcile(&mut self) -> Result<BTreeSet<PathBuf>, WatchError> {
            for _ in 0..3 {
                match self.reconcile_once() {
                    Ok(changed) => return Ok(changed),
                    Err(e) if e.to_string().contains("changed while it was registered") => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(failed("watched paths kept changing while they were registered"))
        }

        fn reconcile_once(&mut self) -> Result<BTreeSet<PathBuf>, WatchError> {
            let fresh = resolve(Path::new(&self.root), &self.requested)?;
            if fresh.is_remote() {
                return Err(WatchError::Remote);
            }
            if fresh.root_identity != self.root_identity {
                return Err(failed("the workspace folder changed"));
            }
            self.reservation.resize(fresh.count())?;
            let mut changed = BTreeSet::new();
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
            let dirs: Vec<_> = self.dirs.keys().cloned().collect();
            for path in dirs {
                self.ensure_dir(&path)?;
            }
            let files: Vec<_> = self.files.keys().cloned().collect();
            for path in files {
                self.ensure_file(&path)?;
            }
            Ok(changed)
        }
    }

    impl Watched for KqueueWatch {
        fn next(&mut self, timeout: Duration) -> Result<Option<Vec<PathBuf>>, WatchError> {
            let mut paths = BTreeSet::new();
            let deadline = Instant::now() + timeout;
            loop {
                let now = Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    return Ok(None);
                }
                let until_check = REVALIDATE.saturating_sub(self.last_check.elapsed());
                let count = self.wait_events(remaining.min(until_check), &mut paths)?;
                if count > 0 {
                    break;
                }
                if self.last_check.elapsed() >= REVALIDATE {
                    self.last_check = Instant::now();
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
                let more = self.wait_events(until - now, &mut paths)?;
                if more > 0 {
                    quiet = Instant::now() + SETTLE;
                } else if Instant::now() >= quiet {
                    break;
                }
            }
            let changed = self.reconcile()?;
            self.last_check = Instant::now();
            paths.extend(changed);
            if paths.is_empty() {
                return Ok(None);
            }
            Ok(Some(paths.into_iter().collect()))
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

    use super::{Identity, MOST_SETTLE, REVALIDATE, Reservation, Resolved, SETTLE, resolve};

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

    struct Group {
        sender: SyncSender<Vec<PathBuf>>,
        reservation: Reservation,
        targets: Vec<PathBuf>,
        dirs: BTreeMap<PathBuf, DirState>,
        files: BTreeMap<PathBuf, FileState>,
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
        ) -> Result<BTreeSet<PathBuf>, WatchError> {
            let Some(mut group) = self.groups.remove(&group_id) else { return Ok(BTreeSet::new()) };
            let result = (|| {
                group.reservation.resize(fresh.count())?;
                let mut changed = BTreeSet::new();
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
                        Err(e) => return Err(WatchError::Failed(e.to_string())),
                    };
                    if let Some(wd) = new
                        && state.identity.is_some_and(|expected| super::identity(path) != Some(expected))
                    {
                        if !self.wds.contains_key(&wd) {
                            let _ = inotify::remove_watch(fd, wd);
                        }
                        return Err(WatchError::Failed(format!("{} changed while it was registered", path.display())));
                    }
                    let old = state.wd;
                    if old != new {
                        if old.is_some() {
                            self.remove_owner(fd, group_id, path, OwnerKind::Dir);
                        }
                        state.wd = new;
                    }
                    if let Some(wd) = new {
                        self.add_owner(wd, Owner { group: group_id, path: path.clone(), kind: OwnerKind::Dir });
                    }
                }
                for (path, state) in group.files.iter_mut() {
                    let new = if state.exists {
                        match inotify::add_watch(fd, path.as_path(), file_mask()) {
                            Ok(wd) => Some(wd),
                            Err(Errno::NOENT | Errno::NOTDIR) => None,
                            Err(e) => return Err(WatchError::Failed(e.to_string())),
                        }
                    } else {
                        None
                    };
                    if let Some(wd) = new
                        && state.identity.is_some_and(|expected| super::identity(path) != Some(expected))
                    {
                        if !self.wds.contains_key(&wd) {
                            let _ = inotify::remove_watch(fd, wd);
                        }
                        return Err(WatchError::Failed(format!("{} changed while it was registered", path.display())));
                    }
                    let old = state.wd;
                    if old != new {
                        if old.is_some() {
                            self.remove_owner(fd, group_id, path, OwnerKind::File);
                        }
                        state.wd = new;
                    }
                    if let Some(wd) = new {
                        self.add_owner(wd, Owner { group: group_id, path: path.clone(), kind: OwnerKind::File });
                    }
                }
                Ok(changed)
            })();
            self.groups.insert(group_id, group);
            result
        }

        fn add_group(
            &mut self,
            fd: &OwnedFd,
            resolved: &Resolved,
            reservation: &Reservation,
        ) -> Result<(u64, Receiver<Vec<PathBuf>>), WatchError> {
            let id = self.next_group.max(1);
            self.next_group = id.wrapping_add(1).max(1);
            let (sender, receiver) = mpsc::sync_channel(QUEUE);
            let mut targets = BTreeSet::new();
            let mut dirs = BTreeMap::new();
            for (path, target) in &resolved.dirs {
                for folder in &target.folders {
                    targets.insert(folder.clone());
                }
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
                for relative in &target.relatives {
                    targets.insert(relative.clone());
                }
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
            self.groups.insert(
                id,
                Group {
                    sender,
                    reservation: reservation.branch(),
                    targets: targets.into_iter().collect(),
                    dirs,
                    files,
                },
            );
            if let Err(e) = self.sync_group(fd, id, resolved.clone()) {
                self.remove_group(fd, id);
                return Err(e);
            }
            Ok((id, receiver))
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
                    let _ = group.sender.try_send(group.targets.clone());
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
            let mut pending: BTreeMap<u64, BTreeSet<PathBuf>> = BTreeMap::new();
            for owner in &owners {
                let Some(group) = self.groups.get(&owner.group) else { continue };
                match owner.kind {
                    OwnerKind::Dir => {
                        let Some(dir) = group.dirs.get(&owner.path) else { continue };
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
                                            pending.entry(owner.group).or_default().insert(child);
                                        }
                                    }
                                }
                                if let Some(helpers) = dir.helpers.get(&os) {
                                    for relative in helpers {
                                        pending.entry(owner.group).or_default().insert(relative.clone());
                                    }
                                }
                            }
                            None => {
                                for folder in &dir.folders {
                                    pending.entry(owner.group).or_default().insert(folder.clone());
                                }
                                for helpers in dir.helpers.values() {
                                    for relative in helpers {
                                        pending.entry(owner.group).or_default().insert(relative.clone());
                                    }
                                }
                            }
                        }
                    }
                    OwnerKind::File => {
                        if let Some(file) = group.files.get(&owner.path) {
                            for relative in &file.relatives {
                                pending.entry(owner.group).or_default().insert(relative.clone());
                            }
                        }
                    }
                }
            }
            for (group, paths) in pending {
                if paths.is_empty() {
                    continue;
                }
                if let Some(entry) = self.groups.get(&group) {
                    let _ = entry.sender.try_send(paths.into_iter().collect());
                }
            }
            if flags.contains(ReadFlags::IGNORED) {
                self.wds.remove(&wd);
                for group in self.groups.values_mut() {
                    for dir in group.dirs.values_mut() {
                        if dir.wd == Some(wd) {
                            dir.wd = None;
                        }
                    }
                    for file in group.files.values_mut() {
                        if file.wd == Some(wd) {
                            file.wd = None;
                        }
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
        thread: Mutex<Option<JoinHandle<()>>>,
    }

    impl LinuxInotify {
        pub(super) fn new() -> io::Result<Self> {
            let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
            let read_fd = rustix::io::dup(&fd)?;
            // `dup` does not copy close-on-exec, and a terminal's child must not inherit this descriptor.
            rustix::io::fcntl_setfd(&read_fd, rustix::io::FdFlags::CLOEXEC)?;
            let (stop, stop_read) = UnixStream::pair()?;
            let registry = Arc::new(Mutex::new(Registry::default()));
            let own = registry.clone();
            let stopping = Arc::new(AtomicBool::new(false));
            let stops = stopping.clone();
            let thread = thread::Builder::new()
                .name("inotify".into())
                .spawn(move || watch_loop(read_fd, stop_read, own, stops))?;
            Ok(Self { fd, registry, stop, stopping, thread: Mutex::new(Some(thread)) })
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

    fn watch_loop(fd: OwnedFd, stop: UnixStream, registry: Arc<Mutex<Registry>>, stopping: Arc<AtomicBool>) {
        let mut buffer = [MaybeUninit::<u8>::uninit(); READ_SIZE];
        let mut reader = inotify::Reader::new(&fd, &mut buffer);
        loop {
            if stopping.load(Ordering::Acquire) {
                return;
            }
            if reader.is_buffer_empty() {
                let mut fds = [PollFd::new(&fd, PollFlags::IN), PollFd::new(&stop, PollFlags::IN)];
                match poll(&mut fds, None) {
                    Ok(0) => continue,
                    Ok(_) => {}
                    Err(Errno::INTR) => continue,
                    Err(_) => return,
                }
                if !fds[1].revents().is_empty() {
                    return;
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
                    Err(_) => return,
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
    }

    pub(super) struct LinuxWatch {
        inner: Arc<LinuxInotify>,
        group: u64,
        root: PathBuf,
        root_identity: Option<Identity>,
        requested: WatchPaths,
        receiver: Receiver<Vec<PathBuf>>,
        last_check: Instant,
        _reservation: Reservation,
    }

    impl LinuxWatch {
        pub(super) fn new(
            inner: Arc<LinuxInotify>,
            resolved: &Resolved,
            reservation: Reservation,
        ) -> Result<Self, WatchError> {
            let (group, receiver) = {
                let mut registry =
                    inner.registry.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
                registry.add_group(&inner.fd, resolved, &reservation)?
            };
            Ok(Self {
                inner,
                group,
                root: resolved.root.clone(),
                root_identity: resolved.root_identity,
                requested: resolved.requested.clone(),
                receiver,
                last_check: Instant::now(),
                _reservation: reservation,
            })
        }

        fn sync(&self) -> Result<BTreeSet<PathBuf>, WatchError> {
            for _ in 0..3 {
                let fresh = resolve(&self.root, &self.requested)?;
                if fresh.is_remote() {
                    return Err(WatchError::Remote);
                }
                if fresh.root_identity != self.root_identity {
                    return Err(WatchError::Failed("the workspace folder changed".into()));
                }
                let mut registry =
                    self.inner.registry.lock().map_err(|_| WatchError::Failed("the watcher is broken".into()))?;
                match registry.sync_group(&self.inner.fd, self.group, fresh) {
                    Ok(changed) => return Ok(changed),
                    Err(e) if e.to_string().contains("changed while it was registered") => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(WatchError::Failed("watched paths kept changing while they were registered".into()))
        }
    }

    impl Watched for LinuxWatch {
        fn next(&mut self, timeout: Duration) -> Result<Option<Vec<PathBuf>>, WatchError> {
            let deadline = Instant::now() + timeout;
            let first = loop {
                let now = Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    return Ok(None);
                }
                let until_check = REVALIDATE.saturating_sub(self.last_check.elapsed());
                match self.receiver.recv_timeout(remaining.min(until_check)) {
                    Ok(paths) => break paths,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if self.last_check.elapsed() >= REVALIDATE {
                            self.last_check = Instant::now();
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
            };
            let mut paths: BTreeSet<PathBuf> = first.into_iter().collect();
            let mut quiet = Instant::now() + SETTLE;
            let longest = Instant::now() + MOST_SETTLE;
            while Instant::now() < longest {
                let until = quiet.min(longest);
                let now = Instant::now();
                if now >= until {
                    break;
                }
                match self.receiver.recv_timeout(until - now) {
                    Ok(more) => {
                        paths.extend(more);
                        quiet = Instant::now() + SETTLE;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            let changed = self.sync()?;
            self.last_check = Instant::now();
            paths.extend(changed);
            Ok(Some(paths.into_iter().collect()))
        }
    }

    impl Drop for LinuxWatch {
        fn drop(&mut self) {
            if let Ok(mut registry) = self.inner.registry.lock() {
                registry.remove_group(&self.inner.fd, self.group);
            }
        }
    }
}
