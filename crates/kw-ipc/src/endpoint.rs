//! Where the daemon listens, and how only one of them does.

use std::fs::{File, Permissions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use rustix::fs::FlockOperation;

/// Longest path a socket can have on macOS; Linux allows a little more.
const MAX_SOCKET_PATH: usize = 103;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    home: PathBuf,
}

/// Held for the life of the daemon. The kernel releases it however the process ends.
pub struct Lock(File);

fn uid() -> u32 {
    rustix::process::getuid().as_raw()
}

/// Creates a folder only we can enter, or checks that an existing one is.
fn private_dir(path: &Path) -> io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).recursive(true).create(path) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.uid() != uid() {
        return Err(io::Error::new(ErrorKind::PermissionDenied, format!("{} is not our own folder", path.display())));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(path, Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Fields are dropped in this order.
pub struct AllLocks {
    _window: Lock,
    _daemon: Lock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InUse {
    ByDaemon,
    ByWindow,
}

impl Endpoint {
    /// `home` is the data folder of killerwhale.
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn socket(&self) -> PathBuf {
        let path = self.home.join("daemon.sock");
        if path.as_os_str().len() <= MAX_SOCKET_PATH {
            return path;
        }
        // FNV-1a: must stay the same between builds, which the hasher of the standard library does not promise.
        let hash = path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3));
        PathBuf::from(format!("/tmp/killerwhale-{}/{hash:016x}.sock", uid()))
    }

    /// Creates the data folder, closed to others.
    pub fn prepare(&self) -> io::Result<()> {
        private_dir(&self.home)
    }

    /// None when another daemon runs on the same folder, or somebody is just looking.
    pub fn lock(&self) -> io::Result<Option<Lock>> {
        self.lock_file("daemon.lock")
    }

    /// None when another window is open. Two would write the same document and undo what the other one did.
    pub fn lock_window(&self) -> io::Result<Option<Lock>> {
        self.lock_file("window.lock")
    }

    /// Both of them, in a folder that is there: it is not created again when somebody has moved it. That of the daemon is
    /// taken first and given back last, so a window that is locked alone is open.
    pub fn lock_all(&self) -> io::Result<Result<AllLocks, InUse>> {
        let Some(daemon) = self.lock_there("daemon.lock")? else { return Ok(Err(InUse::ByDaemon)) };
        let window = self.lock_there("window.lock")?;
        Ok(window.map(|window| AllLocks { _window: window, _daemon: daemon }).ok_or(InUse::ByWindow))
    }

    fn lock_file(&self, name: &str) -> io::Result<Option<Lock>> {
        self.prepare()?;
        self.lock_there(name)
    }

    /// Has a daemon this folder, or does somebody look just now? Creates nothing.
    pub fn is_held(&self) -> io::Result<bool> {
        match File::options().write(true).open(self.home.join("daemon.lock")) {
            Ok(file) => match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => Ok(false),
                Err(rustix::io::Errno::WOULDBLOCK) => Ok(true),
                Err(e) => Err(e.into()),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn lock_there(&self, name: &str) -> io::Result<Option<Lock>> {
        let mut options = File::options();
        let file = options.create(true).truncate(false).write(true).mode(0o600).open(self.home.join(name))?;
        match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(Lock(file))),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Process that listened last. Only the running daemon while the lock is taken.
    pub fn owner(&self) -> Option<u32> {
        std::fs::read_to_string(self.home.join("daemon.lock")).ok()?.trim().parse().ok()
    }

    /// Takes the lock as proof that a socket left behind belongs to nobody.
    pub fn listen(&self, lock: &Lock) -> io::Result<UnixListener> {
        let path = self.socket();
        path.parent().map_or(Ok(()), private_dir)?;
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        lock.0.set_len(0)?;
        writeln!(&lock.0, "{}", std::process::id())?;
        Ok(listener)
    }

    pub(crate) fn connect(&self) -> io::Result<UnixStream> {
        let stream = UnixStream::connect(self.socket())?;
        // Someone else could have prepared the folder in /tmp before we did.
        let is_own = is_own(&stream).map_err(|e| match e.kind() {
            // Closed while we looked at it.
            ErrorKind::InvalidInput | ErrorKind::NotConnected => ErrorKind::ConnectionRefused.into(),
            _ => e,
        })?;
        if !is_own {
            return Err(io::Error::new(ErrorKind::PermissionDenied, "the socket belongs to another user"));
        }
        Ok(stream)
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn is_own(stream: &UnixStream) -> io::Result<bool> {
    Ok(rustix::net::sockopt::socket_peercred(stream)?.uid.as_raw() == uid())
}

/// The folder is ours and closed to others, which `private_dir` checked. macOS has no safe call for the peer's user.
#[cfg(not(target_os = "linux"))]
pub(crate) fn is_own(stream: &UnixStream) -> io::Result<bool> {
    let Some(path) = stream.peer_addr()?.as_pathname().map(Path::to_path_buf) else { return Ok(true) };
    let folder = path.parent().map(std::fs::symlink_metadata).transpose()?;
    Ok(folder.is_none_or(|meta| meta.is_dir() && meta.uid() == uid() && meta.mode() & 0o022 == 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_running_daemon_when_two_windows_open_on_its_folder_then_only_the_first_can() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::new(dir.path().join("home"));
        let _daemon = endpoint.lock().unwrap().unwrap();

        // When
        let first = endpoint.lock_window().unwrap();
        let second = endpoint.lock_window().unwrap();

        // Then
        assert_eq!((first.is_some(), second.is_some()), (true, false));
    }

    #[test]
    fn given_two_daemons_on_one_folder_when_locking_then_only_the_first_gets_it() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::new(dir.path().join("home"));

        // When
        let first = endpoint.lock().unwrap();
        let second = endpoint.lock().unwrap();
        drop(first);
        let after_end = endpoint.lock().unwrap();

        // Then
        assert!(second.is_none());
        assert!(after_end.is_some());
    }

    #[test]
    fn given_socket_left_by_a_crash_when_listening_then_it_is_replaced_and_private() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::new(dir.path().join("home"));
        let lock = endpoint.lock().unwrap().unwrap();
        drop(endpoint.listen(&lock).unwrap());

        // When
        let listener = endpoint.listen(&lock);

        // Then
        assert!(listener.is_ok());
        assert_eq!(std::fs::metadata(endpoint.socket()).unwrap().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(endpoint.home()).unwrap().mode() & 0o777, 0o700);
    }

    #[test]
    fn given_very_long_home_when_choosing_the_socket_then_the_path_fits_and_is_stable() {
        // Given
        let endpoint = Endpoint::new(format!("/{}", "x".repeat(200)));

        // When
        let path = endpoint.socket();

        // Then
        assert!(path.as_os_str().len() <= MAX_SOCKET_PATH);
        assert_eq!(path, Endpoint::new(format!("/{}", "x".repeat(200))).socket());
        assert_ne!(path, Endpoint::new(format!("/{}", "x".repeat(201))).socket());
    }
}
