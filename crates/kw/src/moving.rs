//! Moves the folder with all data from its old name to the new one, with the worktrees in it.

use std::error::Error;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kw_app::api::Caller;
use kw_core::moving::{OLD_DATA, rebased, renamed};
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

/// Is this a worktree? One that cannot be looked at may be, and following it then says why.
fn may_have_link(tree: &Path) -> bool {
    match tree.join(".git").symlink_metadata() {
        Ok(meta) => meta.is_file(),
        Err(e) => !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory),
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
    Ok(trees.into_iter().flatten().filter(|tree| may_have_link(tree)).collect())
}

/// Where a path leads that was in the old folder. The home itself may be reached through a link: `named` is the new place for
/// a path that was written so, and `real` for one without links.
fn now(data: &DataFolder, real: &Path, named: &Path) -> impl Fn(&Path) -> Option<PathBuf> {
    let real_old = real.with_file_name(OLD_DATA);
    move |path| {
        rebased(path, &real_old, real).or_else(|| renamed(path, &data.old_place(), named, |own| data.was_in(own)))
    }
}

/// Everything after the new name. Can be done again.
fn finish(data: &DataFolder) -> Result<(), Box<dyn Error>> {
    // From here on the old name leads to the new one, so nothing is lost when one of the next steps fails.
    data.link()?;
    let new = data.new_place();
    let real = new.canonicalize()?;
    if new.join("state.db").try_exists()? {
        let store = SqliteStore::open(&new.join("state.db"))?;
        store.relocate(&now(data, &real, &new))?;
    }
    // From here on it is moved. Git finds the worktrees through the link until it knows their new place.
    data.leave_worktrees()?;
    Ok(data.finished()?)
}

/// Tells git where the worktrees are now. Can be done again, also while a daemon runs.
fn follow(data: &DataFolder) -> Result<(), Box<dyn Error>> {
    let real = data.new_place().canonicalize()?;
    // Git gets the real place, which is there also when the link to the home has gone.
    let now = now(data, &real, &real);
    let git = SystemGit::default();
    let mut failed = Vec::new();
    for tree in worktrees(&real)? {
        if let Err(error) = git.follow_worktree(&tree, &now) {
            failed.push(format!("{}: {error}", tree.display()));
        }
    }
    if failed.is_empty() { Ok(data.worktrees_followed()?) } else { Err(failed.join("; ").into()) }
}

/// The folder to start a daemon in. It is moved now when that is due and nobody uses it, and otherwise at a later start.
pub fn settle(data: &DataFolder) -> PathBuf {
    if data.is_due() {
        let is_moved = move_it(data);
        if is_moved && let Err(error) = follow(data) {
            let what = "needs its old name until git can be told about these worktrees, which is tried at every start. \
                        Delete those whose repository is gone for good";
            note(data, what, &error);
        }
        return data.now();
    }
    if data.is_taken() {
        note(data, "stays here", &format!("something else is in {}", data.new_place().display()));
    }
    // Without it only an older version, used later, could take its place.
    let _ = Endpoint::new(data.now()).prepare().and_then(|()| data.claim());
    if data.has_left_worktrees() {
        // It was said at the first time. A disk may be away for long.
        let _ = follow(data);
    }
    data.now()
}

/// Says whether all is done that nobody may see half done. The locks are given back then: git may take long.
fn move_it(data: &DataFolder) -> bool {
    let Some(_locks) = hold(&Endpoint::new(data.now())) else { return false };
    // Somebody else may have done it while we waited.
    let is_named =
        data.is_named() || (data.is_due() && data.rename().inspect_err(|e| note(data, "not moved", e)).is_ok());
    if !is_named {
        return false;
    }
    match finish(data) {
        Ok(()) => note(data, "moved here", &data.old_place().display()),
        Err(ref error) => note(data, "moved here, and the rest is tried again at the next start", error),
    }
    !data.is_due()
}

fn note(data: &DataFolder, what: &str, why: &dyn std::fmt::Display) {
    let log = data.now().join("daemon.log");
    // Whoever cannot write there has more to worry about than this line.
    let file = File::options().create(true).append(true).mode(0o600).open(log);
    let _ = file.and_then(|mut file| writeln!(file, "data folder {what}: {why}"));
}
