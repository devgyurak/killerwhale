//! Speaks with language servers: programs that check source code while somebody edits it. Each runs as a child of the
//! window with a process group of its own, and ends with the last [`Client`] for it.

mod client;
mod positions;
pub mod wire;

pub use client::{Ability, Answer, Client, Event, Fault, Launch};
pub use positions::{path_of, uri_of};

/// The only version of the protocol there is.
pub const PROTOCOL: &str = "2.0";
