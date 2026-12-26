//! Asks Codex itself how much of the plan is used. Its credentials stay with it.

use std::time::Duration;

use kw_core::limits::Limits;
use kw_core::project::Millis;
use serde_json::json;

use crate::rpc::{self, Talk};
use crate::shell::LoginShell;

const TIMEOUT: Duration = Duration::from_secs(20);

/// Whether the file with the account is there says enough. What is in it is none of our business. Only the login shell knows
/// where Codex keeps it.
const SCRIPT: &str = r#"if [ -f "${CODEX_HOME:-$HOME/.codex}/auth.json" ]; then exec "$@"; fi
echo '{"id":1,"result":"signed out"}'"#;
const FISH_SCRIPT: &str = r#"set -q CODEX_HOME; or set CODEX_HOME "$HOME/.codex"
if test -f "$CODEX_HOME/auth.json"; exec $argv; end
echo '{"id":1,"result":"signed out"}'"#;
const SIGNED_OUT: &str = "signed out";

pub(crate) fn limits(shell: &LoginShell, now: Millis) -> Result<Limits, String> {
    let mut command = shell.script(SCRIPT, FISH_SCRIPT, &["codex", "app-server"]);
    let mut talk = Talk::open(&mut command, TIMEOUT, rpc::line)?;
    let client = json!({"name": "killerwhale", "title": "killerwhale", "version": env!("CARGO_PKG_VERSION")});
    // Fails when the shell has ended already, and then its answer tells why.
    let _ = talk.write(&format!("{}\n", json!({"id": 1, "method": "initialize", "params": {"clientInfo": client}})));
    if talk.answer(1)? == SIGNED_OUT {
        return Err("nobody has signed in".into());
    }
    talk.write(&format!("{}\n", json!({"method": "initialized"})))?;
    talk.write(&format!("{}\n", json!({"id": 2, "method": "account/rateLimits/read"})))?;
    Limits::from_codex(&talk.answer(2)?, now).ok_or_else(|| "the account has no plan".into())
}
