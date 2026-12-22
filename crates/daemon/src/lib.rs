//! The background process that keeps agents running, and how to talk to it.
//!
//! The terminal and the GUI are both just clients: closing one doesn't stop an agent.

mod agent;
mod models;
mod server;
mod shell;
mod socket;
mod tools;
pub mod wire;

pub use server::run;
pub use socket::{Connection, connect, status};

pub(crate) fn now() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}
