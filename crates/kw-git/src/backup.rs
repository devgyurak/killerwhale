//! The branch with the encrypted settings in a repository of the user. It is written without a checkout, from a
//! repository of our own, so nothing in the projects of the user changes.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kw_app::ports::{BackupPlace, GitError, PlaceError, SealedVersion};
use kw_core::backup::BRANCH;

use crate::run::Invocation;
use crate::{SystemGit, text};

const FILE: &str = "settings.sealed";
/// In each of our repositories. Without it a folder is somebody else's, and nothing in there is touched.
const OURS: &str = "made-by-killerwhale";
/// Not about settings: a message can be read by everybody who sees the repository. CI of the usual kinds leaves it alone.
const MESSAGE: &str = "Back up the settings of killerwhale [skip ci]\n";
const README: &str = "# Settings of killerwhale\n\nThis branch belongs to [killerwhale](https://killerwhale.devgyurak.com). `settings.sealed` has the settings of its user, \
encrypted with a password that is not in here.\n\nTo bring them back: \"Restore\" on the screen with the settings, or `kw settings restore`.\n";
/// Neither a name nor an address of the user.
const AUTHOR: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "killerwhale"),
    ("GIT_AUTHOR_EMAIL", "backup@killerwhale.invalid"),
    ("GIT_COMMITTER_NAME", "killerwhale"),
    ("GIT_COMMITTER_EMAIL", "backup@killerwhale.invalid"),
];
/// What the user has set for their own repositories must not run or sign anything here.
const PLAIN: [&str; 12] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "push.gpgSign=false",
    "-c",
    "push.followTags=false",
    "-c",
    "push.recurseSubmodules=no",
    "-c",
    "fetch.recurseSubmodules=no",
    // Without this, a computer that loses its power has empty files instead of the newest commits.
    "-c",
    "core.fsync=all",
];
const LIMIT: Duration = Duration::from_secs(60);
/// Versions that are looked at, the newest ones.
const MOST: &str = "--max-count=100";
/// Settings are never this large, also when they are encrypted.
const LARGEST: usize = 4 << 20;
/// Of all versions together. Those that are older than what fits are left out.
const LARGEST_OF_ALL: usize = 64 << 20;

/// How a repository names its commits. Two that do it differently cannot talk to each other.
#[derive(Clone, Copy)]
enum Names {
    Sha1,
    Sha256,
}

impl Names {
    fn of(id: &str) -> Self {
        if id.len() == 64 { Self::Sha256 } else { Self::Sha1 }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
        }
    }
}

/// A link leads to a place that somebody else has chosen.
fn is_ours(folder: &Path) -> bool {
    let is_own = std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir());
    is_own && std::fs::symlink_metadata(folder.join(OURS)).is_ok_and(|meta| meta.is_file())
}

/// What git makes in a repository without a working tree, as far as it can be broken or in the way.
const PARTS: &[&str] = &[
    "HEAD",
    "config",
    "objects",
    "refs",
    "packed-refs",
    "info",
    "logs",
    "HEAD.lock",
    "config.lock",
    "packed-refs.lock",
];

/// Takes away what git makes there. Anything else is not from us.
fn empty(folder: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(|name| PARTS.contains(&name)) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Makes the folder ours, unless something else is in it.
fn claim(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    if is_ours(folder) {
        return Ok(());
    }
    let is_link = std::fs::symlink_metadata(folder)?.is_symlink();
    if is_link || std::fs::read_dir(folder)?.next().is_some() {
        let why = format!("{} is not from killerwhale, so it is left alone; move it away", folder.display());
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, why));
    }
    std::fs::File::create_new(folder.join(OURS))?.sync_all()?;
    std::fs::File::open(folder)?.sync_all()
}

/// Has the server refused because it names its commits in the other way?
fn is_other_name(message: &str) -> bool {
    message.contains("mismatched algorithms") || message.contains("does not support this repository's hash algorithm")
}

pub struct BackupRepository {
    git: SystemGit,
    /// With one repository for each way to name commits.
    folder: PathBuf,
    one_at_a_time: Mutex<()>,
    is_ended: Arc<AtomicBool>,
}

/// git has no codes for these.
fn reason(message: &str) -> PlaceError {
    let lower = message.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let line = || {
        let line = message.lines().find(|line| line.contains("fatal:") || line.contains("rejected"));
        let line = line.or_else(|| message.lines().next_back()).unwrap_or("git failed").trim();
        // An address can have a password that some configuration of the user has put there.
        let is_secret = |word: &str| word.split_once('@').is_some_and(|(before, _)| before.contains(':'));
        let words = line.split(' ').map(|word| if is_secret(word) { "\u{2026}" } else { word });
        words.collect::<Vec<_>>().join(" ").chars().take(300).collect::<String>()
    };
    match () {
        () if has(&["exists; cannot create", "directory file conflict", "refname conflict"]) => {
            let first = BRANCH.split('/').next().unwrap_or(BRANCH);
            PlaceError::Failed(format!("a branch called `{first}` or one inside of `{BRANCH}` is in the way there"))
        }
        // Only here are there such names. Whoever locked this one was ended before, because nobody else works here.
        () if has(&["unable to create"]) && has(&["refs/backups/"]) => PlaceError::Failed(line()),
        () if has(&[
            "fetch first",
            "non-fast-forward",
            "cannot lock ref",
            "stale info",
            "reference already exists",
        ]) =>
        {
            PlaceError::Faster
        }
        () if has(&[
            "could not resolve host",
            "connection refused",
            "connection timed out",
            "operation timed out",
            "connection reset",
            "network is unreachable",
            "no route to host",
            "failed to connect",
            "couldn't connect",
        ]) =>
        {
            PlaceError::Offline
        }
        () if has(&["repository not found", "does not appear to be a git repository", "does not exist", " 404"]) => {
            PlaceError::Missing
        }
        () if has(&[
            "permission",
            "authentication failed",
            "could not read username",
            "could not read password",
            "access denied",
            "not allowed",
            " 403",
            " 401",
            "protected branch",
            "hook declined",
            "read-only",
        ]) =>
        {
            PlaceError::Denied(line())
        }
        () => PlaceError::Failed(line()),
    }
}

fn failed(e: GitError) -> PlaceError {
    match e {
        GitError::Failed { message, .. } => reason(&message),
        GitError::TimedOut(_) => PlaceError::Offline,
        e => PlaceError::Failed(e.to_string()),
    }
}

/// The contents of blobs from `git cat-file --batch`, None for one that is missing.
fn blobs(mut output: &[u8]) -> Vec<Option<&[u8]>> {
    let mut all = Vec::new();
    while let Some(end) = output.iter().position(|byte| *byte == b'\n') {
        let (line, rest) = output.split_at(end);
        output = &rest[1..];
        let line = String::from_utf8_lossy(line);
        let size = line.rsplit(' ').next().and_then(|size| size.parse::<usize>().ok());
        all.push(size.filter(|_| line.contains(" blob ")).and_then(|size| {
            let blob = output.get(..size)?;
            output = output.get(size + 1..).unwrap_or_default();
            Some(blob)
        }));
    }
    all
}

impl BackupRepository {
    pub fn new(git: SystemGit, folder: PathBuf) -> Self {
        let is_ended = Arc::<AtomicBool>::default();
        let git = git.with_write_limit(LIMIT).until(is_ended.clone());
        Self { git, folder, one_at_a_time: Mutex::default(), is_ended }
    }

    /// Names the repository: git must not look for another one around it, and may not be allowed to find this one.
    fn read<'a>(folder: &'a Path, args: &[&str]) -> Invocation<'a> {
        Invocation::read(folder, &["--git-dir=."]).args(args)
    }

    fn write<'a>(folder: &'a Path, args: &[&str]) -> Invocation<'a> {
        let call = Invocation { writes: true, ..Self::read(folder, &PLAIN) };
        let call = AUTHOR.iter().fold(call, |call, (key, value)| call.env(key, value));
        // They would open a window, and nobody may be there.
        let call = call.env("GCM_INTERACTIVE", "never").env("GIT_ASKPASS", "").env("SSH_ASKPASS_REQUIRE", "never");
        call.args(args)
    }

    /// Makes the repository here, or makes it anew when it is broken: all that is in it can be fetched again.
    fn prepare(&self, names: Names) -> Result<PathBuf, PlaceError> {
        let unusable = |e: std::io::Error| PlaceError::Failed(e.to_string());
        let folder = self.folder.join(names.label());
        let is_usable = || match self.git.ok(Self::read(&folder, &["rev-parse", "--git-dir"])) {
            Ok(_) => Ok(true),
            Err(GitError::Failed { .. }) => Ok(false),
            Err(e) => Err(failed(e)),
        };
        let make = || {
            let call = Invocation::write(&folder, &["init", "--quiet", "--bare", "--template=", "."]);
            // What the user prefers for new repositories does not fit to those that there are.
            let call = call.env("GIT_DEFAULT_HASH", names.label()).env("GIT_DEFAULT_REF_FORMAT", "files");
            self.git.ok(call).map(drop).map_err(failed)
        };
        claim(&folder).map_err(unusable)?;
        if !is_usable()? {
            empty(&folder).map_err(unusable)?;
            make()?;
        }
        Ok(folder)
    }

    /// Tries it in one way to name commits, and in the other one when that is what the server uses.
    fn either<T>(&self, action: &impl Fn(&Path) -> Result<T, GitError>) -> Result<T, PlaceError> {
        match action(&self.prepare(Names::Sha1)?) {
            Err(GitError::Failed { message, .. }) if is_other_name(&message) => {
                action(&self.prepare(Names::Sha256)?).map_err(failed)
            }
            other => other.map_err(failed),
        }
    }

    /// The same, and once more with new repositories here when it fails in a way that damage to them could explain:
    /// git finds a broken commit only when it needs it.
    fn mended<T>(
        &self,
        is_odd: impl Fn(&T) -> bool,
        action: impl Fn(&Path) -> Result<T, GitError>,
    ) -> Result<T, PlaceError> {
        let found = self.either(&action);
        let is_done = match &found {
            Ok(found) => !is_odd(found),
            Err(why) => !matches!(why, PlaceError::Failed(_)),
        };
        let folders = [Names::Sha1, Names::Sha256].map(|names| self.folder.join(names.label()));
        let is_gone = |folder: &PathBuf| !folder.exists() || (is_ours(folder) && empty(folder).is_ok());
        // Without the first answer nobody would know why it does not work.
        if is_done || !folders.iter().all(is_gone) { found } else { self.either(&action) }
    }

    /// Where the branch of this repository is kept here.
    fn place(address: &str) -> String {
        let mut hasher = std::hash::DefaultHasher::new();
        address.hash(&mut hasher);
        format!("refs/backups/{:016x}", hasher.finish())
    }

    fn versions(&self, folder: &Path, place: &str) -> Result<Option<Vec<SealedVersion>>, GitError> {
        let call = Self::read(folder, &["log", "--first-parent", "--format=%H", MOST, "--end-of-options"]);
        let ids = text(&self.git.ok(call.arg(place))?);
        let names: String = ids.lines().map(|id| format!("{id}:{FILE}\n")).collect();
        let mut sizes = Self::read(folder, &["cat-file", "--batch-check"]);
        sizes.input = Some(names.into_bytes());
        let sizes = text(&self.git.ok(sizes)?);
        let mut left = LARGEST_OF_ALL;
        let mut is_fit = |line: &str| {
            let size = line.rsplit(' ').next().and_then(|size| size.parse::<usize>().ok());
            let size = size.filter(|size| line.contains(" blob ") && *size <= LARGEST);
            let rest = size.and_then(|size| left.checked_sub(size));
            left = rest.unwrap_or(left);
            rest.is_some()
        };
        let fit: Vec<_> = ids.lines().zip(sizes.lines()).filter(|(_, line)| is_fit(line)).collect();
        // Whatever is there was not written by us. That is None.
        let Some((newest, _)) = fit.first() else { return Ok(None) };
        let tip = ids.lines().next().unwrap_or(newest);
        let files = text(&self.git.ok(Self::read(folder, &["ls-tree", "-z", "--end-of-options", tip]))?);
        // With something of somebody else beside ours, the next backup would take it away.
        let is_file = |entry: &str| entry.starts_with("100644 blob ") || entry.starts_with("100755 blob ");
        let is_known = |entry: &str| matches!(entry.split_once('\t'), Some((_, FILE | "README.md"))) && is_file(entry);
        let has_others = files.split('\0').any(|entry| !entry.is_empty() && !is_known(entry));
        let foreign = (tip != *newest || has_others).then_some(tip);
        let mut contents = Self::read(folder, &["cat-file", "--batch"]);
        let wanted = fit.iter().filter_map(|(_, line)| line.split(' ').next());
        contents.input = Some(wanted.map(|id| format!("{id}\n")).collect::<String>().into_bytes());
        let contents = self.git.ok(contents)?;
        let all = fit.iter().zip(blobs(&contents)).filter_map(|((id, _), blob)| {
            let sealed = String::from_utf8_lossy(blob?).into_owned();
            Some(SealedVersion { id: (*id).to_owned(), sealed })
        });
        // Nothing is added to it, but what is below can still be restored.
        let foreign = foreign.map(|id| SealedVersion { id: id.to_owned(), sealed: String::new() });
        Ok(Some(foreign.into_iter().chain(all).collect()))
    }

    fn put(&self, call: Invocation<'_>, input: String) -> Result<String, GitError> {
        let call = Invocation { input: Some(input.into_bytes()), ..call };
        self.git.ok(call).map(|output| text(&output))
    }

    fn fetch_into(&self, folder: &Path, address: &str) -> Result<Option<Vec<SealedVersion>>, GitError> {
        let place = Self::place(address);
        // What is here only follows what is there.
        let wanted = format!("+refs/heads/{BRANCH}:{place}");
        let args = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--end-of-options", address, &wanted];
        match self.git.ok(Self::write(folder, &args)) {
            Ok(_) => self.versions(folder, &place),
            Err(GitError::Failed { message, .. }) if message.contains("couldn't find remote ref") => {
                Ok(Some(Vec::new()))
            }
            Err(e) => Err(e),
        }
    }

    fn add_from(&self, folder: &Path, address: &str, after: Option<&str>, sealed: &str) -> Result<(), GitError> {
        let blob = |text: &str| self.put(Self::write(folder, &["hash-object", "-w", "--stdin"]), text.to_owned());
        // Somebody may have written something of their own into it.
        let kept = match after {
            Some(after) => text(&self.git.ok(Self::read(folder, &["ls-tree", after, "--", "README.md"]))?),
            None => String::new(),
        };
        let kept = kept.split_once('\t').and_then(|(entry, _)| entry.rsplit(' ').next()).map(str::to_owned);
        let (readme, sealed) = (kept.map_or_else(|| blob(README), Ok)?, blob(sealed)?);
        let tree = format!("100644 blob {readme}\tREADME.md\n100644 blob {sealed}\t{FILE}\n");
        let tree = self.put(Self::write(folder, &["mktree"]), tree)?;
        let parent = after.map(|after| ["-p", after]);
        let commit = Self::write(folder, &["commit-tree", &tree]);
        let commit = commit.args(parent.as_ref().map_or(&[], |parent| parent.as_slice()));
        let commit = self.put(commit, MESSAGE.to_owned())?;
        // Without a plus sign: when somebody was faster, git refuses.
        let wanted = format!("{commit}:refs/heads/{BRANCH}");
        self.git.ok(Self::write(folder, &["push", "--quiet", "--end-of-options", address, &wanted])).map(drop)
    }
}

impl BackupPlace for BackupRepository {
    fn fetch(&self, address: &str) -> Result<Vec<SealedVersion>, PlaceError> {
        let _one = self.one_at_a_time.lock().unwrap_or_else(PoisonError::into_inner);
        // A file that is gone looks as if somebody else had written the commit.
        let is_odd = |found: &Option<Vec<SealedVersion>>| match found {
            Some(all) => all.first().is_some_and(|newest| newest.sealed.is_empty()),
            None => true,
        };
        self.mended(is_odd, |folder| self.fetch_into(folder, address))?.ok_or(PlaceError::Foreign)
    }

    fn add(&self, address: &str, after: Option<&str>, sealed: &str) -> Result<(), PlaceError> {
        let _one = self.one_at_a_time.lock().unwrap_or_else(PoisonError::into_inner);
        match after {
            // The one before is only in the repository that it was fetched into.
            Some(id) => self.add_from(&self.prepare(Names::of(id))?, address, after, sealed).map_err(failed),
            None => self.mended(|()| false, |folder| self.add_from(folder, address, None, sealed)),
        }
    }

    fn end(&self) {
        self.is_ended.store(true, Ordering::Relaxed);
    }
}
