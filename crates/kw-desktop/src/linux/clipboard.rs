//! The clipboard, through `xclip`: under X11 a program has to stay and hand out what it has copied.

use std::io::Write as _;
use std::process::{Command, Stdio};

use kw_core::computer::{Code, Refusal};

const TEXTS: &[&str] = &["UTF8_STRING", "STRING", "TEXT", "text/plain", "text/plain;charset=utf-8"];
/// Every owner offers these as well.
const ABOUT: &[&str] = &["TARGETS", "TIMESTAMP", "MULTIPLE", "SAVE_TARGETS"];

pub(super) fn is_there() -> bool {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&paths).any(|folder| folder.is_absolute() && folder.join("xclip").is_file())
}

/// None when the clipboard is empty, or `xclip` failed.
fn read(kind: &str) -> Option<String> {
    let output =
        Command::new("xclip").args(["-selection", "clipboard", "-o", "-t", kind]).stderr(Stdio::null()).output();
    output.ok().filter(|output| output.status.success()).and_then(|output| String::from_utf8(output.stdout).ok())
}

/// The text that is there. Pictures and files could not be put back, so nothing is pasted over them.
pub(super) fn text() -> Result<Option<String>, Refusal> {
    let Some(kinds) = read("TARGETS") else { return Ok(None) };
    let is_text = kinds.lines().any(|kind| TEXTS.contains(&kind));
    let holds = |kind: &str| !kind.is_empty() && !ABOUT.contains(&kind);
    if !is_text && kinds.lines().any(holds) {
        let message = "the clipboard holds something that could not be put back afterwards, so nothing was pasted";
        return Err(Refusal::new(Code::UnsupportedCapability, message));
    }
    Ok(read("UTF8_STRING"))
}

pub(super) fn write(text: &str) -> Result<(), Refusal> {
    let failed =
        |why: String| Refusal::new(Code::UnsupportedCapability, format!("xclip cannot write the clipboard: {why}"));
    // It leaves a process behind that hands out the text.
    let mut command = Command::new("xclip");
    command.args(["-selection", "clipboard", "-i"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = command.spawn().map_err(|e| failed(e.to_string()))?;
    let written = child.stdin.take().map(|mut input| input.write_all(text.as_bytes()));
    let status = child.wait().map_err(|e| failed(e.to_string()))?;
    if !matches!(written, Some(Ok(()))) || !status.success() {
        return Err(failed("it has ended early".to_owned()));
    }
    Ok(())
}
