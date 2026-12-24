//! Keeps the computer awake with the program the system has for it.

use std::io::{Error, Result};
use std::process::{Child, Command, Stdio};

use kw_app::ports::{Hold, Power};

pub struct SystemPower {
    command: Vec<String>,
}

impl Default for SystemPower {
    /// Neither keeps the screen on. macOS falls asleep all the same when the lid is closed.
    fn default() -> Self {
        let command: &[&str] = if cfg!(target_os = "macos") {
            &["/usr/bin/caffeinate", "-i", "-s", "-w", "{pid}"]
        } else {
            // Older versions of logind ignore a lock on sleep that the same user holds, but not one on idleness.
            let what = "--what=idle:sleep:handle-lid-switch";
            &["systemd-inhibit", what, "--who=killerwhale", "--why=Agents are working", "--mode=block", "cat"]
        };
        Self::new(command)
    }
}

impl SystemPower {
    /// Another program in the place of the one of the system, for whoever has their own, and for tests.
    pub fn or_with(program: Option<String>) -> Self {
        program.map_or_else(Self::default, |program| Self::new(&[&program]))
    }

    /// `{pid}` stands for this process. The program has to end when that does, or when its input ends.
    pub fn new(command: &[&str]) -> Self {
        let pid = std::process::id().to_string();
        Self { command: command.iter().map(|word| word.replace("{pid}", &pid)).collect() }
    }
}

struct Held(Child);

impl Power for SystemPower {
    fn hold(&self) -> Result<Box<dyn Hold>> {
        let (program, arguments) = self.command.split_first().ok_or_else(|| Error::other("no program"))?;
        // The input stays open for as long as we run, also when somebody ends us by force.
        let mut command = Command::new(program);
        command.args(arguments).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        Ok(Box::new(Held(command.spawn()?)))
    }
}

impl Hold for Held {
    fn is_held(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // What it runs itself ends with its input.
        drop(self.0.stdin.take());
        // Both fail only when it has ended already.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
