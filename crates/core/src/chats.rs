//! Which chats the engines still have, so they can be carried on with.

use crate::files;
use crate::profile::Settings;
use chameleon_engine::Context;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// `chats.json` in an agent's run folder. A chat goes by the name of its record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chats {
    /// The one the next message belongs to.
    pub now: Option<String>,
    kept: BTreeMap<String, Kept>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// See [`EngineSettings::keeper`](crate::profile::EngineSettings::keeper).
    by: String,
    /// The program's own ID for it.
    id: String,
    /// How full it was, so it's known before the program runs again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<Context>,
}

impl Chats {
    pub fn load(run: &Path) -> io::Result<Chats> {
        match files::read(&run.join("chats.json"))? {
            text if text.is_empty() => Ok(Chats::default()),
            text => serde_json::from_str(&text).map_err(io::Error::other),
        }
    }

    pub fn save(&self, run: &Path) -> io::Result<()> {
        files::write(&run.join("chats.json"), &serde_json::to_string(self)?)
    }

    pub fn keep(&mut self, chat: &str, by: &str, id: &str) {
        let context = self.kept.get(chat).and_then(|kept| kept.context);
        self.kept.insert(chat.into(), Kept { by: by.into(), id: id.into(), context });
    }

    /// How full the current chat was.
    pub fn context(&self) -> Option<Context> {
        self.kept.get(self.now.as_ref()?)?.context
    }

    pub fn set_context(&mut self, context: Option<Context>) {
        if let Some(kept) = self.now.as_ref().and_then(|now| self.kept.get_mut(now)) {
            kept.context = context;
        }
    }

    /// The engine's ID for a chat, if the agent can carry on with it.
    pub fn id(&self, chat: &str, settings: &Settings) -> Option<&str> {
        let by = settings.keeps_chats()?;
        self.kept.get(chat).filter(|kept| kept.by == by).map(|kept| kept.id.as_str())
    }

    /// The chat the next message carries on with, and the engine's ID for it.
    pub fn current(&self, settings: &Settings) -> Option<(&str, &str)> {
        let now = self.now.as_deref()?;
        Some((now, self.id(now, settings)?))
    }

    /// Every ID one program has.
    pub fn kept_by(&self, by: &str) -> Vec<String> {
        let kept = self.kept.values().filter(|kept| kept.by == by);
        kept.map(|kept| kept.id.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_chat_remembers_how_full_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let old = r#"{"now": "a", "kept": {"a": {"by": "claude", "id": "1"}}}"#;
        std::fs::write(folder.path().join("chats.json"), old).unwrap();
        let mut chats = Chats::load(folder.path()).unwrap();
        assert_eq!(chats.context(), None);
        let full = Some(Context { used: 9, most: None });
        chats.set_context(full);
        chats.keep("a", "claude", "1");
        chats.keep("b", "claude", "2");
        chats.now = Some("b".into());
        assert_eq!(chats.context(), None);
        chats.now = Some("a".into());
        chats.save(folder.path()).unwrap();
        assert_eq!(Chats::load(folder.path()).unwrap().context(), full);
    }
}
