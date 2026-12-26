//! Whether the computer may fall asleep.

use serde::{Deserialize, Serialize};

/// When the computer is kept from falling asleep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AwakeMode {
    Off,
    /// While an agent works. Sleep would cut its connection, and the work would stand still.
    #[default]
    Agents,
    Always,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Awake {
    pub mode: AwakeMode,
    /// It is kept awake right now.
    pub is_held: bool,
}
