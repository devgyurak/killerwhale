//! What agents run on their events. It must never hold up or stop an agent, whatever happens here: it always succeeds, is
//! quick, and says nothing when no daemon runs.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kw_app::api::{Caller, Request};
use kw_core::agent::{AgentKind, shorten};
use kw_core::limits::Limits;
use kw_core::project::Millis;
use kw_ipc::{Client, Endpoint};
use serde_json::Value;

/// Events hold whole files at times.
const MAX_EVENT: u64 = 8 << 20;
/// Usually it takes a few milliseconds.
const PATIENCE: Duration = Duration::from_secs(1);

pub fn now() -> Millis {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Millis::try_from(since.as_millis()).unwrap_or(Millis::MAX)
}

/// The rest is read as well: an agent may fail when nobody takes what it writes.
fn input() -> Option<Value> {
    let mut stdin = std::io::stdin().lock();
    let mut text = Vec::new();
    stdin.by_ref().take(MAX_EVENT).read_to_end(&mut text).ok()?;
    std::io::copy(&mut stdin, &mut std::io::sink()).ok()?;
    serde_json::from_slice(&text).ok()
}

/// Every failure means that there is nobody to tell.
fn tell(request: &Request) {
    let Ok(home) = crate::daemon::home() else { return };
    let caller = Caller { session: None, cwd: None };
    if let Ok(mut client) = Client::connect(&Endpoint::new(home), caller) {
        let _ = client.request(request);
    }
}

/// Gives up when the time is over.
fn within<T: Send + 'static>(time: Duration, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (sender, result) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || sender.send(work()));
    result.recv_timeout(time).ok()
}

pub fn report(kind: Option<AgentKind>) {
    // Our parent: the installed command replaces its shell with us.
    let parent = rustix::process::getppid();
    if matches!(kind, Some(AgentKind::Claude | AgentKind::Gemini)) {
        // They read an answer from standard output. This one changes nothing.
        crate::print("{}");
    }
    within(PATIENCE, move || {
        let event = input()?;
        let pid = u32::try_from(parent?.as_raw_nonzero().get()).ok()?;
        tell(&Request::ReportEvent { kind: kind?, pid, event: shorten(&event) });
        Some(())
    });
}

/// `5h 23% · week 41%`
pub fn windows(limits: &Limits) -> String {
    let window = |w: &kw_core::limits::LimitWindow| format!("{} {}%", w.label(), w.used_percent);
    limits.current(now()).iter().map(window).collect::<Vec<_>>().join(" · ")
}

fn claude_folder() -> Option<PathBuf> {
    let set = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from);
    set.or_else(|| std::env::home_dir().map(|home| home.join(".claude")))
}

/// Passes on what Claude Code tells its status line, and shows the user's own status line, or the limits when there is
/// none.
pub fn status_line() {
    let Some(Some(status)) = within(PATIENCE, input) else { return };
    let told = status.clone();
    let telling =
        std::thread::spawn(move || within(PATIENCE, move || tell(&Request::ReportStatusLine { status: told })));
    let own = claude_folder().and_then(|folder| kw_agents::user_status_line(&status, &folder));
    let own = own.unwrap_or_else(|| {
        Limits::from_claude_status(&status, now()).map(|limits| windows(&limits)).unwrap_or_default().into_bytes()
    });
    // Nobody reads it any more when this fails.
    let _ = std::io::stdout().write_all(&own);
    let _ = telling.join();
}
