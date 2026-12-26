//! The clipboard, through `xclip`: under X11 a program has to stay and hand out what it has copied.

use std::io::{Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::channel;
use std::thread::sleep;
use std::time::{Duration, Instant};

use kw_core::computer::{Code, Refusal};

const TEXTS: &[&str] = &[
    "UTF8_STRING",
    "STRING",
    "TEXT",
    "COMPOUND_TEXT",
    "text/plain",
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
];
/// These say nothing about the content, and most are from the conventions for X clients (ICCCM). Emacs offers everything
/// it can answer, also what is only there for files. The last one is what GTK offers with every text for use inside of a
/// program.
const ABOUT: &[&str] = &[
    "TARGETS",
    "TIMESTAMP",
    "MULTIPLE",
    "SAVE_TARGETS",
    "text/x-xdnd-username",
    "XmTRANSFER_SUCCESS",
    "XmTRANSFER_FAILURE",
    "DELETE",
    "INSERT_SELECTION",
    "INSERT_PROPERTY",
    "LENGTH",
    "LIST_LENGTH",
    "HOSTNAME",
    "HOST_NAME",
    "IP_ADDRESS",
    "USER",
    "CLASS",
    "NAME",
    "CLIENT_WINDOW",
    "OWNER_OS",
    "PROCESS",
    "TASK",
    "FILE_NAME",
    "CHARACTER_POSITION",
    "LINE_NUMBER",
    "COLUMN_NUMBER",
    "ATOM",
    "INTEGER",
    "_EMACS_INTERNAL",
    "GTK_TEXT_BUFFER_CONTENTS",
];
/// Whoever holds the clipboard may hang, and `xclip` waits for it.
const PATIENCE: Duration = Duration::from_secs(2);
const LOOK_EVERY: Duration = Duration::from_millis(5);
/// More could not be put back.
const MOST: u64 = 64 * 1024 * 1024;

pub(super) fn is_there() -> bool {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&paths).any(|folder| folder.is_absolute() && folder.join("xclip").is_file())
}

fn failed(why: &str) -> Refusal {
    Refusal::new(Code::UnsupportedCapability, format!("xclip cannot use the clipboard, so nothing was pasted: {why}"))
}

/// Ends it when it takes too long.
fn end_of(mut child: Child) -> Result<ExitStatus, Refusal> {
    let until = Instant::now() + PATIENCE;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < until => sleep(LOOK_EVERY),
            Ok(None) => {
                // It is only waiting for others.
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed("it did not answer in time"));
            }
            Err(e) => return Err(failed(&e.to_string())),
        }
    }
}

fn read(kind: &str) -> Result<String, Refusal> {
    let mut command = Command::new("xclip");
    command.args(["-selection", "clipboard", "-o", "-t", kind]);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| failed(&e.to_string()))?;
    let output = child.stdout.take().ok_or_else(|| failed("it has no output"))?;
    let (tell, told) = channel();
    // Ends with the process, whose output nobody else has.
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = output.take(MOST + 1).read_to_end(&mut bytes);
        // Nobody listens any more when it took too long.
        let _ = tell.send(read.map(|_| bytes));
    });
    let status = end_of(child)?;
    let bytes = told.recv_timeout(PATIENCE).ok().and_then(Result::ok).ok_or_else(|| failed("its output is missing"))?;
    if !status.success() || bytes.len() as u64 > MOST {
        return Err(failed("the content cannot be read"));
    }
    String::from_utf8(bytes).map_err(|_| failed("the content is not readable text"))
}

/// Only text can be put back, so nothing is pasted over anything else.
fn check(kinds: &str) -> Result<(), Refusal> {
    let kinds = || kinds.lines().filter(|kind| !kind.is_empty() && !ABOUT.contains(kind));
    if kinds().next().is_some() && kinds().all(|kind| TEXTS.contains(&kind)) {
        return Ok(());
    }
    let message = "the clipboard holds something that could not be put back afterwards, so nothing was pasted";
    Err(Refusal::new(Code::UnsupportedCapability, message))
}

fn read_text() -> Result<String, Refusal> {
    read("UTF8_STRING").or_else(|_| read("STRING"))
}

/// The text that somebody has copied.
pub(super) fn text() -> Result<String, Refusal> {
    check(&read("TARGETS")?)?;
    read_text()
}

/// Is this what the clipboard holds now? Anything but plain text is something else.
pub(super) fn holds(text: &str) -> Result<bool, Refusal> {
    Ok(check(&read("TARGETS")?).is_ok() && read_text()? == text)
}

pub(super) fn write(text: &str) -> Result<(), Refusal> {
    // It leaves a process behind that hands out the text, also after the helper was ended.
    let mut command = Command::new("xclip");
    command.args(["-selection", "clipboard", "-i"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = command.process_group(0).spawn().map_err(|e| failed(&e.to_string()))?;
    let written = child.stdin.take().map(|mut input| input.write_all(text.as_bytes()));
    let status = end_of(child)?;
    if !matches!(written, Some(Ok(()))) || !status.success() {
        return Err(failed("it has ended early"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::text("TARGETS\nTIMESTAMP\nUTF8_STRING\nSTRING\n", true)]
    #[case::text_of_gtk("TIMESTAMP\nTARGETS\nMULTIPLE\nSAVE_TARGETS\nUTF8_STRING\nGTK_TEXT_BUFFER_CONTENTS\n", true)]
    // What xterm offers: button.c of xterm and CvtStdSel.c of libXmu.
    #[case::text_of_an_old_program(
        "UTF8_STRING\nTEXT\nCOMPOUND_TEXT\nSTRING\nLENGTH\nLIST_LENGTH\nTIMESTAMP\nHOSTNAME\nIP_ADDRESS\nUSER\nCLASS\nNAME\nCLIENT_WINDOW\nOWNER_OS\nTARGETS\n",
        true
    )]
    // `selection-converter-alist` of Emacs, in select.el.
    #[case::text_of_emacs(
        "TIMESTAMP\nTEXT\nCOMPOUND_TEXT\nSTRING\nUTF8_STRING\ntext/plain\ntext/plain;charset=utf-8\nTARGETS\nMULTIPLE\nDELETE\nLENGTH\nFILE_NAME\nCHARACTER_POSITION\nLINE_NUMBER\nCOLUMN_NUMBER\nOWNER_OS\nHOST_NAME\nUSER\nCLASS\nNAME\nATOM\nINTEGER\nSAVE_TARGETS\n_EMACS_INTERNAL\ntext/x-xdnd-username\nXmTRANSFER_SUCCESS\nXmTRANSFER_FAILURE\n",
        true
    )]
    #[case::picture("TARGETS\nimage/png\n", false)]
    #[case::formatted_text("TARGETS\nUTF8_STRING\ntext/html\n", false)]
    #[case::nothing_told("TARGETS\n", false)]
    fn given_kinds_on_the_clipboard_when_pasting_then_only_plain_text_may_be_replaced(
        #[case] kinds: &str,
        #[case] expected: bool,
    ) {
        // Given
        let kinds = kinds.to_owned();
        // When
        let checked = check(&kinds);
        // Then
        assert_eq!(checked.is_ok(), expected);
    }
}
