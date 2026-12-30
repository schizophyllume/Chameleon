//! One interface over every engine Chameleon can run.
//!
//! Each engine is a separate program that speaks one JSON message per line.
//! A [`Protocol`] translates those messages and never does any I/O itself, so it
//! can be tested without the real program. [`Session`] runs the program.

pub mod acp;
pub mod claude;
pub mod codex;
pub mod forget;
pub mod limits;
pub mod models;
pub mod pi;
mod session;
pub mod work;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::{fmt, fs, io};

pub use session::Session;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The engine can take a message.
    Ready,
    /// The exact model in use. The user may have asked for "haiku", or for nothing.
    Model(String),
    /// A piece of the reply.
    Text(String),
    /// What they've said so far is whole, and they're about to say something else.
    Break,
    /// The agent started using a tool.
    Tool(String),
    /// The same in a project, with what it's being used on.
    Using {
        tool: String,
        on: String,
    },
    /// The engine wants a yes or no, sent back with [`Protocol::answer`]. `what` comes after
    /// "wants to".
    Ask {
        id: String,
        what: String,
    },
    /// That question doesn't matter any more.
    Unask(String),
    /// The engine's own ID for this chat, for carrying on with it later.
    Chat(String),
    /// Something worth showing that isn't part of the reply.
    Notice(String),
    Usage(Usage),
    Context(Context),
    Refused(Refused),
    /// The reply is finished.
    Done,
    /// This reply failed. The engine may still take another message.
    Failed(String),
    /// The engine is gone.
    Exited(String),
}

/// A model's own safeguards stopped what it was writing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Refused {
    /// Empty if the engine didn't say.
    pub model: String,
    /// The model that answers instead. Without one, the reply ends here, even if it ends with
    /// [`Event::Done`].
    pub to: Option<String>,
    pub why: Option<String>,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let model = if self.model.is_empty() { "the model" } else { &self.model };
        write!(f, "the safeguards of {model} stopped this reply")?;
        if let Some(to) = &self.to {
            write!(f, ", so {to} is answering instead")?;
        }
        self.why.iter().try_for_each(|why| write!(f, ": {why}"))
    }
}

/// Tokens for one reply.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// All input, including cached input.
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

/// How full the chat is, in tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Context {
    pub used: u64,
    /// None if the engine hasn't said.
    pub most: Option<u64>,
}

impl Context {
    /// None if there's nothing in it, which only means that the engine didn't say.
    pub(crate) fn event(used: u64, most: Option<u64>) -> Option<Event> {
        (used > 0).then_some(Event::Context(Context { used, most }))
    }
}

/// What a protocol wants to happen next.
#[derive(Debug, Default)]
pub struct Step {
    pub send: Vec<Value>,
    pub events: Vec<Event>,
}

impl Step {
    pub fn send(message: Value) -> Self {
        Step { send: vec![message], events: vec![] }
    }

    pub fn event(event: Event) -> Self {
        Step { send: vec![], events: vec![event] }
    }
}

pub trait Protocol: Send {
    fn start(&mut self) -> Step;
    fn prompt(&mut self, message: &Message) -> Step;
    /// Stops the current reply. It still ends with [`Event::Done`] or [`Event::Failed`].
    fn stop(&mut self) -> Step;
    fn receive(&mut self, message: &Value) -> Step;
    /// Whether it asks for the tools again when they've changed.
    fn asks_again(&self) -> bool {
        false
    }
    /// Whether a message can join a reply that's still going. Otherwise it has to wait.
    fn can_join(&self) -> bool {
        false
    }
    /// Whether what they're writing can be thrown away, so they read a message right now.
    fn can_cut(&self) -> bool {
        false
    }
    /// Adds a message to the current reply, which still ends once.
    fn join(&mut self, _message: &Message, _cut: bool) -> Step {
        Step::default()
    }
    /// Answers an [`Event::Ask`].
    fn answer(&mut self, _id: &str, _allow: bool) -> Step {
        Step::default()
    }
}

/// One message to the agent.
#[derive(Debug, Clone, Default)]
pub struct Message {
    pub text: String,
    pub images: Vec<Image>,
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        Message { text: text.into(), images: vec![] }
    }
}

#[derive(Debug, Clone)]
pub struct Image {
    pub path: PathBuf,
    pub mime: &'static str,
    /// The file's contents in base64.
    pub data: String,
}

impl Image {
    /// None if the file isn't a kind of picture models can see.
    pub fn open(path: &Path) -> io::Result<Option<Image>> {
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        let mime = match extension.to_ascii_lowercase().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            _ => return Ok(None),
        };
        let data = base64::engine::general_purpose::STANDARD.encode(fs::read(path)?);
        Ok(Some(Image { path: path.into(), mime, data }))
    }
}

/// The ways Chameleon can reach a model.
#[derive(Debug, Clone)]
pub enum Engine {
    Claude,
    Codex,
    Antigravity,
    Pi(pi::Source),
}

/// An engine's own way onto the web.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Web {
    Search,
    Open,
}

/// What an engine needs to know about the agent it's running.
#[derive(Debug, Clone)]
pub struct Agent {
    pub instructions: String,
    pub model: Option<String>,
    /// How hard it thinks, in the engine's own word for it. None is the engine's default.
    pub effort: Option<String>,
    /// A program that gives the agent tools over MCP.
    pub tools: Option<ToolServer>,
    /// The only tools of the engine's own it gets.
    pub web: Vec<Web>,
    /// Keep the prompt cache for an hour or more, where the engine lets us choose.
    pub long_cache: bool,
    /// Whether the engine saves this chat, so it can be carried on with later.
    pub keep: bool,
    /// The engine's own ID for a chat to carry on with.
    pub resume: Option<String>,
    /// The folder the engine runs in.
    pub cwd: PathBuf,
    /// Where to put files the engine's program needs. Overwritten every time.
    pub scratch: PathBuf,
}

#[derive(Debug, Clone)]
pub struct ToolServer {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Let the engine check for risky actions, if it can. The server's hidden [`CHECK`] tool
    /// hears about each one.
    pub check: bool,
}

/// Claude Code calls this before each tool, and when its own check says no.
pub const CHECK: &str = "check";

impl ToolServer {
    /// The format most MCP clients use.
    fn config(&self) -> Value {
        json!({"command": self.program, "args": self.args})
    }
}

impl Engine {
    pub fn prepare(&self, agent: &Agent) -> io::Result<(Launch, Box<dyn Protocol>)> {
        Ok(match self {
            Engine::Claude => (claude::launch(agent)?, Box::new(claude::Claude::new(agent))),
            Engine::Codex => (codex::launch(agent), Box::new(codex::Codex::new(agent.clone()))),
            Engine::Antigravity => {
                (acp::antigravity(agent), Box::new(acp::Acp::new(agent.clone())))
            }
            Engine::Pi(source) => (pi::launch(agent, source)?, Box::new(pi::Pi::new(source))),
        })
    }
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

/// Whether a program can be found on this computer.
pub fn is_installed(program: &str) -> bool {
    find(program).is_some()
}

pub fn find(program: &str) -> Option<PathBuf> {
    which::which_in(program, Some(path()), ".").ok()
}

static TERMINAL: OnceLock<OsString> = OnceLock::new();

/// Adds the user's own PATH, for a process that wasn't started from a terminal.
pub fn also_look_in(path: OsString) {
    let _ = TERMINAL.set(path);
}

/// Where programs are: the PATH, then where the engines' installers put things, which doesn't
/// reach the PATH of something that's already running.
pub fn path() -> OsString {
    let own = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<_> = std::env::split_paths(&own).collect();
    folders.extend(TERMINAL.get().into_iter().flat_map(std::env::split_paths));
    folders.extend(std::env::home_dir().map(|home| home.join(".local/bin")));
    if cfg!(target_os = "macos") {
        // Homebrew, and apps like Docker.
        folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        folders.extend([local.join("agy/bin"), local.join("Programs/OpenAI/Codex/bin")]);
    }
    let mut seen = HashSet::new();
    folders.retain(|folder| seen.insert(folder.clone()));
    std::env::join_paths(folders).unwrap_or(own)
}

/// How long a tool may take. Long enough for a person to answer a question.
pub(crate) const TOOL_SECONDS: u64 = 900;

pub(crate) fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

pub(crate) fn count(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0)
}
