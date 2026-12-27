//! What the daemon and its clients say to each other: one JSON object per line.

use chameleon_core::profile::{EngineSettings, ExactModel};
use chameleon_core::programs::Program;
use chameleon_core::usage::Tokens;
use chameleon_core::wake::Event;
use chameleon_engine::Context;
use chameleon_engine::limits::Limit;
use chameleon_engine::models::Model;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The first line of every connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "open", rename_all = "snake_case")]
pub enum Open {
    /// Then the client sends [`Do`] and gets [`Update`].
    Chat { agent: String },
    /// A session in a project. The same as [`Open::Chat`].
    Work { project: String, session: String },
    /// Stops a project's session, or all of them, and deletes what was said there. Without a
    /// `session` the project goes too, but never the user's folder. Gets one `Result<(), String>`.
    DropWork { project: String, session: Option<String> },
    /// Stops every project's sessions, once projects are off. Gets one `Result<(), String>`.
    RestWork,
    /// Then it's MCP. An engine's way to the agent's tools.
    Tools {
        agent: String,
        /// Only what background review needs.
        #[serde(default)]
        review: bool,
    },
    /// Gets one [`Models`]. The model in `engine` is ignored. Without a `key`, uses the saved one.
    Models { engine: EngineSettings, key: Option<String> },
    /// How much of the user's plan is used. Gets one [`Limits`]. The model in `engine` is ignored.
    Limits { engine: EngineSettings },
    /// Gets one [`Status`].
    Status,
    /// Gets one [`Programs`].
    Programs,
    /// Turns a program on or off. Gets one `Result<(), String>`.
    Switch { program: String, on: bool },
    /// Something happened. Gets one `Result<(), String>`.
    Wake { agent: String, event: Event },
    /// One helper has something for another. Gets one `Result<(), String>`.
    Tell { agent: String, from: String, text: String },
    /// Stops someone and deletes them for good, with their helpers. Gets one `Result<(), String>`.
    Delete { agent: String },
    /// Stops the daemon. Gets nothing.
    Stop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Do {
    /// `id` comes back in the updates about this message.
    Say { id: String, text: String, files: Vec<PathBuf> },
    Answer {
        ask: u64,
        allow: bool,
        /// Yes to the rest of them too, until a new chat, if it has an `all`.
        #[serde(default)]
        all: bool,
    },
    /// Stops the current reply, and any command it's running.
    Interrupt,
    /// Leaves the current chat. The next message starts a new one.
    Fresh,
    /// Goes back to an earlier chat, by the name of its record.
    PickUp { chat: String },
    /// Starts their add-ons again, and looks for new tools and skills.
    Reload,
    /// Takes back every yes to all.
    AskAgain,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Update {
    /// The first update a client gets.
    Hello {
        name: String,
        version: String,
        /// Whether the next message belongs to a chat that's already begun.
        chatting: bool,
        /// Whether they're in the middle of a reply.
        #[serde(default)]
        replying: bool,
    },
    /// The connection can't be used.
    Error {
        text: String,
    },
    /// Another chat is the current one now.
    PickedUp,
    /// The last one, if the agent was put to sleep, deleted or stopped.
    Ended,
    /// The agent starts on a message. `from` is `you`, `heartbeat`, `helper`, or what happened, such as
    /// `discord.mention`. Only the user's have an `id`.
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
        /// What it's being used on, in a project.
        #[serde(default)]
        on: String,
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
        /// Why this one, if only risky ones are asked about.
        #[serde(default)]
        why: Option<String>,
        /// What a yes to all of them would be to, such as "commands".
        #[serde(default)]
        all: Option<String>,
    },
    /// `allowed` is None if nobody answered.
    Answered {
        ask: u64,
        allowed: Option<bool>,
    },
}

/// Or why there's no list.
pub type Models = Result<Vec<Model>, String>;
pub type Limits = Result<Vec<Limit>, String>;
pub type Programs = Result<Vec<ProgramStatus>, String>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgramStatus {
    pub program: Program,
    /// What's really happening, not what was asked for.
    pub state: ProgramState,
    /// The last thing that went wrong, until it's running again.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramState {
    Off,
    Starting,
    On,
    Stopping,
}

/// A service the user could add as a program.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Service {
    pub id: String,
    pub about: String,
    /// Whether it's one of the user's, not one that came with their system.
    pub own: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    /// Whether the program was replaced since this started. An older daemon doesn't know.
    pub outdated: Option<bool>,
    pub agents: Vec<AgentStatus>,
    /// The sessions someone has opened since Chameleon started.
    #[serde(default)]
    pub work: Vec<WorkStatus>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkStatus {
    pub project: String,
    pub session: String,
    pub state: State,
    pub asks: usize,
    pub allowed: Vec<String>,
    pub problem: Option<String>,
    /// The exact model, once the engine has said.
    pub model: Option<String>,
    pub tokens: Tokens,
    /// How full the current chat is, once the engine has said.
    pub context: Option<Context>,
}

/// Anything an older daemon doesn't send gets its default.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentStatus {
    pub id: String,
    pub state: State,
    /// How many questions are waiting for the user.
    pub asks: usize,
    /// What the user said yes to all of, in this chat.
    pub allowed: Vec<String>,
    /// The last thing that went wrong, until something goes right.
    pub problem: Option<String>,
    pub heartbeat: Option<HeartbeatStatus>,
    /// What's wrong with their add-ons, by ID.
    pub addon_problems: BTreeMap<String, String>,
    /// The exact model, once an engine has said.
    pub model: Option<ExactModel>,
    /// Everything they've ever used.
    pub tokens: Tokens,
    /// How full the current chat is, once the engine has said.
    pub context: Option<Context>,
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
