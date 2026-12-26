//! Reads and operates the windows of other applications, for computer use.
//!
//! A hanging application or a fault in a library of the system must not take the daemon with it, so all of this runs in
//! a process of its own. The daemon has a `Helper`, and the process runs `serve`.

mod helper;
mod known;
mod picture;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;

pub use helper::{Helper, serve};
#[cfg(target_os = "linux")]
pub use linux::Linux as System;
#[cfg(target_os = "macos")]
pub use mac::{Mac as System, stand_alone};

/// Only macOS asks the user about programs.
#[cfg(not(target_os = "macos"))]
pub fn stand_alone() -> Vec<std::ffi::OsString> {
    std::env::args_os().skip(1).collect()
}
