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

/// The event with its name, unless it has one.
fn named(mut event: Value, name: Option<String>) -> Value {
    let is_named = ["hook_event_name", "hookEventName"].iter().any(|field| event.get(field).is_some());
    if let (false, Some(name), Some(fields)) = (is_named, name, event.as_object_mut()) {
        fields.insert("hook_event_name".into(), name.into());
    }
    event
}

/// `name` is the event, for agents that do not always say it themselves. `agent` is the process that ran the hook, or
/// None when it is our parent: most installed commands replace their shell with us.
pub fn report(kind: Option<AgentKind>, name: Option<&str>, agent: Option<u32>) {
    let parent = || u32::try_from(rustix::process::getppid()?.as_raw_nonzero().get()).ok();
    let agent = agent.or_else(parent);
    if matches!(kind, Some(AgentKind::Claude | AgentKind::Gemini | AgentKind::Copilot)) {
        // They read an answer from standard output. This one changes nothing.
        crate::print("{}");
    }
    let name = name.map(str::to_owned);
    within(PATIENCE, move || {
        let event = named(input()?, name);
        tell(&Request::ReportEvent { kind: kind?, pid: agent?, event: shorten(&event) });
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

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    #[rstest]
    #[case::without_a_name(json!({"agentName": "x"}), json!({"agentName": "x", "hook_event_name": "Stop"}))]
    #[case::with_a_name(json!({"hook_event_name": "PreToolUse"}), json!({"hook_event_name": "PreToolUse"}))]
    #[case::no_event(json!([1]), json!([1]))]
    fn given_event_when_the_hook_knows_its_name_then_only_a_missing_one_is_added(
        #[case] event: Value,
        #[case] expected: Value,
    ) {
        // Given
        let name = Some("Stop".to_owned());

        // When
        let told = named(event, name);

        // Then
        assert_eq!(told, expected);
    }
}
