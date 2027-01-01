//! File system, clock, randomness, processes and stored screens.

mod bring;
mod language;
mod power;
mod processes;
mod search;
mod trash;
mod tree;
mod watch;

#[cfg(target_os = "macos")]
use std::ffi::OsString;
use std::io::{Error, ErrorKind, Result, Write};
#[cfg(not(target_os = "macos"))]
use std::os::fd::AsRawFd;
use std::os::fd::OwnedFd;
#[cfg(target_os = "macos")]
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use kw_app::ports::{Clock, Files, HeldFolder, Ids, Screens};
use kw_core::id::SessionId;
use kw_core::path::CanonicalPath;
use kw_core::project::Millis;
use rustix::fs::{Mode, OFlags};

pub use language::{missing_language, wanted_languages};
pub use power::SystemPower;
pub use processes::SystemProcesses;
pub use tree::DiskTree;
pub use watch::FileWatches;

pub struct SystemFiles;

fn checked(path: PathBuf) -> Result<CanonicalPath> {
    CanonicalPath::new(path).map_err(|e| Error::new(ErrorKind::InvalidInput, e))
}

impl Files for SystemFiles {
    fn canonicalize(&self, path: &Path) -> Result<CanonicalPath> {
        checked(std::fs::canonicalize(path)?)
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code, reason = "only pathconf tells this")]
    fn ignores_case(&self, path: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;

        let Some(there) = path.ancestors().find(|folder| folder.exists()) else { return false };
        let Ok(name) = std::ffi::CString::new(there.as_os_str().as_bytes()) else { return false };
        // SAFETY: `name` ends with a zero byte and outlives the call, which only reads it.
        let tells_apart = unsafe { libc::pathconf(name.as_ptr(), libc::_PC_CASE_SENSITIVE) };
        tells_apart == 0
    }

    #[cfg(not(target_os = "macos"))]
    fn ignores_case(&self, _: &Path) -> bool {
        false
    }

    fn identity(&self, path: &Path) -> Option<String> {
        let meta = std::fs::symlink_metadata(path).ok().filter(std::fs::Metadata::is_dir)?;
        // Numbers of deleted folders are given out again, but not with the same time. A file system without creation
        // times still tells the device and number apart from another folder.
        Some(match meta.created().ok().and_then(|made| made.duration_since(UNIX_EPOCH).ok()) {
            Some(made) => format!("{}:{}", meta.ino(), made.as_nanos()),
            None => format!("{}:{}", meta.dev(), meta.ino()),
        })
    }

    fn canonicalize_lossy(&self, path: &Path) -> Result<CanonicalPath> {
        if !path.is_absolute() {
            return Err(Error::new(ErrorKind::InvalidInput, "not an absolute path"));
        }
        for ancestor in path.ancestors() {
            match std::fs::canonicalize(ancestor) {
                Ok(real) => {
                    let rest = path.strip_prefix(ancestor).map_err(|e| Error::new(ErrorKind::InvalidInput, e))?;
                    return checked(real.join(rest));
                }
                // Unreadable is not absent. Climbing to the parent could attach the folder to another workspace.
                Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Err(e),
                Err(_) => {}
            }
        }
        Err(Error::from(ErrorKind::NotFound))
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn may_exist(&self, path: &Path) -> bool {
        // A broken symlink still occupies the name.
        !matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == ErrorKind::NotFound)
    }

    fn create_dir_all(&self, path: &Path) -> Result<()> {
        std::fs::create_dir_all(path)
    }

    fn hold(&self, path: &Path) -> Result<Box<dyn HeldFolder>> {
        // This needs no permission to list the folder, and does not keep its volume from being ejected.
        #[cfg(target_os = "macos")]
        let kind = OFlags::from_bits_retain((libc::O_EVTONLY | libc::O_SEARCH).cast_unsigned());
        #[cfg(not(target_os = "macos"))]
        let kind = OFlags::PATH;
        let folder = rustix::fs::open(path, kind | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
        Ok(Box::new(OpenFolder(folder)))
    }
}

struct OpenFolder(OwnedFd);

impl HeldFolder for OpenFolder {
    fn path(&self) -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        let path = PathBuf::from(OsString::from_vec(rustix::fs::getpath(&self.0).ok()?.into_bytes()));
        #[cfg(not(target_os = "macos"))]
        let path = std::fs::read_link(format!("/proc/self/fd/{}", self.0.as_raw_fd())).ok()?;
        // What the system says about a deleted folder is where it was, and something else may be there now.
        let (held, there) = (rustix::fs::fstat(&self.0).ok()?, std::fs::symlink_metadata(&path).ok()?);
        #[allow(clippy::cast_sign_loss, clippy::unnecessary_cast, reason = "the standard library shows it this way")]
        let is_same = (held.st_dev as u64, held.st_ino as u64) == (there.dev(), there.ino());
        is_same.then_some(path)
    }
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Millis {
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Millis::try_from(since.as_millis()).unwrap_or(Millis::MAX)
    }

    fn ticks(&self) -> Millis {
        static FIRST: LazyLock<Instant> = LazyLock::new(Instant::now);
        Millis::try_from(FIRST.elapsed().as_millis()).unwrap_or(Millis::MAX)
    }
}

pub struct RandomIds;

impl Ids for RandomIds {
    fn fresh(&self) -> String {
        let mut bytes = [0u8; 8];
        if getrandom::fill(&mut bytes).is_err() {
            // Systems without OS randomness are not supported, but fall back to the time so that a repeated id never overwrites data.
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
            bytes.copy_from_slice(&nanos.to_le_bytes()[..8]);
        }
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Screens as files, one per session.
pub struct ScreenFiles {
    dir: PathBuf,
}

impl ScreenFiles {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self, session: &SessionId) -> Result<PathBuf> {
        let id = session.as_str();
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(Error::new(ErrorKind::InvalidInput, "not a session id"));
        }
        Ok(self.dir.join(format!("{id}.screen")))
    }
}

/// Writes next to the target and renames, so a crash leaves either the old or the new content. Only the user can read it.
pub fn write_private(path: &Path, content: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or_else(|| Error::new(ErrorKind::InvalidInput, "not a file path"))?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let temporary = dir.join(format!(".{}.{}", path.file_name().unwrap_or_default().display(), RandomIds.fresh()));
    let write = || {
        let mut file = std::fs::File::options().write(true).create_new(true).mode(0o600).open(&temporary)?;
        file.write_all(content)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    };
    write().inspect_err(|_| drop(std::fs::remove_file(&temporary)))
}

fn found<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Screens for ScreenFiles {
    fn save(&self, session: &SessionId, screen: &[u8]) -> Result<()> {
        write_private(&self.path(session)?, screen)
    }

    fn load(&self, session: &SessionId) -> Result<Option<Vec<u8>>> {
        found(std::fs::read(self.path(session)?))
    }

    fn delete(&self, session: &SessionId) -> Result<()> {
        found(std::fs::remove_file(self.path(session)?)).map(drop)
    }
}
