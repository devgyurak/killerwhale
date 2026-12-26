//! The process that reads and operates windows for the daemon. A program of its own, so that the user allows exactly this
//! and not every command that runs in a terminal. Its argument is the folder for pictures.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use kw_desktop::{System, serve, stand_alone};
use kw_host::{RandomIds, SystemClock};

fn main() -> ExitCode {
    let arguments = stand_alone();
    let [folder] = arguments.as_slice() else {
        eprintln!("kw-computer is started by the killerwhale daemon; use `kw computer`");
        return ExitCode::FAILURE;
    };
    match serve(System::default(), Arc::new(SystemClock), Arc::new(RandomIds), &PathBuf::from(folder)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("kw-computer: {why}");
            ExitCode::FAILURE
        }
    }
}
