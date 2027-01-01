//! Requests, replies and terminal streams over a Unix socket.
//!
//! A connection starts with a greeting in each direction. After that the client sends one request at a time, until
//! `Attach`, `Subscribe`, or `Watch` turns the connection into a stream. One stream per connection means that a slow
//! terminal view never delays anything else.

mod client;
mod endpoint;
mod folder;
mod frame;
mod server;

use kw_app::api::{Caller, Failure, Reply, StreamEvent};
use serde::{Deserialize, Serialize};

pub use client::{Client, ClientError, Input, StateStream, TerminalMessage, TerminalStream, WatchCloser, WatchStream};
pub use endpoint::{AllLocks, Endpoint, InUse, Lock};
pub use folder::DataFolder;
pub use server::serve;

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    protocol: u32,
    caller: Caller,
}

#[derive(Debug, Serialize, Deserialize)]
struct Welcome {
    protocol: u32,
    version: String,
}

/// How the answer to a request begins that the daemon cannot read. The words never change: a daemon that was started long
/// ago answers with them what only a newer client can ask.
const UNREADABLE: &str = "unreadable request";

/// Same as `Result<Reply, Failure>`, with readable JSON.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Ok(Reply),
    Error(Failure),
}

/// JSON messages of an attached terminal. Output and snapshot are binary.
#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent)]
struct Side(StreamEvent);
