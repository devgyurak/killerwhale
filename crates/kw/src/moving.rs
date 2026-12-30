//! Moves the folder with all data from its old name to the new one, with the worktrees in it.

use std::error::Error;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kw_app::api::Caller;
use kw_git::SystemGit;
use kw_ipc::{AllLocks, Client, ClientError, DataFolder, Endpoint, InUse};
use kw_store::SqliteStore;

/// Somebody who starts at the same time may be moving it.
const LONGEST_WAIT: Duration = Duration::from_secs(3);

/// Holds the folder so that no daemon and no window can use it. None when one does.
fn hold(endpoint: &Endpoint) -> Option<AllLocks> {
    let until = Instant::now() + LONGEST_WAIT;
    loop {
        match endpoint.lock_all() {
            Ok(Ok(locks)) => return Some(locks),
            // It stays open for long.
            Ok(Err(InUse::ByWindow)) => return None,
            // An error counts as in use.
            Ok(Err(InUse::ByDaemon)) | Err(_) => {}
        }
        let runs = !matches!(Client::connect(endpoint, Caller::default()), Err(ClientError::NotRunning));
        if runs || Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Worktrees we have made: `worktrees/<project>/<name>`.
fn worktrees(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    // What cannot be looked at is not the same as nothing.
    let below = |folder: &Path| match std::fs::read_dir(folder) {
        Ok(entries) => entries.map(|entry| entry.map(|entry| entry.path())).collect::<std::io::Result<Vec<_>>>(),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(Vec::new()),
        Err(e) => Err(e),
    };
    let projects = below(&folder.join("worktrees"))?;
    let trees = projects.iter().map(|project| below(project)).collect::<std::io::Result<Vec<_>>>()?;
    Ok(trees.into_iter().flatten().filter(|tree| tree.join(".git").is_file()).collect())
}

/// Everything after the new name. Can be done again.
fn finish(data: &DataFolder) -> Result<(), Box<dyn Error>> {
    // From here on the old name leads to the new one, so nothing is lost when one of the next steps fails.
    data.link()?;
    let (old, new) = (data.old_place(), data.new_place());
    let real = new.canonicalize()?;
    let real_old = real.with_file_name(old.file_name().unwrap_or_default());
    if new.join("state.db").try_exists()? {
        let store = SqliteStore::open(&new.join("state.db"))?;
        store.relocate(&real_old, &real)?;
        store.relocate(&old, &new)?;
    }
    let git = SystemGit::default();
    let mut failed = Vec::new();
    for tree in worktrees(&real)? {
        if let Err(error) = git.follow_worktree(&tree, &[&real_old, &old], &real) {
            failed.push(format!("{}: {error}", tree.display()));
        }
    }
    if !failed.is_empty() {
        return Err(format!("git could not be told about {}", failed.join("; ")).into());
    }
    Ok(data.finished()?)
}

/// The folder to start a daemon in. It is moved now when that is due and nobody uses it, and otherwise at a later start.
pub fn settle(data: &DataFolder) -> PathBuf {
    if !data.is_due() {
        let folder = data.now();
        // Without it only an older version, used later, could take its place.
        let _ = Endpoint::new(&folder).prepare().and_then(|()| data.claim());
        return folder;
    }
    let Some(_locks) = hold(&Endpoint::new(data.now())) else { return data.now() };
    // Somebody else may have done it while we waited.
    if data.is_due() {
        let is_named = data.is_named() || data.rename().inspect_err(|e| note(data, "not moved", e)).is_ok();
        if is_named {
            match finish(data) {
                Ok(()) => note(data, "moved here", &data.old_place().display()),
                Err(e) => note(data, "moved here, and the rest is tried again at the next start", &e),
            }
        }
    }
    data.now()
}

fn note(data: &DataFolder, what: &str, why: &dyn std::fmt::Display) {
    let log = data.now().join("daemon.log");
    // Whoever cannot write there has more to worry about than this line.
    let file = File::options().create(true).append(true).mode(0o600).open(log);
    let _ = file.and_then(|mut file| writeln!(file, "data folder {what}: {why}"));
}
