//! The agent programs of the user: whether they run, how they are started so that they report to us, what their hooks
//! are, and how much of their plan is used.

mod claude;
mod codex;
mod hooks;
mod programs;
mod rpc;
mod shell;
mod status_line;
mod stories;
mod transcripts;
mod usage;

pub use hooks::{HookError, Hooks, were_added};
pub use programs::{Programs, Theirs};
pub use shell::LoginShell;
pub use status_line::user_status_line;
