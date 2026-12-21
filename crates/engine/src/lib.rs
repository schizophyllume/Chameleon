//! One interface over every engine Chameleon can run.
//!
//! Each engine is a separate program that speaks one JSON message per line.
//! A [`Protocol`] translates those messages and never does any I/O itself, so it
//! can be tested without the real program. [`Session`] runs the program.

pub mod acp;
pub mod claude;
pub mod codex;
pub mod pi;
mod session;

use serde_json::Value;
use std::path::PathBuf;

pub use session::Session;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The engine can take a message.
    Ready,
    /// A piece of the reply.
    Text(String),
    /// The agent started using a tool.
    Tool(String),
    /// Something worth showing that isn't part of the reply.
    Notice(String),
    Usage(Usage),
    /// The reply is finished.
    Done,
    /// This reply failed. The engine may still take another message.
    Failed(String),
    /// The engine is gone.
    Exited(String),
}

/// Tokens for one reply.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// All input, including cached input.
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

/// What a protocol wants to happen next.
#[derive(Debug, Default)]
pub struct Step {
    pub send: Vec<Value>,
    pub events: Vec<Event>,
}

impl Step {
    pub fn send(message: Value) -> Self {
        Step {
            send: vec![message],
            events: vec![],
        }
    }

    pub fn event(event: Event) -> Self {
        Step {
            send: vec![],
            events: vec![event],
        }
    }
}

pub trait Protocol: Send {
    fn start(&mut self) -> Step;
    fn prompt(&mut self, text: &str) -> Step;
    fn receive(&mut self, message: &Value) -> Step;
}

/// How to run an engine's program.
#[derive(Debug, Clone, Default)]
pub struct Launch {
    /// A name to look up on PATH, or a full path.
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub cwd: PathBuf,
}

pub(crate) fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

pub(crate) fn count(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0)
}
