//! Pull requests on GitHub, through the user's own `gh`. It has their account, so killerwhale never sees a token.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kw_app::ports::{Audience, GitError, NewPull, PullError, PullRequests};
use kw_core::backup::Readers;
use kw_core::environment::is_for_git;
use kw_core::forge::Forge;
use kw_core::path::CanonicalPath;
use kw_core::pull_request::{FIELDS, From, PullRequest, choose, choose_number, read_one};

use crate::run::{Invocation, Output, run};

const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const CREATE_TIMEOUT: Duration = Duration::from_secs(60);
/// How many with the name of the branch are looked at. Those of other forks are among them, so when there is none of our
/// own in a full list, a longer one is asked for.
const LISTED: [usize; 2] = [10, 100];
/// GitHub counts per hour. Asking on would only make it longer.
const REST: Duration = Duration::from_secs(5 * 60);
/// The user may install `gh`, or sign in with a variable, while the daemon runs.
const LOOK_AGAIN: Duration = Duration::from_secs(10 * 60);
/// So that `gh` asks nothing and prints nothing but its answer.
const QUIET: &[(&str, &str)] = &[
    ("GH_PROMPT_DISABLED", "1"),
    ("GH_NO_UPDATE_NOTIFIER", "1"),
    ("GH_SPINNER_DISABLED", "1"),
    ("GH_PAGER", "cat"),
    ("NO_COLOR", "1"),
    ("CLICOLOR_FORCE", "0"),
];

type Variables = Vec<(OsString, OsString)>;

struct Place {
    program: Option<PathBuf>,
    variables: Vec<(String, OsString)>,
    since: Instant,
}

pub struct GitHub {
    /// What a terminal of the user has in its environment. Takes long.
    variables: Box<dyn Fn() -> std::io::Result<Variables> + Send + Sync>,
    place: Mutex<Option<Place>>,
    /// Nothing is asked before this time.
    rests_until: Mutex<Option<Instant>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_program(path: &Path) -> bool {
    path.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// `gh` has no codes for most of these.
fn reason(message: &str) -> PullError {
    let text = message.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    match () {
        () if has(&["rate limit", "abuse detection", "http 429"]) => PullError::RateLimited,
        () if has(&["gh auth login", "http 401", "bad credentials", "not logged in"]) => PullError::SignedOut,
        () if has(&[
            "could not resolve to a repository",
            "http 404",
            "http 403",
            "resource not accessible",
            "saml",
        ]) =>
        {
            PullError::Denied
        }
        () if has(&["error connecting", "no such host", "timeout", "connection re", "network is", "tls handshake"]) => {
            PullError::Offline
        }
        () => PullError::Failed(message.lines().next().unwrap_or("gh failed").chars().take(300).collect()),
    }
}

impl GitHub {
    pub fn new(variables: impl Fn() -> std::io::Result<Variables> + Send + Sync + 'static) -> Self {
        Self { variables: Box::new(variables), place: Mutex::default(), rests_until: Mutex::default() }
    }

    fn look(&self) -> std::io::Result<Place> {
        let variables: Vec<(String, OsString)> = (self.variables)()?
            .into_iter()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value)))
            .filter(|(name, _)| !name.starts_with("GIT_") || is_for_git(name))
            .collect();
        let path = variables.iter().find(|(name, _)| name == "PATH").map(|(_, value)| value.clone());
        let program = std::env::split_paths(&path.unwrap_or_default())
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join("gh"))
            .find(|program| is_program(program));
        Ok(Place { program, variables, since: Instant::now() })
    }

    fn call(
        &self,
        dir: &Path,
        args: Vec<OsString>,
        input: Option<Vec<u8>>,
        limit: Duration,
    ) -> Result<Output, PullError> {
        if lock(&self.rests_until).is_some_and(|until| Instant::now() < until) {
            return Err(PullError::RateLimited);
        }
        let (program, variables) = {
            let mut place = lock(&self.place);
            let is_known = place.as_ref().is_some_and(|place| {
                place.program.as_ref().is_some_and(|program| is_program(program)) || place.since.elapsed() < LOOK_AGAIN
            });
            if !is_known {
                *place = Some(self.look().map_err(|e| PullError::Failed(e.to_string()))?);
            }
            let place = place.as_ref().ok_or(PullError::Missing)?;
            (place.program.clone().ok_or(PullError::Missing)?, place.variables.clone())
        };
        let env = QUIET.iter().map(|(name, value)| (*name, OsString::from(value))).collect();
        let call = Invocation { dir: Some(dir), args, env, input, writes: true };
        let output = run(program.as_os_str(), &variables, limit, call).map_err(|e| match e {
            GitError::TimedOut(_) => PullError::Offline,
            e => PullError::Failed(e.to_string()),
        })?;
        if output.success {
            return Ok(output);
        }
        let reason = reason(&output.stderr);
        if reason == PullError::RateLimited {
            *lock(&self.rests_until) = Some(Instant::now() + REST);
        }
        if reason == PullError::SignedOut {
            // They may have signed in with a variable since.
            *lock(&self.place) = None;
        }
        Err(reason)
    }
}

fn unreadable(error: impl std::fmt::Display) -> PullError {
    PullError::Failed(format!("the answer of gh is unreadable: {error}"))
}

fn repo(forge: &Forge) -> String {
    format!("--repo={}/{}/{}", forge.host, forge.owner, forge.repo)
}

fn arguments(args: &[&OsStr]) -> Vec<OsString> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

impl Audience for GitHub {
    fn readers(&self, address: &str) -> Readers {
        let Some(forge) = Forge::read(address).filter(Forge::is_github) else { return Readers::Unknown };
        let (host, path) = (format!("--hostname={}", forge.host), format!("repos/{}/{}", forge.owner, forge.repo));
        let args = ["api", "--method=GET", &host, &path, "--jq", ".visibility"];
        let answer = self.call(Path::new("/"), arguments(&args.map(OsStr::new)), None, LIST_TIMEOUT);
        match answer.map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned()).as_deref() {
            Ok("public") => Readers::Everybody,
            Ok("internal") => Readers::Company,
            Ok("private") => Readers::Invited,
            // Without `gh`, or without an account that may see it.
            _ => Readers::Unknown,
        }
    }
}

impl PullRequests for GitHub {
    fn of_branch(
        &self,
        forge: &Forge,
        from: &Forge,
        branch: &str,
        head: Option<&str>,
    ) -> Result<Option<PullRequest>, PullError> {
        let (repo, head_name) = (repo(forge), format!("--head={branch}"));
        let from = if from.is_same(forge) { From::Project } else { From::Fork { owner: &from.owner } };
        for most in LISTED {
            let limit = format!("--limit={most}");
            let args = ["pr", "list", &repo, &head_name, "--state=all", &limit, "--json", FIELDS];
            let output = self.call(Path::new("/"), arguments(&args.map(OsStr::new)), None, LIST_TIMEOUT)?;
            let chosen = choose(&output.stdout, from, head).map_err(unreadable)?;
            if chosen.pull.is_some() || chosen.count < most {
                return Ok(chosen.pull);
            }
        }
        // Many people call a branch `patch-1`. Only this way of asking takes the owner, but it tells less.
        let owner = if let From::Fork { owner } = from { owner } else { &forge.owner };
        let (host, path) =
            (format!("--hostname={}", forge.host), format!("repos/{}/{}/pulls", forge.owner, forge.repo));
        let own = format!("--raw-field=head={owner}:{branch}");
        let args = ["api", "--method=GET", &host, &path, &own, "--raw-field=state=all", "--raw-field=per_page=100"];
        let output = self.call(Path::new("/"), arguments(&args.map(OsStr::new)), None, LIST_TIMEOUT)?;
        let Some(number) = choose_number(&output.stdout, head).map_err(unreadable)? else { return Ok(None) };
        let args = ["pr", "view", &number.to_string(), &repo, "--json", FIELDS];
        let output = self.call(Path::new("/"), arguments(&args.map(OsStr::new)), None, LIST_TIMEOUT)?;
        read_one(&output.stdout).map(Some).map_err(unreadable)
    }

    /// Never tried again: a second try could make a second one.
    fn create(&self, worktree: &CanonicalPath, forge: &Forge, new: &NewPull) -> Result<String, PullError> {
        let is_own = new.from.is_same(forge);
        let head = if is_own { new.branch.clone() } else { format!("{}:{}", new.from.owner, new.branch) };
        let args =
            [repo(forge), format!("--head={head}"), format!("--base={}", new.base), format!("--title={}", new.title)];
        let mut all = arguments(&["pr", "create", "--body-file=-"].map(OsStr::new));
        all.extend(args.into_iter().map(OsString::from));
        all.extend(new.is_draft.then(|| "--draft".into()));
        let output = self.call(worktree.as_path(), all, Some(new.body.clone().into_bytes()), CREATE_TIMEOUT)?;
        let output = String::from_utf8_lossy(&output.stdout).into_owned();
        let url = output.lines().rev().map(str::trim).find(|line| line.starts_with("https://"));
        url.map(str::to_owned).ok_or_else(|| PullError::Failed("gh did not tell where the pull request is".into()))
    }
}
