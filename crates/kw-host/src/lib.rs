//! File system, clock and randomness.

use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use kw_app::ports::{Clock, Files, Ids};
use kw_core::path::CanonicalPath;
use kw_core::project::Millis;

pub struct SystemFiles;

fn checked(path: PathBuf) -> Result<CanonicalPath> {
    CanonicalPath::new(path).map_err(|e| Error::new(ErrorKind::InvalidInput, e))
}

impl Files for SystemFiles {
    fn canonicalize(&self, path: &Path) -> Result<CanonicalPath> {
        checked(std::fs::canonicalize(path)?)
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
