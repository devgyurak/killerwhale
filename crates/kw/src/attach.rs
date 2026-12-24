//! Shows a terminal of the daemon in the terminal this command runs in.

use std::error::Error;
use std::io::{IsTerminal, Read, Write};
use std::os::fd::AsFd;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use kw_app::api::StreamEvent;
use kw_core::id::SessionId;
use kw_core::session::GridSize;
use kw_ipc::{Client, Input, TerminalMessage};
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGWINCH};
use signal_hook::iterator::Signals;

/// Ctrl-\ twice detaches. One is held back until the next key, because it ends many programs.
const DETACH: u8 = 0x1c;
/// How long the terminal may take to show the rest once this command is told to end.
const PATIENCE: Duration = Duration::from_secs(2);

/// Puts the terminal back as it was, also when something fails in between.
struct Raw(Termios);

impl Raw {
    fn enable() -> rustix::io::Result<Self> {
        let stdin = std::io::stdin();
        let before = tcgetattr(&stdin)?;
        let mut raw = before.clone();
        raw.make_raw();
        tcsetattr(&stdin, OptionalActions::Now, &raw)?;
        Ok(Self(before))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        // Leaves the alternate screen, mouse reporting and other modes the program may have switched on.
        let _ = std::io::stdout()
            .write_all(b"\x1b[?1049l\x1b[?1000;1002;1003;1004;1006;2004;2026l\x1b[<99u\x1b[>4m\x1b[?25h\x1b[0m\r\n");
        let _ = tcsetattr(std::io::stdin(), OptionalActions::Now, &self.0);
    }
}

pub fn window_size() -> Option<GridSize> {
    let stdout = std::io::stdout();
    let size = tcgetwinsize(stdout.as_fd()).ok().filter(|size| size.ws_col > 0 && size.ws_row > 0)?;
    Some(GridSize { cols: size.ws_col, rows: size.ws_row })
}

/// What to pass on, and whether to detach after it.
fn typed(input: &[u8], held: &mut bool) -> (Vec<u8>, bool) {
    let mut passed = Vec::with_capacity(input.len() + 1);
    for byte in input {
        match (*held, *byte == DETACH) {
            (true, true) => return (passed, true),
            (false, true) => *held = true,
            (_, false) => {
                passed.extend(std::mem::take(held).then_some(DETACH));
                passed.push(*byte);
            }
        }
    }
    (passed, false)
}

fn forward_input(writer: &Input) {
    let mut buffer = [0; 4096];
    let mut held = false;
    while let Ok(size @ 1..) = std::io::stdin().read(&mut buffer) {
        let (typed, detach) = typed(&buffer[..size], &mut held);
        if writer.write(&typed).is_err() || detach {
            break;
        }
    }
    writer.close();
}

pub fn run(client: Client, session: SessionId) -> Result<(), Box<dyn Error>> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err("attaching needs a terminal; use `kw terminal read` and `send` in scripts".into());
    }
    let mut stream = client.attach(session, window_size())?;
    // First: a signal that comes before this ends the program at once, and nobody puts the terminal back.
    let mut signals = Signals::new([SIGWINCH, SIGTERM, SIGHUP, SIGINT, SIGQUIT])?;
    let raw = Raw::enable()?;
    let before = raw.0.clone();
    // Before anything is shown: the terminal may take no output from the start.
    let (writer, resizer) = (stream.writer.clone(), stream.writer.clone());
    std::thread::spawn(move || forward_input(&writer));
    let told_to_end = Arc::new(OnceLock::new());
    let told = told_to_end.clone();
    // On its own: it waits as long as the program takes no input, and signals must not.
    let (changed, changes) = std::sync::mpsc::sync_channel(1);
    let sizes = resizer.clone();
    std::thread::spawn(move || changes.iter().for_each(|()| drop(window_size().map(|size| sizes.resize(size)))));
    std::thread::spawn(move || {
        for signal in signals.forever() {
            if signal == SIGWINCH {
                // When one waits already, that one will see this size.
                let _ = changed.try_send(());
            } else {
                // Only the first one counts. Closing ends the loop below, which puts the terminal back.
                let is_first = told.set(signal).is_ok();
                let (closer, before) = (resizer.clone(), before.clone());
                // Both can wait forever: closing for input that nobody takes, the loop for a terminal that shows nothing.
                std::thread::spawn(move || closer.close());
                std::thread::spawn(move || {
                    std::thread::sleep(PATIENCE);
                    if is_first {
                        let _ = tcsetattr(std::io::stdin(), OptionalActions::Now, &before);
                        let _ = signal_hook::low_level::emulate_default_handler(signal);
                    }
                });
            }
        }
    });
    let mut out = std::io::stdout();
    out.write_all(b"\x1b[2J\x1b[H")?;
    if !stream.snapshot.is_empty() {
        out.write_all(&kw_term::redraw(&stream.snapshot)?)?;
    }
    out.flush()?;
    let mut output = kw_term::WithoutQueries::default();
    let ended = loop {
        match stream.recv() {
            Ok(Some(TerminalMessage::Output(bytes))) => {
                out.write_all(&output.feed(&bytes))?;
                out.flush()?;
            }
            Ok(Some(TerminalMessage::Event(StreamEvent::Resized { .. }))) => {}
            Ok(Some(TerminalMessage::Event(StreamEvent::Exited { code }))) => {
                break code.map_or("ended".to_owned(), |code| format!("ended with code {code}"));
            }
            Ok(Some(TerminalMessage::Event(StreamEvent::Lagged))) => break "too slow, attach again".into(),
            Ok(None) | Err(_) => break "detached".into(),
        }
    };
    drop(raw);
    eprintln!("[{ended}]");
    if let Some(signal) = told_to_end.get() {
        // Whoever sent it sees that it worked.
        signal_hook::low_level::emulate_default_handler(*signal)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_detach_key_when_typing_then_only_a_second_one_detaches_and_a_single_one_arrives_late() {
        // Given
        let mut held = false;

        // When
        let first = typed(b"a\x1c", &mut held);
        let other = typed(b"b", &mut held);
        let twice = typed(b"c\x1c\x1cd", &mut held);

        // Then
        assert_eq!([first, other, twice], [(b"a".to_vec(), false), (b"\x1cb".to_vec(), false), (b"c".to_vec(), true)]);
    }
}
