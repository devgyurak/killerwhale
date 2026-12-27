//! What comes from the web, always because the user wanted it or can turn it off.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::Arc;

use gpui::{App, Global};

type Ask = dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync;

/// Finds what an address has, when it is not `curl` that does. Blocks.
#[derive(Clone)]
pub struct Web(pub Arc<Ask>);

impl Global for Web {}

/// The largest picture.
const LARGEST: usize = 10 * 1024 * 1024;

/// Whoever fetches pictures for this window.
pub fn web(cx: &App) -> Web {
    cx.try_global::<Web>().cloned().unwrap_or_else(|| Web(Arc::new(|address| fetch(address, LARGEST))))
}

/// `curl` is part of macOS and of nearly every Linux, and knows the proxies and certificates of this computer. Nothing
/// is sent but the address.
pub fn fetch(address: &str, largest: usize) -> Option<Vec<u8>> {
    let size = largest.to_string();
    let mut command = Command::new("curl");
    // Without `-q` its own settings could add a password or write a file. Without `-g` an address could stand for many.
    command.args(["-q", "-g", "-fsSL", "--proto", "=https", "--proto-redir", "=https", "--max-time", "10"]);
    command.args(["--max-redirs", "3", "--max-filesize", &size, "--url", address]);
    let mut process = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut bytes = Vec::new();
    let read = process.stdout.take().map(|output| output.take(largest as u64 + 1).read_to_end(&mut bytes));
    let is_whole = matches!(read, Some(Ok(_))) && bytes.len() <= largest;
    if !is_whole {
        // It may have ended already.
        let _ = process.kill();
    }
    (process.wait().ok()?.success() && is_whole).then_some(bytes)
}
