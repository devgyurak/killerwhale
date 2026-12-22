//! File system, clock, randomness, processes and stored screens.

mod processes;

use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use kw_app::ports::{Clock, Files, Ids, Screens};
use kw_core::id::SessionId;
use kw_core::path::CanonicalPath;
use kw_core::project::Millis;

pub use processes::SystemProcesses;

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
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Millis {
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Millis::try_from(since.as_millis()).unwrap_or(Millis::MAX)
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
