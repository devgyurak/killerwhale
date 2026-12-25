//! Questions to a program that answers in JSON on its standard output.

use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, Command};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::shell::Group;

/// Ends the program when it is dropped.
pub(crate) struct Talk {
    input: ChildStdin,
    messages: Receiver<Value>,
    until: Instant,
    _group: Group,
}

impl Talk {
    /// `next` reads one message. What is none is null, as what startup files of the shell print.
    pub(crate) fn open(
        command: &mut Command,
        timeout: Duration,
        next: fn(&mut dyn BufRead) -> Option<Value>,
    ) -> Result<Self, String> {
        let mut group = Group::spawn(command).map_err(|e| e.to_string())?;
        let (Some(input), Some(output)) = (group.0.stdin.take(), group.0.stdout.take()) else {
            return Err("no pipes".into());
        };
        let (sender, messages) = std::sync::mpsc::sync_channel(64);
        // Ends with the program, or with whoever asks.
        std::thread::spawn(move || {
            let mut output = BufReader::new(output);
            while let Some(message) = next(&mut output) {
                if !message.is_null() && sender.send(message).is_err() {
                    break;
                }
            }
        });
        Ok(Self { input, messages, until: Instant::now() + timeout, _group: group })
    }

    pub(crate) fn write(&mut self, text: &str) -> Result<(), String> {
        self.input.write_all(text.as_bytes()).map_err(|e| e.to_string())
    }

    /// The next message, whatever it is about.
    pub(crate) fn next(&self) -> Result<Value, String> {
        let left = self.until.saturating_duration_since(Instant::now());
        self.messages.recv_timeout(left).map_err(|_| "it did not answer".to_owned())
    }

    pub(crate) fn answer(&self, id: u64) -> Result<Value, String> {
        loop {
            let message = self.next()?;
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
}

/// A message on each line.
pub(crate) fn line(input: &mut dyn BufRead) -> Option<Value> {
    let mut line = String::new();
    let length = input.read_line(&mut line).ok()?;
    (length > 0).then(|| serde_json::from_str(&line).unwrap_or(Value::Null))
}
