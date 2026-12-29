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
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGWINCH};
use signal_hook::iterator::Signals;

/// Ctrl-\ twice detaches. One is held back until the next key, because it ends many programs.
const DETACH: u8 = 0x1c;
const ESCAPE: u8 = 0x1b;
/// The rest of a key that begins with Escape arrives in this time. Alone it is the key that interrupts an agent.
const REST_OF_KEY: Timespec = Timespec { tv_sec: 0, tv_nsec: 50_000_000 };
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

/// Never returns the first half of a key: a lone Escape means something else than an arrow key.
fn read_keys(input: &mut (impl Read + AsFd), buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut size = input.read(buffer)?;
    while size > 0 && size < buffer.len() && buffer[size - 1] == ESCAPE {
        let mut waiting = [PollFd::new(input, PollFlags::IN)];
        if !matches!(poll(&mut waiting, Some(&REST_OF_KEY)), Ok(1..)) {
            break;
        }
        match input.read(&mut buffer[size..])? {
            0 => break,
            more => size += more,
        }
    }
    Ok(size)
}

fn forward_input(writer: &Input) {
    let mut buffer = [0; 4096];
    let mut held = false;
    while let Ok(size) = read_keys(&mut std::io::stdin().lock(), &mut buffer) {
        if size == 0 {
            break;
        }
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
            Ok(Some(TerminalMessage::Event(StreamEvent::Resized { .. })))
            | Ok(Some(TerminalMessage::Event(StreamEvent::Watched { .. }))) => {}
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
    use std::os::unix::net::UnixStream;

    use rstest::rstest;

    use super::*;

    /// Hands over what was typed in these parts. Whether more is there tells the stream.
    struct Keys(UnixStream, Vec<&'static str>);

    impl Read for Keys {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let part = self.1.remove(0).as_bytes();
            buffer[..part.len()].copy_from_slice(part);
            Ok(part.len())
        }
    }

    impl AsFd for Keys {
        fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
            self.0.as_fd()
        }
    }

    #[rstest]
    #[case::arrow_in_two_parts(&["\x1b", "[A"], "x", "\x1b[A")]
    #[case::escape_alone(&["\x1b", "later"], "", "\x1b")]
    #[case::plain_text(&["abc", "later"], "x", "abc")]
    fn given_keys_in_parts_when_reading_then_no_key_is_cut_after_its_escape(
        #[case] parts: &[&'static str],
        #[case] waiting: &str,
        #[case] expected: &str,
    ) {
        // Given
        let (mut other, own) = UnixStream::pair().unwrap();
        other.write_all(waiting.as_bytes()).unwrap();
        let mut keys = Keys(own, parts.to_vec());
        let mut buffer = [0; 64];

        // When
        let size = read_keys(&mut keys, &mut buffer).unwrap();

        // Then
        assert_eq!(&buffer[..size], expected.as_bytes());
    }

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
