//! Who has mentioned them, in a file the connector and the tools share. X lets a bot answer
//! only people who spoke to it first, and only once each time.

use chameleon_addon::invalid;
use chameleon_core::files;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::Path;

const REMEMBERED: usize = 1000;
/// What someone says to be left alone, as a whole message.
const STOP: [&str; 5] = ["stop", "unsubscribe", "opt out", "leave me alone", "stop replying"];

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    /// The newest mention, or when it started looking if there hasn't been one.
    pub newest: Option<String>,
    pub since: Option<String>,
    mentions: BTreeMap<u64, Mention>,
    /// Names by ID.
    pub people: BTreeMap<String, String>,
    /// The IDs of people who asked them to stop.
    stopped: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Mention {
    from: String,
    answered: bool,
}

/// Changes the file, one program at a time.
pub fn change<T>(data: &Path, change: impl FnOnce(&mut Seen) -> io::Result<T>) -> io::Result<T> {
    let lock = File::create(data.join("seen.lock"))?;
    lock.lock()?;
    let path = data.join("seen.json");
    let text = files::read(&path)?;
    let mut seen = if text.is_empty() { Seen::default() } else { serde_json::from_str(&text)? };
    let done = change(&mut seen)?;
    files::write(&path, &serde_json::to_string(&seen)?)?;
    Ok(done)
}

impl Seen {
    /// False if they shouldn't hear about it.
    pub fn mentioned(&mut self, id: &str, from: &str, text: &str) -> bool {
        let words = text.split_whitespace().filter(|word| !word.starts_with('@'));
        let words = words.collect::<Vec<_>>().join(" ").to_lowercase();
        if STOP.contains(&words.trim_end_matches(['.', '!'])) {
            self.stopped.push(from.into());
        }
        if self.stopped.iter().any(|one| one == from) {
            return false;
        }
        let Ok(id) = id.parse() else { return false };
        self.mentions.insert(id, Mention { from: from.into(), answered: false });
        while self.mentions.len() > REMEMBERED {
            self.mentions.pop_first();
        }
        true
    }

    /// Marks a mention as answered, or says why it can't be.
    pub fn answer(&mut self, id: &str) -> io::Result<()> {
        let mention = id.parse().ok().and_then(|id: u64| self.mentions.get_mut(&id));
        let mention = mention.ok_or_else(|| {
            invalid("X only lets bots answer posts that mention them, and that isn't one you've been told about")
        })?;
        if self.stopped.contains(&mention.from) {
            return Err(invalid("they asked you to stop"));
        }
        if mention.answered {
            return Err(invalid("you've answered that already, and X allows one answer"));
        }
        mention.answered = true;
        Ok(())
    }

    /// For when the answer couldn't be posted.
    pub fn unanswer(&mut self, id: &str) {
        let mention = id.parse().ok().and_then(|id: u64| self.mentions.get_mut(&id));
        mention.into_iter().for_each(|mention| mention.answered = false);
    }

    /// Refuses to mention anyone who hasn't mentioned them.
    pub fn check_names(&self, text: &str) -> io::Result<()> {
        let mut before = ' ';
        for (at, c) in text.char_indices() {
            let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
            if c == '@' && !is_name(before) {
                let rest = &text[at + 1..];
                let name = &rest[..rest.find(|c| !is_name(c)).unwrap_or(rest.len())];
                let known = |known: &(&String, &String)| {
                    known.1.eq_ignore_ascii_case(name) && !self.stopped.contains(known.0)
                };
                if !name.is_empty() && !self.people.iter().any(|one| known(&one)) {
                    return Err(invalid(format!(
                        "X doesn't let bots mention people who haven't mentioned them, such as @{name}"
                    )));
                }
            }
            before = c;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_once_and_only_who_spoke_first() {
        let folder = tempfile::tempdir().unwrap();
        change(folder.path(), |seen| {
            assert!(seen.mentioned("10", "1", "@moth hello, please stop by"));
            assert!(seen.mentioned("11", "2", "@moth hi"));
            seen.people.insert("1".into(), "Robin".into());
            Ok(())
        })
        .unwrap();
        change(folder.path(), |seen| {
            assert!(seen.answer("99").is_err() && seen.answer("x").is_err());
            seen.answer("10").unwrap();
            assert!(seen.answer("10").is_err());
            seen.unanswer("10");
            seen.answer("10").unwrap();
            assert!(!seen.mentioned("12", "2", "@moth Stop."));
            assert!(!seen.mentioned("13", "2", "@moth actually"));
            assert!(seen.answer("11").unwrap_err().to_string().contains("stop"));
            seen.check_names("hi @robin, mail me@moth.com @ noon").unwrap();
            assert!(seen.check_names("hey @famous").is_err());
            Ok(())
        })
        .unwrap();
    }
}
