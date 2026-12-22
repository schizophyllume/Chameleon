//! What the daemon and its clients say to each other: one JSON object per line.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The first line of every connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "open", rename_all = "snake_case")]
pub enum Open {
    /// Then the client sends [`Do`] and gets [`Update`].
    Chat { agent: String },
    /// Then it's MCP. An engine's way to the agent's tools.
    Tools { agent: String },
    /// Gets one [`Status`].
    Status,
    /// Stops the daemon. Gets nothing.
    Stop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Do {
    /// `id` comes back in the updates about this message.
    Say {
        id: String,
        text: String,
        files: Vec<PathBuf>,
    },
    Answer {
        ask: u64,
        allow: bool,
    },
    /// Stops the current reply, and any command it's running.
    Interrupt,
    /// Forgets the current chat. The next message starts a new one.
    Fresh,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Update {
    /// The first update a client gets.
    Hello {
        name: String,
        version: String,
        chatting: bool,
    },
    /// The connection can't be used.
    Error {
        text: String,
    },
    /// The agent starts on a message. Heartbeats have no `id`.
    Started {
        id: Option<String>,
        from: String,
        text: String,
    },
    Text {
        text: String,
    },
    Tool {
        name: String,
    },
    Note {
        text: String,
    },
    Usage {
        input: u64,
        cached: u64,
        output: u64,
    },
    Finished {
        id: Option<String>,
        problem: Option<String>,
    },
    /// The agent needs a yes or no.
    Ask {
        ask: u64,
        what: String,
    },
    /// `allowed` is None if nobody answered.
    Answered {
        ask: u64,
        allowed: Option<bool>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub agents: Vec<AgentStatus>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentStatus {
    pub id: String,
    pub state: State,
    /// How many questions are waiting for the user.
    pub asks: usize,
    /// The last thing that went wrong, until something goes right.
    pub problem: Option<String>,
    pub heartbeat: Option<HeartbeatStatus>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No engine is running.
    #[default]
    Asleep,
    Ready,
    Replying,
}

/// Times are seconds since 1970.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatStatus {
    pub every: String,
    pub next: u64,
    /// None if it has never fired.
    pub last: Option<u64>,
    pub problem: Option<String>,
}
