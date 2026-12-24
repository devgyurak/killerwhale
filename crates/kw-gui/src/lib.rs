//! The window: projects and agents beside the terminals they run in.
//!
//! The daemon owns everything that lasts. The window shows its state, sends requests, and can end at any time.

pub mod app;
pub mod assets;
pub mod dialogs;
pub mod emulator;
pub mod faces;
pub mod ghostty;
pub mod graph;
mod hangul;
pub mod keys;
pub mod link;
pub mod news;
pub mod palette;
pub mod pane;
pub mod panes;
mod questions;
pub mod shell;
pub mod sidebar;
pub mod store;
pub mod terminal;
pub mod theme;
