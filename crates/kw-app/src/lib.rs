//! Flows and ports. Adapters implement the real git, storage and terminals.

pub mod agents;
pub mod api;
pub mod awake;
pub mod backup;
pub mod changes;
pub mod checks;
pub mod chronicle;
pub mod comebacks;
pub mod computer;
pub mod engine;
pub mod files;
mod hook_turns;
pub mod hook_word;
pub mod ledger;
mod pace;
pub mod ports;
pub mod prompts;
pub mod radar;
pub mod rewinds;
pub mod sessions;
pub mod settings;
pub mod teams;
pub mod ui;
pub mod working_trees;
pub mod workspaces;
