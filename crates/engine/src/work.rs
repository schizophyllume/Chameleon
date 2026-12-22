//! Claude Code and Codex as they come: their own tools and instructions, and the user's own
//! settings for them, in one of the user's folders.
//!
//! Their own permissions hold them back here, not Chameleon's.

use crate::{Launch, Protocol, claude, codex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Coder {
    Claude,
    Codex,
}

/// What they can do without asking.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Freedom {
    /// Only look around.
    Look,
    /// Change files in the folder. Codex runs commands there too, in its sandbox.
    Edit,
    /// Whatever Claude Code's own check finds safe. Codex has nothing like it that's ready, so
    /// there it's the same as `Edit`.
    Safe,
    All,
}

#[derive(Debug, Clone)]
pub struct Work {
    pub folder: PathBuf,
    pub model: Option<String>,
    pub freedom: Freedom,
    /// The engine's own ID for a chat to carry on with.
    pub resume: Option<String>,
}

impl Coder {
    pub fn name(self) -> &'static str {
        match self {
            Coder::Claude => "Claude Code",
            Coder::Codex => "Codex",
        }
    }

    pub fn prepare(self, work: Work) -> (Launch, Box<dyn Protocol>) {
        match self {
            Coder::Claude => (claude::work(&work), Box::new(claude::Worker::new(work.folder))),
            Coder::Codex => (codex::work(&work), Box::new(codex::Codex::working(work))),
        }
    }
}

/// A path the way someone in the folder would say it.
pub(crate) fn short(path: &str, folder: &Path) -> String {
    let inside = Path::new(path).strip_prefix(folder);
    inside.map_or_else(|_| path.to_owned(), |inside| inside.display().to_string())
}

/// Each line of some text with a mark in front.
pub(crate) fn marked(mark: char, text: &Value) -> String {
    let lines = text.as_str().unwrap_or_default().lines();
    lines.map(|line| format!("\n{mark} {line}")).collect()
}
