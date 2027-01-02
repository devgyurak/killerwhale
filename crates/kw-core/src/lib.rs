//! Rules and state transitions of killerwhale. Never calls time, randomness, files or processes itself.

// First, because the others use its macros.
#[macro_use]
pub mod words;

pub mod absence;
pub mod agent;
pub mod archive;
pub mod attendance;
pub mod awake;
pub mod backup;
pub mod buffer;
pub mod checkpoint;
pub mod classes;
pub mod closed;
pub mod comeback;
pub mod computer;
pub mod diff;
pub mod environment;
pub mod evidence;
pub mod explorer;
pub mod files;
pub mod forge;
pub mod git;
pub mod graph;
pub mod handover;
pub mod id;
pub mod keys;
pub mod languages;
pub mod layout;
pub mod ledger;
pub mod limits;
pub mod markdown;
pub mod name;
pub mod notes;
pub mod orchestration;
pub mod order;
pub mod outline;
pub mod overlay;
pub mod path;
pub mod prices;
pub mod project;
pub mod pull_request;
pub mod radar;
pub mod release;
pub mod removal;
pub mod seek;
pub mod session;
pub mod settings;
pub mod source_control;
pub mod story;
pub mod text;
pub mod toolchain;
pub mod transcript;
pub mod ui;
