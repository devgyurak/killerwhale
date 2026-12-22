//! Shows a terminal of the daemon in the terminal this command runs in.

use std::error::Error;
use std::io::{IsTerminal, Read, Write};
use std::os::fd::AsFd;

use kw_app::api::StreamEvent;
use kw_core::id::SessionId;
use kw_core::session::GridSize;
use kw_ipc::{Client, Input, TerminalMessage};
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
use signal_hook::consts::SIGWINCH;
use signal_hook::iterator::Signals;

/// Ctrl-\ twice detaches. Once is passed on, because programs use it.
const DETACH: u8 = 0x1c;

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

fn forward_input(writer: &Input) {
    let mut buffer = [0; 4096];
    let mut armed = false;
    while let Ok(size @ 1..) = std::io::stdin().read(&mut buffer) {
        let mut detach = false;
        for byte in &buffer[..size] {
            detach |= armed && *byte == DETACH;
            armed = *byte == DETACH;
        }
        if detach || writer.write(&buffer[..size]).is_err() {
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
    let raw = Raw::enable()?;
    let mut out = std::io::stdout();
    out.write_all(b"\x1b[2J\x1b[H")?;
    if !stream.snapshot.is_empty() {
        out.write_all(&kw_term::redraw(&stream.snapshot)?)?;
    }
    out.flush()?;
    let (writer, resizer) = (stream.writer.clone(), stream.writer.clone());
    std::thread::spawn(move || forward_input(&writer));
    let mut signals = Signals::new([SIGWINCH])?;
    std::thread::spawn(move || {
        for _ in signals.forever() {
            window_size().map(|size| resizer.resize(size));
        }
    });
    let ended = loop {
        match stream.recv() {
            Ok(Some(TerminalMessage::Output(bytes))) => {
                out.write_all(&bytes)?;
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
    Ok(())
}
