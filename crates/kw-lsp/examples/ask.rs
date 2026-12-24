//! Tries a real server: `cargo run -p kw-lsp --example ask -- <folder> <file> <language> <program> [arguments]`. Prints
//! how long it takes until it is ready, what it finds, and what it knows about the first name in the file.

use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use kw_lsp::{Client, Event, Launch};
use lsp_types::Position;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut next = || args.next().ok_or("<folder> <file> <language> <program> [arguments]");
    let root = PathBuf::from(next()?).canonicalize()?;
    let (file, language, program) = (root.join(next()?), next()?, PathBuf::from(next()?));
    let text = std::fs::read_to_string(&file)?;
    let launch = Launch {
        program,
        args: args.collect(),
        root,
        env: std::env::vars_os().collect(),
        options: serde_json::Value::Null,
        settings: serde_json::Value::Null,
    };
    let (events, heard) = channel();
    let began = Instant::now();
    let client = Client::start(&launch, move |event| drop(events.send(event)))?;
    client.show(&file, language.leak(), &text);
    client.saved(&file);
    loop {
        match heard.recv_timeout(Duration::from_secs(10)) {
            Ok(Event::Problems { items, .. }) => {
                println!("{:?} {} problems", began.elapsed(), items.len());
                for item in items {
                    println!("    {}:{} {}", item.range.start.line + 1, item.range.start.character + 1, item.message);
                }
            }
            Ok(event) => println!("{:?} {event:?}", began.elapsed()),
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
    let at = Position::new(0, 3);
    let asked = Instant::now();
    let hover = client.hover(&file, at).recv_blocking();
    println!("{:?} hover {hover:?}", asked.elapsed());
    let asked = Instant::now();
    let found = client.completions(&file, at, None).recv_blocking();
    println!("{:?} completions {}", asked.elapsed(), format!("{found:?}").matches("label:").count());
    drop(client);
    // Its end takes place on another thread.
    std::thread::sleep(Duration::from_millis(2500));
    Ok(())
}
