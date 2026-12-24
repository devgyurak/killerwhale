//! Asks Codex itself how much of the plan is used. Its credentials stay with it.

use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use kw_core::limits::Limits;
use kw_core::project::Millis;
use serde_json::{Value, json};

use crate::shell::{Group, LoginShell};

const TIMEOUT: Duration = Duration::from_secs(20);

/// Whether the file with the account is there says enough. What is in it is none of our business. Only the login shell knows
/// where Codex keeps it.
const SCRIPT: &str = r#"if [ -f "${CODEX_HOME:-$HOME/.codex}/auth.json" ]; then exec "$@"; fi
echo '{"id":1,"result":"signed out"}'"#;
const FISH_SCRIPT: &str = r#"set -q CODEX_HOME; or set CODEX_HOME "$HOME/.codex"
if test -f "$CODEX_HOME/auth.json"; exec $argv; end
echo '{"id":1,"result":"signed out"}'"#;
const SIGNED_OUT: &str = "signed out";

fn answer(lines: &Receiver<Value>, id: u64, until: Instant) -> Result<Value, String> {
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let message = lines.recv_timeout(left).map_err(|_| "it did not answer".to_owned())?;
        if message.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(error) = message.get("error") {
            let text = error.get("message").and_then(Value::as_str).unwrap_or("it refused");
            return Err(text.chars().filter(|c| !c.is_control()).take(200).collect());
        }
        return Ok(message.get("result").cloned().unwrap_or(Value::Null));
    }
}

/// None when nobody has signed in.
pub(crate) fn limits(shell: &LoginShell, now: Millis) -> Result<Option<Limits>, String> {
    let mut command = shell.script(SCRIPT, FISH_SCRIPT, &["codex", "app-server"]);
    let mut group = Group::spawn(&mut command).map_err(|e| e.to_string())?;
    let (Some(mut input), Some(output)) = (group.0.stdin.take(), group.0.stdout.take()) else {
        return Err("no pipes".into());
    };
    let (sender, lines) = std::sync::mpsc::sync_channel(64);
    std::thread::spawn(move || {
        // Startup files of the shell may print, too.
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            let message = serde_json::from_str(&line).ok();
            if message.is_some_and(|message| sender.send(message).is_err()) {
                break;
            }
        }
    });
    let mut say = |message: Value| writeln!(input, "{message}").map_err(|e| e.to_string());
    let until = Instant::now() + TIMEOUT;
    let client = json!({"name": "killerwhale", "title": "killerwhale", "version": env!("CARGO_PKG_VERSION")});
    // Fails when the shell has ended already, and then its answer tells why.
    let _ = say(json!({"id": 1, "method": "initialize", "params": {"clientInfo": client}}));
    if answer(&lines, 1, until)? == SIGNED_OUT {
        return Ok(None);
    }
    say(json!({"method": "initialized"}))?;
    say(json!({"id": 2, "method": "account/rateLimits/read"}))?;
    Ok(Limits::from_codex(&answer(&lines, 2, until)?, now))
}
