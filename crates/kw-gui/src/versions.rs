//! New versions of Seiren, and a daemon that is still an old one.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Context, Div, Global, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Window, div,
};
use kw_app::api::Reply;
use kw_core::agent::Agent;
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, SessionId};
use kw_core::project::Millis;
use kw_core::release::{LONGEST_LIMIT, Source, Versions, is_after, limited_in_body, newest, read};
use kw_core::session::Session;

use crate::dialogs::{Modal, NOTICED};
use crate::link::off_thread;
use crate::shell::Shell;
use crate::store::{Connection, Store, now};
use crate::theme::{self, Palette, dp};
use crate::web;

/// This one, and that of the `sr` beside it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const RELEASES: &str = "https://api.github.com/repos/devgyurak/seiren/releases";
const PAGE: &str = "?per_page=30";
/// Enough pages that a stable release behind many prereleases is still found, without following a loop forever.
const MOST_PAGES: usize = 20;
const LARGEST: usize = 4 * 1024 * 1024;
/// How often somebody looks whether it is time to ask. A computer that slept does not have to catch up.
pub(crate) const LOOK: Duration = Duration::from_secs(60 * 60);
/// Without a network it is tried again after an hour, and then less and less often.
const LONGEST_PAUSE: Duration = Duration::from_secs(24 * 60 * 60);
/// Until the daemon has told what the user has chosen.
const UNTIL_CONNECTED: Duration = Duration::from_secs(60);
/// How long a check asked by hand waits for the stored look before it says the daemon did not answer.
const WAIT_FOR_LOOK: Duration = Duration::from_secs(10);
/// A check asked by hand within this time reuses the last answer instead of spending the shared quota again.
const SAME_ANSWER: Millis = 60_000;

/// What a restart would end: the terminals in which something runs, and the agent in each.
pub(crate) type Ends = Vec<(SessionId, Option<AgentId>)>;

/// What asking GitHub came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    List(Vec<u8>),
    /// Releases read before a later page failed or the page limit; not a complete list.
    Partial {
        bytes: Vec<u8>,
        until: Option<Millis>,
    },
    Limited {
        until: Millis,
    },
    Failed,
}

/// What asking GitHub now came to, for the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    Asking,
    Found(String),
    Newest,
    Unavailable,
    Daemon,
    Limited { until: Millis },
}

type Ask = dyn Fn() -> Answer + Send + Sync;

/// Asks for the list of releases. Blocks. Without one of these, as in tests, nobody is asked.
#[derive(Clone)]
pub struct Releases(pub Arc<Ask>);

impl Global for Releases {}

pub fn from_github() -> Releases {
    Releases(Arc::new(fetch_releases))
}

fn fetch_releases() -> Answer {
    fetch_releases_from(|address| web::fetch_response(address, LARGEST))
}

fn fetch_releases_from(mut fetch: impl FnMut(&str) -> Option<web::Fetched>) -> Answer {
    let mut pages = Vec::new();
    let mut address = format!("{RELEASES}{PAGE}");
    let mut incomplete = false;
    let mut until = None;
    for page in 0..MOST_PAGES {
        let Some(response) = fetch(&address) else {
            incomplete = true;
            break;
        };
        if response.status != 200 {
            until = rate_limit_until(&response, now());
            incomplete = true;
            break;
        }
        let is_array =
            response.body.trim_ascii().strip_prefix(b"[").and_then(|inner| inner.strip_suffix(b"]")).is_some();
        if !is_array {
            incomplete = true;
            break;
        }
        let next = next_page(&response);
        pages.push(response);
        match next {
            NextPage::Url(url) if page + 1 < MOST_PAGES => address = url,
            NextPage::Url(_) | NextPage::Refused => {
                incomplete = true;
                break;
            }
            NextPage::None => break,
        }
    }
    assemble_releases(&pages, incomplete, until)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NextPage {
    None,
    Url(String),
    Refused,
}

fn next_page(response: &web::Fetched) -> NextPage {
    let Some(links) = response.header("link") else { return NextPage::None };
    let Some(url) = links.split(',').find_map(|part| {
        let (url, rest) = part.trim().strip_prefix('<')?.split_once('>')?;
        rest.contains("rel=\"next\"").then_some(url)
    }) else {
        return NextPage::None;
    };
    if url.starts_with("https://api.github.com/") && url.contains("/releases?") {
        NextPage::Url(url.to_owned())
    } else {
        NextPage::Refused
    }
}

fn join_releases(pages: &[web::Fetched]) -> Option<Vec<u8>> {
    let mut inner = Vec::new();
    for page in pages {
        let body = page.body.trim_ascii();
        let items = body.strip_prefix(b"[")?.strip_suffix(b"]")?;
        if !items.trim_ascii().is_empty() {
            if !inner.is_empty() {
                inner.push(b',');
            }
            inner.extend_from_slice(items);
        }
    }
    let mut all = vec![b'['];
    all.extend(inner);
    all.push(b']');
    Some(all)
}

fn assemble_releases(pages: &[web::Fetched], incomplete: bool, until: Option<Millis>) -> Answer {
    if pages.is_empty() {
        return match until {
            Some(until) => Answer::Limited { until },
            None => Answer::Failed,
        };
    }
    let Some(bytes) = join_releases(pages) else { return Answer::Failed };
    if incomplete { Answer::Partial { bytes, until } } else { Answer::List(bytes) }
}

fn rate_limit_until(response: &web::Fetched, now: Millis) -> Option<Millis> {
    let seconds = |name: &str| response.header(name).and_then(|value| value.trim().parse::<u64>().ok());
    let after = |seconds: u64| now.saturating_add(seconds.saturating_mul(1000));
    let reset = seconds("x-ratelimit-reset").map(|seconds| seconds.saturating_mul(1000));
    let retry = seconds("retry-after").map(after);
    let exhausted = response.header("x-ratelimit-remaining").is_some_and(|value| value.trim() == "0");
    let is_limit = match response.status {
        429 => true,
        403 => exhausted || retry.is_some() || limited_in_body(&response.body),
        _ => false,
    };
    if !is_limit {
        return None;
    }
    // A reset is only a deadline while the primary quota is spent. A Retry-After always counts, and the later of both is
    // the one that lasts.
    let mut deadline = if exhausted { reset.unwrap_or(0) } else { 0 };
    if let Some(retry) = retry {
        deadline = deadline.max(retry);
    }
    if deadline <= now {
        // GitHub asks for at least a minute when it names no future reset or Retry-After.
        deadline = after(60);
    }
    Some(deadline.min(now.saturating_add(LONGEST_LIMIT)))
}

/// What to show for the last check asked by hand. None after a newer automatic answer, or once a limit has passed.
pub fn check_shown<'a>(
    check: Option<&'a (Millis, Check)>,
    versions: &Versions,
    now: Millis,
    is_asking: bool,
) -> Option<&'a Check> {
    let (at, check) = check?;
    if matches!(check, Check::Asking) && is_asking {
        return Some(check);
    }
    if *at != versions.tried_at {
        return None;
    }
    match check {
        Check::Limited { until } if *until <= now => None,
        _ => Some(check),
    }
}

/// Where the deadline of GitHub is kept apart from the stored look, so a daemon of an older version does not lose it.
const LIMIT_FILE: &str = "release-limit";

pub fn read_limit(home: &Path) -> Option<Millis> {
    let text = std::fs::read_to_string(home.join(LIMIT_FILE)).ok()?;
    let until = text.trim().parse::<Millis>().ok()?;
    (until > 0).then_some(until)
}

pub fn write_limit(home: &Path, until: Millis) {
    let path = home.join(LIMIT_FILE);
    if until == 0 {
        let _ = std::fs::remove_file(path);
    } else {
        let _ = std::fs::write(path, format!("{until}\n"));
    }
}

/// A deadline that is still in the future and close enough to be from GitHub, not from a clock that was far ahead.
pub fn plausible_limit(until: Millis, now: Millis) -> Option<Millis> {
    let wait = until.saturating_sub(now);
    (wait > 0 && wait <= LONGEST_LIMIT + 60_000).then_some(until)
}

/// The last answer of this build, when it is recent enough to answer another check by hand without asking again.
fn cached_check(versions: &Versions, at: Millis) -> Option<Check> {
    if versions.tried_at == 0
        || !versions.last_was_answer
        || versions.tried_at > versions.asked_at
        || versions.tried_at > at
        || at - versions.tried_at >= SAME_ANSWER
        || versions.checked_by.as_deref() != Some(VERSION)
    {
        return None;
    }
    Some(
        versions
            .newest
            .as_ref()
            .filter(|version| is_after(version, VERSION))
            .cloned()
            .map_or(Check::Newest, Check::Found),
    )
}

/// What a check says, for the window.
pub fn check_text(check: &Check, now: Millis) -> String {
    match check {
        Check::Asking => t!("Asking GitHub\u{2026}").to_owned(),
        Check::Found(version) => t!("Version {version} is out", version = version).to_owned(),
        Check::Newest => t!("This is the newest version of Seiren.").to_owned(),
        Check::Unavailable => t!("GitHub did not answer.").to_owned(),
        Check::Daemon => t!("The daemon does not answer").to_owned(),
        Check::Limited { until } => t!(
            "GitHub has reached its limit of requests. Try again in {left}.",
            left = crate::sidebar::left(*until, now)
        )
        .to_owned(),
    }
}

/// When GitHub was asked last.
pub fn asked_text(asked: Millis, now: Millis) -> String {
    if asked == 0 {
        return t!("Never asked yet").to_owned();
    }
    let time = crate::sidebar::ago(asked, now);
    if time == t!("now") { t!("Asked just now").to_owned() } else { t!("Asked {time} ago", time = time).to_owned() }
}

/// What brings new versions to this computer. Without one, as in tests, nobody knows.
#[derive(Clone, Copy)]
pub struct Installed(pub Option<Source>);

impl Global for Installed {}

/// Which package manager brings the next version of this program. None for one that was unpacked or built by hand, and
/// for a package without our repository. `root` is `/`.
pub fn source(program: &Path, root: &Path) -> Option<Source> {
    let has = |path: &str| root.join(path).exists();
    if program.starts_with(root.join("Applications/Seiren.app")) {
        let is_from_brew = has("opt/homebrew/Caskroom/seiren") || has("usr/local/Caskroom/seiren");
        return is_from_brew.then_some(Source::Homebrew);
    }
    if program.parent()? != root.join("usr/bin") {
        return None;
    }
    let repositories = [
        ("etc/apt/sources.list.d/seiren.sources", Source::Apt),
        ("etc/zypp/repos.d/seiren.repo", Source::Zypper),
        ("etc/yum.repos.d/seiren.repo", Source::Dnf),
        // Whoever has installed it before 0.2.0 still has the list under the old name, and it brings the same packages.
        ("etc/apt/sources.list.d/killerwhale.sources", Source::Apt),
        ("etc/zypp/repos.d/killerwhale.repo", Source::Zypper),
        ("etc/yum.repos.d/killerwhale.repo", Source::Dnf),
    ];
    let known = repositories.into_iter().find(|(path, _)| has(path)).map(|(_, source)| source);
    known.or_else(|| {
        // Without such a folder there is no pacman.
        let packages = std::fs::read_dir(root.join("var/lib/pacman/local")).ok()?;
        let is_ours = |name: std::ffi::OsString| name.to_string_lossy().starts_with("seiren-bin-");
        packages.flatten().any(|package| is_ours(package.file_name())).then_some(Source::Aur)
    })
}

/// Whether our package is in the AUR. Until then somebody else could have put one there under its name.
const IN_THE_AUR: bool = false;

/// The notice, and what is told when the pointer is on it.
fn told(version: &str, source: Option<Source>) -> (String, String) {
    match source.filter(|source| IN_THE_AUR || *source != Source::Aur) {
        Some(source) => {
            (source.told(version), t!("{source}. A click opens the page of the release", source = source.command()))
        }
        None => (t!("Version {version} is out", version = version), t!("Open the page of the release").to_owned()),
    }
}

pub(crate) fn installed() -> Installed {
    Installed(std::env::current_exe().ok().and_then(|own| source(&own, Path::new("/"))))
}

pub(crate) fn page(version: &str) -> String {
    format!("https://github.com/devgyurak/seiren/releases/tag/v{version}")
}

impl Store {
    /// Asks when it is time: a few hours after the last answer at a start, then once a day while it runs, as long as the
    /// user wants to hear about new versions. Without an answer it is tried again after an hour, and less and less often.
    pub(crate) fn follow_versions(&self, cx: &mut Context<Self>) {
        let Some(releases) = cx.try_global::<Releases>().cloned() else { return };
        cx.spawn(async move |store, cx| {
            loop {
                let at = now();
                let clock = cx.background_executor().now();
                let looked = store.update(cx, |store, _| {
                    let versions = &store.ui.versions;
                    let live = store.connection == Connection::Live;
                    let ready = live && store.may_ask() && versions.is_allowed(at);
                    let start_due = versions.is_due_at_start(at);
                    let daily_due = versions.is_due(at);
                    let has_answer = versions.tried_at <= versions.asked_at;
                    let retry_left = store.version_retry_at.map(|retry| retry.saturating_duration_since(clock));
                    let mut ask = false;
                    let mut wait_override = None;
                    if ready && !store.version_asking {
                        if store.version_retrying {
                            store.version_start = false;
                            if retry_left.is_none_or(|left| left.is_zero()) {
                                ask = true;
                            } else if let Some(left) = retry_left {
                                wait_override = Some(left.min(LOOK).max(Duration::from_millis(1)));
                            }
                        } else if store.version_start {
                            if start_due {
                                ask = true;
                                store.version_start = false;
                            } else if has_answer {
                                store.version_start = false;
                            }
                        } else if daily_due {
                            ask = true;
                        }
                    }
                    if live && store.may_ask() && !versions.is_allowed(at) && !store.version_asking {
                        let limit_left = Duration::from_millis(versions.limited_until.saturating_sub(at))
                            .min(LOOK)
                            .max(Duration::from_millis(1));
                        if store.version_retrying
                            || (store.version_start && start_due)
                            || (!store.version_start && daily_due)
                        {
                            wait_override = Some(limit_left);
                        }
                    }
                    if ask {
                        store.version_asking = true;
                    }
                    (live, ask, wait_override)
                });
                // An error means that the application ends.
                let Ok((live, ask, wait_override)) = looked else { return };
                let mut wait = wait_override.unwrap_or(if live { LOOK } else { UNTIL_CONNECTED });
                if ask {
                    let releases = releases.clone();
                    let answer = off_thread(move || (releases.0)()).recv().await.ok().unwrap_or(Answer::Failed);
                    let answered = store.update(cx, |store, cx| {
                        let answered = store.took_version_answer(answer, true, cx);
                        (answered, store.version_retry_at)
                    });
                    let Ok((answered, retry_at)) = answered else { return };
                    if !answered {
                        let now_clock = cx.background_executor().now();
                        let left = retry_at.map_or(LOOK, |retry| retry.saturating_duration_since(now_clock));
                        wait = left.min(LONGEST_PAUSE).max(Duration::from_millis(1));
                    }
                }
                cx.background_executor().timer(wait).await;
            }
        })
        .detach();
    }

    /// What the settings show about the last check that the user asked for.
    pub fn version_check_at(&self, now: Millis) -> Option<&Check> {
        check_shown(self.version_check.as_ref(), &self.ui.versions, now, self.version_asking || self.version_pending)
    }

    /// Asks GitHub now, whatever the setting says, and shows what came of it. A request that is already underway
    /// answers this one, too, instead of a second one.
    pub(crate) fn check_versions_now(&mut self, releases: Option<Releases>, cx: &mut Context<Self>) {
        if !self.is_ready() {
            let stamp = self.ui.versions.tried_at;
            self.version_check = Some((stamp, Check::Asking));
            self.version_pending = true;
            self.version_wait = self.version_wait.wrapping_add(1);
            let wait = self.version_wait;
            cx.spawn(async move |store, cx| {
                cx.background_executor().timer(WAIT_FOR_LOOK).await;
                let _ = store.update(cx, |store, cx| {
                    if store.version_pending && store.version_wait == wait {
                        store.version_pending = false;
                        let stamp = store.ui.versions.tried_at;
                        store.version_check = Some((stamp, Check::Daemon));
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }
        let at = now();
        if self.version_asking {
            self.version_manual = true;
            let stamp = self.ui.versions.tried_at;
            self.version_check = Some((stamp, Check::Asking));
            cx.notify();
            return;
        }
        let versions = self.ui.versions.clone();
        if !versions.is_allowed(at) {
            let until = versions.limited_until;
            self.version_check = Some((versions.tried_at, Check::Limited { until }));
            self.refresh_at_limit(until, cx);
            cx.notify();
            return;
        }
        if let Some(outcome) = cached_check(&versions, at) {
            self.version_check = Some((versions.tried_at, outcome));
            cx.notify();
            return;
        }
        let Some(releases) = releases else {
            self.version_check = Some((versions.tried_at, Check::Unavailable));
            cx.notify();
            return;
        };
        self.version_asking = true;
        self.version_manual = true;
        self.version_check = Some((versions.tried_at, Check::Asking));
        let answer = off_thread(move || (releases.0)());
        cx.spawn(async move |store, cx| {
            let answer = answer.recv().await.ok().unwrap_or(Answer::Failed);
            let _ = store.update(cx, |store, cx| {
                store.took_version_answer(answer, false, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// One answer of GitHub, used by the automatic question and by the one asked by hand. Returns whether there is an
    /// answer that ends the automatic questions for now.
    fn took_version_answer(&mut self, answer: Answer, is_automatic: bool, cx: &mut Context<Self>) -> bool {
        let at = now();
        let saved_limit =
            self.home().and_then(|home| read_limit(&home)).and_then(|saved| plausible_limit(saved, at)).unwrap_or(0);
        let own_is_prerelease = VERSION.contains('-');
        let stored_ok = |version: &String| own_is_prerelease || !version.contains('-');
        let had_answer = self.ui.versions.tried_at <= self.ui.versions.asked_at;
        let question_due = self.ui.versions.is_due(at) || (self.version_start && self.ui.versions.is_due_at_start(at));
        let mut refresh = None;
        let (answered, outcome) = match answer {
            Answer::List(bytes) => match read(&bytes) {
                Some(released) => {
                    let newest = newest(VERSION, &released);
                    self.ui.versions.asked_at = at;
                    self.ui.versions.tried_at = at;
                    self.ui.versions.newest = newest.clone();
                    self.ui.versions.limited_until = 0;
                    self.ui.versions.last_was_answer = true;
                    let check = newest.map_or(Check::Newest, Check::Found);
                    (true, check)
                }
                None => {
                    self.ui.versions.tried_at = at;
                    self.ui.versions.last_was_answer = false;
                    (false, Check::Unavailable)
                }
            },
            Answer::Partial { bytes, until } => {
                self.ui.versions.tried_at = at;
                self.ui.versions.last_was_answer = false;
                let until = until.map(|until| until.max(saved_limit));
                if let Some(until) = until {
                    self.ui.versions.limited_until = until;
                    refresh = Some(until);
                }
                let stored = self.ui.versions.newest.as_ref().filter(|version| stored_ok(version)).cloned();
                let found = read(&bytes).and_then(|released| newest(VERSION, &released));
                if let Some(version) = &found
                    && stored.as_ref().is_none_or(|old| is_after(version, old))
                {
                    self.ui.versions.newest = Some(version.clone());
                }
                let reported = found.map(|version| match &stored {
                    Some(old) if is_after(old, &version) => old.clone(),
                    _ => version,
                });
                let outcome = match (reported, until) {
                    (Some(version), _) => Check::Found(version),
                    (None, Some(until)) => Check::Limited { until },
                    (None, None) => Check::Unavailable,
                };
                (false, outcome)
            }
            Answer::Limited { until } => {
                let until = until.max(saved_limit);
                self.ui.versions.tried_at = at;
                self.ui.versions.limited_until = until;
                self.ui.versions.last_was_answer = false;
                refresh = Some(until);
                (false, Check::Limited { until })
            }
            Answer::Failed => {
                self.ui.versions.tried_at = at;
                self.ui.versions.last_was_answer = false;
                (false, Check::Unavailable)
            }
        };
        self.ui.versions.checked_by = Some(VERSION.to_owned());
        self.save(cx);
        if let Some(home) = self.home() {
            if answered {
                write_limit(&home, 0);
            } else {
                let saved = read_limit(&home).and_then(|saved| plausible_limit(saved, now())).unwrap_or(0);
                let until = self.ui.versions.limited_until.max(saved);
                self.ui.versions.limited_until = until;
                if until > 0 {
                    write_limit(&home, until);
                }
            }
        }
        if let Some(until) = refresh {
            self.refresh_at_limit(until, cx);
        }
        self.version_asking = false;
        if answered {
            self.version_retrying = false;
            self.version_pause = LOOK;
            self.version_retry_at = None;
        } else if is_automatic {
            if self.version_retrying {
                self.version_pause = (self.version_pause * 2).min(LONGEST_PAUSE);
            } else {
                self.version_retrying = true;
                self.version_pause = LOOK;
            }
            self.version_retry_at = Some(cx.background_executor().now() + self.version_pause);
        } else if !self.version_retrying && question_due {
            self.version_retrying = true;
            self.version_pause = LOOK;
            self.version_retry_at = Some(cx.background_executor().now() + self.version_pause);
        }
        if !is_automatic && (answered || self.version_retrying || had_answer) {
            self.version_start = false;
        }
        if std::mem::take(&mut self.version_manual) {
            self.version_check = Some((at, outcome));
        } else {
            self.version_check = None;
        }
        cx.notify();
        answered
    }

    /// Tells the window again when a limit of GitHub has passed, so the countdown does not stay on the screen.
    fn refresh_at_limit(&mut self, until: Millis, cx: &mut Context<Self>) {
        self.version_refresh = Some(cx.spawn(async move |store, cx| {
            loop {
                let left = until.saturating_sub(now());
                let wait = Duration::from_millis(left.clamp(1, 60_000));
                cx.background_executor().timer(wait).await;
                let keep = store.update(cx, |store, cx| {
                    let same = store.ui.versions.limited_until == until;
                    if same {
                        cx.notify();
                    }
                    same && now() < until
                });
                if !keep.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    /// Does the user want to hear about new versions? Not known from a file that cannot be read, or from an old daemon,
    /// which does not know the setting and forgets when somebody was asked.
    fn may_ask(&self) -> bool {
        let settings = &self.state.settings;
        let is_known = self.connection == Connection::Live && settings.is_readable && settings.problems.is_empty();
        is_known && self.settings.window.new_versions && self.other_daemon().is_none()
    }

    /// The version of the daemon, when it is not that of this window. It goes on after an update, because it has the
    /// terminals.
    pub fn other_daemon(&self) -> Option<String> {
        let version = self.backend().daemon_version().filter(|_| self.connection == Connection::Live)?;
        (version != VERSION).then_some(version)
    }

    /// Terminals in which a program runs, and their agents.
    fn running(&self) -> impl Iterator<Item = (&Session, Option<&Agent>)> {
        let agent = |session: &Session| {
            self.state.agents.iter().find(|agent| agent.session.as_ref() == Some(&session.id) && agent.is_alive())
        };
        self.state.sessions.iter().filter(|session| session.is_running()).map(move |session| (session, agent(session)))
    }

    /// None when the daemon does not answer.
    fn ends(&self) -> Option<Ends> {
        let ids =
            |(session, agent): (&Session, Option<&Agent>)| (session.id.clone(), agent.map(|agent| agent.id.clone()));
        (self.connection == Connection::Live).then(|| self.running().map(ids).collect())
    }

    fn named(&self) -> Vec<String> {
        let name = |(session, agent): (&Session, Option<&Agent>)| {
            let title = crate::panes::title(session);
            agent.map_or(title, |agent| format!("{} ({})", self.label(agent), agent.kind.label()))
        };
        self.running().map(name).collect()
    }
}

/// Terminals the question names.
const MOST_NAMED: usize = 8;

impl Shell {
    /// In the status bar, until the user has it or does not want to hear about it.
    pub(crate) fn new_version(&self, cx: &Context<Self>) -> Option<Div> {
        let store = self.store.read(cx);
        let version = store.ui.versions.news(VERSION).filter(|_| store.settings.window.new_versions)?.to_owned();
        let palette = Palette::get(cx);
        let (address, dismissed) = (page(&version), version.clone());
        let source = cx.try_global::<Installed>().and_then(|installed| installed.0);
        let tip = |text: SharedString| {
            move |window: &mut Window, cx: &mut gpui::App| {
                gpui_component::tooltip::Tooltip::new(text.clone()).build(window, cx)
            }
        };
        let (text, hint) = told(&version, source);
        let open = div().id("new-version").cursor_pointer().hover(|style| style.text_color(palette.text));
        let open = open.tooltip(tip(hint.into())).child(text);
        let close = div().id("new-version-dismiss").cursor_pointer().hover(|style| style.text_color(palette.text));
        let close = close.tooltip(tip(t!("Do not tell about this version again").into())).child("\u{2715}");
        let close = close.on_click(cx.listener(move |shell, _, _, cx| {
            shell.store.update(cx, |store, cx| {
                store.ui.versions.dismissed = Some(dismissed.clone());
                store.save(cx);
            });
        }));
        let item = div().flex().flex_none().items_center().gap(dp(6.0));
        Some(item.child(open.on_click(move |_, _, cx| cx.open_url(&address))).child(close))
    }

    /// Asks GitHub now, whatever the setting says, and shows what came of it.
    pub(crate) fn check_versions_now(&self, cx: &mut Context<Self>) {
        let releases = cx.try_global::<Releases>().cloned();
        self.store.update(cx, |store, cx| store.check_versions_now(releases, cx));
        cx.notify();
    }

    pub(crate) fn daemon_question(&self, cx: &Context<Self>) -> Option<Div> {
        let store = self.store.read(cx);
        let version = store.other_daemon().filter(|version| store.put_off.as_ref() != Some(version))?;
        if is_after(&version, VERSION) {
            // Another start of this daemon would change nothing.
            let text = t!(
                "The daemon with your terminals is version {version}, and this window is still {window}. Quit Seiren and open it again to have the new one. Your terminals go on.",
                version = version,
                window = VERSION
            );
            let later = Self::answer("daemon-later", t!("Later"), cx, move |shell, _, cx| {
                shell.store.update(cx, |store, _| store.put_off = Some(version.clone()));
            });
            return Some(Self::strip(NodeState::Unknown, text.into(), cx).child(later));
        }
        let text = if version.is_empty() {
            t!(
                "The daemon with your terminals is from another version, and this window is {window}. What is new may not work before the daemon starts again.",
                window = VERSION
            )
        } else {
            t!(
                "The daemon with your terminals is still version {version}, and this window is {window}. What is new may not work before the daemon starts again.",
                version = version,
                window = VERSION
            )
        };
        let later = Self::answer("daemon-later", t!("Later"), cx, move |shell, _, cx| {
            shell.store.update(cx, |store, _| store.put_off = Some(version.clone()));
        });
        let restart = Self::answer("daemon-restart", t!("Restart it\u{2026}"), cx, |shell, window, cx| {
            let seen = shell.store.read(cx).ends();
            shell.ask_plain(Modal::Renew { seen, is_busy: false, error: None }, window, cx);
        });
        Some(Self::strip(NodeState::Unknown, text.into(), cx).child(later).child(restart))
    }

    pub(crate) fn renew_sheet(&self, is_busy: bool, error: Option<&str>, cx: &Context<Self>) -> gpui::AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let running = store.named();
        let text = match (store.connection == Connection::Live, running.len()) {
            (false, _) => {
                t!(
                    "The daemon does not answer, so nobody can tell what runs in its terminals. Whatever does would end."
                )
            }
            (true, 0) => t!("Nothing runs in its terminals now."),
            (true, _) => {
                t!(
                    "This ends what runs in these terminals. They come back with their old output and a new shell, and agents that can go on with their conversation do. Anything else that runs there is lost."
                )
            }
        };
        let more = running.len().saturating_sub(MOST_NAMED);
        let names = running.into_iter().take(MOST_NAMED).map(|name| div().truncate().child(name));
        let names = div().flex().flex_col().gap(dp(2.0)).text_size(theme::SMALL).children(names);
        let names = names.children((more > 0).then(|| t!("and {count} more", count = more)));
        let accept = if is_busy { t!("Starting\u{2026}") } else { t!("Restart the daemon") };
        let hint = div().flex_1().min_w_0().text_size(theme::SMALL).text_color(palette.faint);
        let hint = hint.child(t!("Tab, then Enter"));
        let cancel = self.button("cancel", t!("Cancel"), false, cx);
        let accept = self.button("accept", accept, self.is_chosen && !is_busy, cx);
        let buttons = div().flex().flex_wrap().justify_end().items_center().gap(dp(8.0)).pt(dp(6.0)).child(hint);
        let buttons = buttons
            .child(cancel.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))))
            .child(accept.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))));
        Self::sheet(t!("Restart the daemon?"))
            .child(div().text_color(palette.dim).child(text))
            .child(names)
            .children(Self::problem(error, palette))
            .child(buttons)
            .into_any_element()
    }

    /// Whoever has agreed to end some terminals has not agreed to end others.
    pub(crate) fn follow_ends(&mut self, cx: &Context<Self>) {
        let ends = self.store.read(cx).ends();
        if let Some(Modal::Renew { seen, is_busy: false, .. }) = &mut self.modal
            && *seen != ends
        {
            *seen = ends;
            self.is_chosen = false;
            self.asked_at = cx.background_executor().now();
        }
    }

    /// The user has read what ends.
    pub(crate) fn renew_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_noticed = cx.background_executor().now().saturating_duration_since(self.asked_at) >= NOTICED;
        let Some(Modal::Renew { seen, is_busy, error }) = &mut self.modal else { return };
        if *is_busy || !is_noticed {
            return;
        }
        (*is_busy, *error) = (true, None);
        // With nothing to end the daemon looks again itself, and refuses when something has begun.
        let ends_all = seen.as_ref().is_none_or(|seen| !seen.is_empty());
        self.store.update(cx, |store, _| store.save_now());
        self.run_modal_with(
            move |backend| backend.restart_daemon(ends_all).map(|()| Reply::Done),
            window,
            cx,
            |_, _, _, _, _| {},
        );
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::by_hand(None, "Version 0.2.0 is out", "Open the page of the release")]
    #[case::brew(
        Some(Source::Homebrew),
        "Version 0.2.0 is out. Update with brew",
        "brew upgrade --cask seiren. A click opens the page of the release"
    )]
    #[case::arch_without_our_package_in_the_aur(
        Some(Source::Aur),
        "Version 0.2.0 is out",
        "Open the page of the release"
    )]
    fn given_new_version_when_telling_about_it_then_only_a_place_where_we_publish_is_named(
        #[case] source: Option<Source>,
        #[case] text: &str,
        #[case] hint: &str,
    ) {
        // Given
        let version = "0.2.0";

        // When
        let told = told(version, source);

        // Then
        assert_eq!(told, (text.to_owned(), hint.to_owned()));
    }

    fn response(status: u16, headers: &[(&str, &str)]) -> web::Fetched {
        web::Fetched {
            status,
            headers: headers.iter().map(|(name, value)| ((*name).into(), (*value).into())).collect(),
            body: Vec::new(),
        }
    }

    #[test]
    fn given_rate_limit_answer_when_reading_then_reset_time_is_used() {
        // Given
        let response = response(403, &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "2")]);

        // When
        let until = rate_limit_until(&response, 1_000);

        // Then
        assert_eq!(until, Some(2_000));
    }

    #[rstest]
    #[case::retry_after_is_against_a_far_reset(
        &[("retry-after", "60"), ("x-ratelimit-remaining", "10"), ("x-ratelimit-reset", "3000")],
        61_000,
    )]
    #[case::the_later_of_retry_after_and_an_exhausted_reset(
        &[("retry-after", "10"), ("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "3000")],
        3_000_000,
    )]
    #[case::a_reset_while_requests_remain_is_not_a_deadline(
        &[("x-ratelimit-remaining", "10"), ("x-ratelimit-reset", "3000")],
        61_000,
    )]
    #[case::a_secondary_limit_without_headers_waits_at_least_a_minute(&[], 61_000)]
    #[case::a_reset_in_the_past_waits_at_least_a_minute(
        &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "0")],
        61_000,
    )]
    #[case::a_huge_retry_after_is_capped(&[("retry-after", "9999999")], 3_601_000)]
    fn given_limit_headers_when_reading_then_the_right_deadline_counts(
        #[case] headers: &[(&str, &str)],
        #[case] expected: Millis,
    ) {
        // Given
        let answer = response(429, headers);

        // When
        let until = rate_limit_until(&answer, 1_000);

        // Then
        assert_eq!(until, Some(expected));
    }

    #[test]
    fn given_a_manual_answer_when_a_newer_automatic_one_arrives_then_it_is_not_shown() {
        // Given
        let mut versions = Versions { tried_at: 10, ..Versions::default() };
        let check = Some((10, Check::Newest));

        // When
        let during = check_shown(check.as_ref(), &versions, 30, false).cloned();
        versions.tried_at = 20;
        let after = check_shown(check.as_ref(), &versions, 30, false).cloned();

        // Then
        assert_eq!((during, after), (Some(Check::Newest), None));
    }

    #[test]
    fn given_a_question_underway_when_the_stored_look_changes_the_try_then_it_is_still_asking() {
        // Given
        let versions = Versions { tried_at: 20, ..Versions::default() };
        let check = Some((0, Check::Asking));

        // When
        let shown = check_shown(check.as_ref(), &versions, 30, true).cloned();

        // Then
        assert_eq!(shown, Some(Check::Asking));
    }

    #[test]
    fn given_a_saved_limit_far_in_the_future_when_reading_then_it_is_ignored() {
        // Given
        let now = 1_800_000_000_000;
        let far = now + 365 * 24 * 60 * 60 * 1000;

        // When
        let plausible = plausible_limit(far, now);

        // Then
        assert_eq!(plausible, None);
    }

    #[test]
    fn given_a_limit_that_has_passed_when_showing_the_check_then_it_is_gone() {
        // Given
        let versions = Versions { tried_at: 10, ..Versions::default() };
        let check = Some((10, Check::Limited { until: 20 }));

        // When
        let during = check_shown(check.as_ref(), &versions, 15, false).cloned();
        let after = check_shown(check.as_ref(), &versions, 20, false).cloned();

        // Then
        assert_eq!((during, after), (Some(Check::Limited { until: 20 }), None));
    }

    #[test]
    fn given_an_ordinary_forbidden_answer_when_reading_then_it_is_not_a_limit() {
        // Given
        let mut answer = response(403, &[("x-ratelimit-remaining", "10")]);
        answer.body = b"{\"message\": \"Forbidden\"}".to_vec();

        // When
        let until = rate_limit_until(&answer, 1_000);

        // Then
        assert_eq!(until, None);
    }

    #[test]
    fn given_a_secondary_limit_written_in_the_body_when_reading_then_a_minute_is_waited() {
        // Given
        let mut answer = response(403, &[("x-ratelimit-remaining", "10")]);
        answer.body = b"{\"message\": \"You have exceeded a secondary rate limit\"}".to_vec();

        // When
        let until = rate_limit_until(&answer, 1_000);

        // Then
        assert_eq!(until, Some(61_000));
    }

    #[test]
    fn given_a_next_link_when_reading_then_an_api_release_page_is_followed() {
        // Given
        let answer = response(200, &[("link", "<https://api.github.com/repos/x/releases?page=2>; rel=\"next\"")]);

        // When
        let next = next_page(&answer);

        // Then
        assert_eq!(next, NextPage::Url("https://api.github.com/repos/x/releases?page=2".into()));
    }

    #[test]
    fn given_a_next_link_elsewhere_when_reading_then_it_is_refused() {
        // Given
        let answer = response(200, &[("link", "<https://elsewhere.example/releases?page=2>; rel=\"next\"")]);

        // When
        let next = next_page(&answer);

        // Then
        assert_eq!(next, NextPage::Refused);
    }

    #[test]
    fn given_an_incomplete_list_with_a_limit_when_assembling_then_both_are_kept() {
        // Given
        let mut first = response(200, &[]);
        first.body = br#"[{"tag_name": "v99.1.0"}]"#.to_vec();

        // When
        let answer = assemble_releases(&[first], true, Some(123_000));

        // Then
        let Answer::Partial { bytes, until } = answer else { panic!("not a partial list") };
        let released = read(&bytes).unwrap();
        assert_eq!((newest(VERSION, &released), until), (Some("99.1.0".into()), Some(123_000)));
    }

    #[test]
    fn given_a_stable_release_on_the_second_page_when_reading_all_pages_then_it_is_found() {
        // Given
        let mut first = response(200, &[]);
        first.body = br#"[{"tag_name": "v99.2.0-rc.1", "prerelease": true}]"#.to_vec();
        let mut second = response(200, &[]);
        second.body = br#"[{"tag_name": "v99.1.0"}]"#.to_vec();

        // When
        let answer = assemble_releases(&[first, second], false, None);
        let Answer::List(bytes) = answer else { panic!("not a list") };
        let released = read(&bytes).unwrap();
        let newest = newest(VERSION, &released);

        // Then
        assert_eq!(newest.as_deref(), Some("99.1.0"));
    }

    #[test]
    fn given_an_answer_from_another_build_when_caching_then_it_is_not_reused() {
        // Given
        let versions = Versions {
            tried_at: 100,
            asked_at: 100,
            newest: Some("99.0.0".into()),
            checked_by: Some("0.0.1".into()),
            last_was_answer: true,
            ..Versions::default()
        };

        // When
        let cached = cached_check(&versions, 120);

        // Then
        assert_eq!(cached, None);
    }

    #[test]
    fn given_a_try_in_the_future_when_caching_then_it_is_not_reused() {
        // Given
        let versions = Versions {
            tried_at: 200,
            asked_at: 200,
            checked_by: Some(VERSION.into()),
            last_was_answer: true,
            ..Versions::default()
        };

        // When
        let cached = cached_check(&versions, 120);

        // Then
        assert_eq!(cached, None);
    }

    #[test]
    fn given_a_failed_try_when_caching_then_it_is_not_reused() {
        // Given
        let versions =
            Versions { asked_at: 90, tried_at: 100, checked_by: Some(VERSION.into()), ..Versions::default() };

        // When
        let cached = cached_check(&versions, 110);

        // Then
        assert_eq!(cached, None);
    }

    #[test]
    fn given_a_recent_answer_of_this_build_when_caching_then_it_is_reused() {
        // Given
        let versions = Versions {
            tried_at: 100,
            asked_at: 100,
            newest: Some("99.0.0".into()),
            checked_by: Some(VERSION.into()),
            last_was_answer: true,
            ..Versions::default()
        };

        // When
        let cached = cached_check(&versions, 120);

        // Then
        assert_eq!(cached, Some(Check::Found("99.0.0".into())));
    }

    fn page(body: &str, next: Option<&str>) -> web::Fetched {
        let mut response = response(200, &[]);
        if let Some(url) = next {
            response.headers.push(("link".into(), format!("<{url}>; rel=\"next\"")));
        }
        response.body = body.as_bytes().to_vec();
        response
    }

    fn first_then_second(first: &web::Fetched, second: &web::Fetched, calls: &mut usize) -> Option<web::Fetched> {
        *calls += 1;
        if *calls == 1 { Some(first.clone()) } else { Some(second.clone()) }
    }

    #[test]
    fn given_two_release_pages_when_fetching_then_both_are_read() {
        // Given
        let next = "https://api.github.com/repos/x/releases?page=2";
        let first = page(r#"[{"tag_name": "v99.2.0-rc.1", "prerelease": true}]"#, Some(next));
        let second = page(r#"[{"tag_name": "v99.1.0"}]"#, None);
        let mut calls = 0;

        // When
        let answer = fetch_releases_from(|_| first_then_second(&first, &second, &mut calls));

        // Then
        let Answer::List(bytes) = answer else { panic!("not a list") };
        assert_eq!(newest(VERSION, &read(&bytes).unwrap()).as_deref(), Some("99.1.0"));
        assert_eq!(calls, 2);
    }

    #[test]
    fn given_a_second_page_that_fails_when_fetching_then_the_first_page_is_kept() {
        // Given
        let next = "https://api.github.com/repos/x/releases?page=2";
        let first = page(r#"[{"tag_name": "v99.1.0"}]"#, Some(next));
        let mut calls = 0;

        // When
        let answer = fetch_releases_from(|_| {
            calls += 1;
            (calls == 1).then(|| first.clone())
        });

        // Then
        let Answer::Partial { bytes, until } = answer else { panic!("not a partial list") };
        assert_eq!((newest(VERSION, &read(&bytes).unwrap()).as_deref(), until), (Some("99.1.0"), None));
        assert_eq!(calls, 2);
    }

    #[test]
    fn given_more_pages_than_the_limit_when_fetching_then_the_pages_read_are_kept() {
        // Given
        let next = "https://api.github.com/repos/x/releases?page=2";
        let mut calls = 0;

        // When
        let answer = fetch_releases_from(|_| {
            calls += 1;
            Some(page(r#"[{"tag_name": "v99.1.0"}]"#, Some(next)))
        });

        // Then
        assert!(matches!(answer, Answer::Partial { until: None, .. }));
        assert_eq!(calls, MOST_PAGES);
    }
}
