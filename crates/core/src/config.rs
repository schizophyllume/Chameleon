//! Chameleon's own settings, in `~/chameleon/config.toml`. An agent's are in their profile.

use crate::files::{self, invalid};
use crate::profile::Home;
use serde::{Deserialize, Serialize};
use std::io;

/// What someone agrees to before their first agent.
pub const TERMS: [&str; 4] = [
    "Agents can be wrong. Check anything important.",
    "They can change and delete things for real. You choose what they can touch, and what they do \
     there is on you.",
    "What's said in a chat goes to whoever runs the model, under their terms.",
    "Chameleon is free, and comes with no warranty.",
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Whether the window has a tab for them.
    pub projects: bool,
    pub you: You,
    pub words: Words,
}

/// The user, as every agent knows them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct You {
    pub name: Option<String>,
    pub pronouns: Option<String>,
}

impl Config {
    pub fn load(home: &Home) -> io::Result<Config> {
        let path = home.path().join("config.toml");
        toml::from_str(&files::read(&path)?)
            .map_err(|error| invalid(format!("{}: {error}", path.display())))
    }

    pub fn save(&self, home: &Home) -> io::Result<()> {
        home.prepare()?;
        let text = toml::to_string(self).map_err(io::Error::other)?;
        files::write(&home.path().join("config.toml"), &text)
    }
}

/// What the user likes to call agents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Words {
    pub agent: String,
    pub agents: String,
}

impl Default for Words {
    fn default() -> Words {
        Words { agent: "agent".into(), agents: "agents".into() }
    }
}

impl Words {
    /// Puts the user's words into something Chameleon says. Paths and names that only contain
    /// "agent" are left alone.
    pub fn apply(&self, text: &str) -> String {
        if *self == Words::default() || self.agent.is_empty() || self.agents.is_empty() {
            return text.into();
        }
        let mut said = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.to_ascii_lowercase().find("agent") {
            let (before, found) = rest.split_at(at);
            let end = found.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(found.len());
            let (found, after) = found.split_at(end);
            said.push_str(before);
            let word = match found.to_ascii_lowercase().as_str() {
                "agent" => &self.agent,
                "agents" => &self.agents,
                _ => "",
            };
            // Part of a name or a path, such as `my-agent` or `/agents/`.
            let joined = |c: char| c.is_alphanumeric() || "/\\-_.\"".contains(c);
            let part = before.chars().next_back().is_some_and(joined)
                || after.chars().next().is_some_and(|c| "/\\-_\"".contains(c));
            if word.is_empty() || part {
                said.push_str(found);
            } else {
                let vowel = word.starts_with(|c: char| "aeiouAEIOU".contains(c));
                if !vowel && (said.ends_with(" an ") || said == "an " || said == "An ") {
                    said.truncate(said.len() - 2);
                    said.push(' ');
                }
                let mut letters = word.chars();
                match letters.next() {
                    Some(first) if found.starts_with('A') => {
                        said.extend(first.to_uppercase());
                        said.push_str(letters.as_str());
                    }
                    _ => said.push_str(word),
                }
            }
            rest = after;
        }
        said + rest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_their_words() {
        let words = Words { agent: "resident".into(), agents: "residents".into() };
        assert_eq!(
            words.apply("Agents: an agent, a new agent."),
            "Residents: a resident, a new resident."
        );
        assert_eq!(words.apply("An agent"), "A resident");
        let left = "/home/a/agents/my-agent, agent-1 and \"agent\" and agentic";
        assert_eq!(words.apply(left), left);
        let imps = Words { agent: "imp".into(), agents: "imps".into() };
        assert_eq!(imps.apply("make an agent"), "make an imp");
        assert_eq!(Words::default().apply("an agent"), "an agent");
    }

    #[test]
    fn keeps_them() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("home"));
        assert_eq!(Config::load(&home).unwrap(), Config::default());
        let words = Words { agent: "bee".into(), agents: "bees".into() };
        let you = You { name: Some("Robin".into()), pronouns: Some("they/them".into()) };
        let config = Config { projects: true, you, words };
        config.save(&home).unwrap();
        assert_eq!(Config::load(&home).unwrap(), config);
    }
}
