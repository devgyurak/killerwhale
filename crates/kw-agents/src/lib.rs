//! The agent programs of the user: whether they run, how they are started so that they report to us, what their hooks
//! are, and how much of their plan is used.

mod codex;
mod hooks;
mod processes;
mod programs;
mod shell;
mod status_line;

pub use hooks::{HookError, HookState, Hooks};
pub use processes::SystemProcesses;
pub use programs::Programs;
pub use shell::LoginShell;
pub use status_line::user_status_line;
