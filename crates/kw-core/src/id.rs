//! Identifiers. One type per kind so they cannot be mixed up.

use serde::{Deserialize, Serialize};

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident => $prefix:literal),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub const PREFIX: &str = $prefix;

            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    )+};
}

ids! {
    ProjectId => "prj",
    /// One worktree or folder project: the unit agents and terminals belong to.
    WorkspaceId => "ws",
    ArchiveId => "arc",
    /// One terminal. Survives restarts of the UI, and of the daemon as a record.
    SessionId => "ses",
    /// One run of a coding agent.
    AgentId => "agt",
    /// Work of several agents towards one goal.
    RunId => "run",
    TaskId => "tsk",
    /// One attempt of one agent at one task.
    WorkerId => "wrk",
    MailId => "msg",
    /// A question to the user that holds up a task.
    DecisionId => "dec",
}
