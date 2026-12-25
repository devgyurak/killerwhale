//! The window: projects and agents beside the terminals they run in.
//!
//! The daemon owns everything that lasts. The window shows its state, sends requests, and can end at any time.

pub mod app;
pub mod assets;
pub mod boxes;
pub mod changes;
pub mod checks;
pub mod classes;
pub mod commands;
pub mod dialogs;
pub mod editor;
pub mod emulator;
pub mod explorer;
pub mod faces;
pub mod files;
pub mod finder;
mod forms;
pub mod ghostty;
pub mod graph;
mod hangul;
pub mod keys;
pub mod languages;
pub mod link;
pub mod links;
pub mod look;
pub mod merges;
pub mod motion;
pub mod news;
pub mod notes;
pub mod open_files;
pub mod outcomes;
pub mod palette;
pub mod pane;
pub mod panes;
mod permissions;
mod questions;
pub mod review;
pub mod sheet;
pub mod shell;
pub mod sidebar;
pub mod store;
pub mod syntax;
pub mod terminal;
pub mod theme;
mod tool;
pub mod trees;
mod welcome;
