//! The background process that keeps agents running, and how to talk to it.
//!
//! The terminal and the GUI are both just clients: closing one doesn't stop an agent.

pub mod addons;
mod agent;
mod check;
pub mod container;
mod door;
mod drive;
mod edits;
pub mod install;
mod judge;
mod models;
mod programs;
mod reload;
mod review;
mod server;
mod shell;
mod socket;
mod tools;
pub use tools::own as own_tools;
pub mod wire;
mod work;

pub use programs::{running, services};
pub use server::run;
pub use socket::{Connection, ask, connect, status};

/// Never in a test: an engine is real, costs money, and runs this program again for its tools.
pub(crate) async fn start_engine(
    launch: chameleon_engine::Launch,
    protocol: Box<dyn chameleon_engine::Protocol>,
) -> std::io::Result<chameleon_engine::Session> {
    if cfg!(test) {
        return Err(std::io::Error::other("tests don't start engines"));
    }
    chameleon_engine::Session::start(launch, protocol).await
}

pub(crate) fn now() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}
