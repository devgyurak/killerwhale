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

/// What came back from an address, with the headers GitHub uses to tell about its limit of requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Fetched {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(own, _)| own.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

/// The answer with its status and headers. None when curl failed or wrote something else.
pub fn fetch_response(address: &str, largest: usize) -> Option<Fetched> {
    let size = largest.to_string();
    let mut command = Command::new("curl");
    command.args(["-q", "-g", "-sS", "-L", "--proto", "=https", "--proto-redir", "=https", "--max-time", "10"]);
    command.args(["--max-redirs", "3", "--max-filesize", &size, "-D", "-", "--url", address]);
    let mut process = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut bytes = Vec::new();
    let read = process.stdout.take().map(|output| output.take(largest as u64 + 1).read_to_end(&mut bytes));
    let is_whole = matches!(read, Some(Ok(_))) && bytes.len() <= largest;
    if !is_whole {
        // It may have ended already.
        let _ = process.kill();
    }
    (process.wait().ok()?.success() && is_whole).then(|| split_response(&bytes)).flatten()
}

fn header_end(bytes: &[u8]) -> Option<(usize, usize)> {
    let crlf = bytes.windows(4).position(|window| window == b"\r\n\r\n").map(|at| (at, 4));
    let lf = bytes.windows(2).position(|window| window == b"\n\n").map(|at| (at, 2));
    match (crlf, lf) {
        (Some((a, len)), Some((b, _))) if a <= b => Some((a, len)),
        (_, Some((b, len))) => Some((b, len)),
        (Some((a, len)), None) => Some((a, len)),
        (None, None) => None,
    }
}

/// The last response of a possibly redirected request, with its body.
fn split_response(raw: &[u8]) -> Option<Fetched> {
    let mut rest = raw;
    let mut found = None;
    while rest.starts_with(b"HTTP/") {
        let (end, len) = header_end(rest)?;
        let text = String::from_utf8_lossy(&rest[..end]);
        let mut lines = text.lines();
        let status = lines.next()?.split_whitespace().nth(1)?.parse::<u16>().ok()?;
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        found = Some((status, headers));
        rest = &rest[end + len..];
        if !rest.starts_with(b"HTTP/") {
            break;
        }
    }
    let (status, headers) = found?;
    Some(Fetched { status, headers, body: rest.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_redirect_and_answer_when_splitting_then_the_last_headers_and_body_count() {
        // Given
        let raw = b"HTTP/2 301\r\nlocation: https://example.com/\r\n\r\nHTTP/2 200\r\ncontent-type: application/json\r\n\r\n[]";

        // When
        let answer = split_response(raw).unwrap();

        // Then
        assert_eq!((answer.status, answer.body.as_slice()), (200, b"[]".as_slice()));
        assert_eq!(answer.header("content-type"), Some("application/json"));
    }

    #[test]
    fn given_answer_without_headers_when_splitting_then_it_is_none() {
        // Given
        let raw = b"not an answer";

        // When
        let answer = split_response(raw);

        // Then
        assert_eq!(answer, None);
    }
}
