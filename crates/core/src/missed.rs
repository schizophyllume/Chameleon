//! What happened without waking an agent. The latest is shown to them next time they're up, and
//! all of it is kept in `missed/`, a file per day, in the same form as their chat records.

use crate::files;
use crate::wake::Event;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

/// How many they're shown of each kind.
const SHOWN: usize = 50;
/// How much of each one, in letters.
const LONGEST: usize = 500;

/// `missed` in `profile.toml`: what to do with them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Missed {
    #[default]
    Keep,
    Drop,
}

/// What they haven't been shown yet, by kind.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Unseen(BTreeMap<String, Kind>);

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Kind {
    count: usize,
    latest: VecDeque<String>,
    /// Whether any were too long to show whole.
    cut: bool,
}

impl Unseen {
    pub fn load(run: &Path) -> io::Result<Unseen> {
        // All of it is in the folder too, so a damaged file loses nothing.
        Ok(serde_json::from_str(&files::read(&run.join("missed.json"))?).unwrap_or_default())
    }

    pub fn save(&self, run: &Path) -> io::Result<()> {
        fs::create_dir_all(run)?;
        files::write(&run.join("missed.json"), &serde_json::to_string(self)?)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn add(&mut self, folder: &Path, event: &Event) -> io::Result<()> {
        let now = jiff::ZonedDateTime::now();
        let who = format!("{} {}", now.strftime("%H:%M"), event.title());
        let mut text = event.text.trim().to_owned();
        for file in &event.files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            text.push_str(&format!(" (with {name})"));
        }
        let line = json!({"time": now.timestamp().to_string(), "from": who, "text": text});
        fs::create_dir_all(folder)?;
        let day = folder.join(format!("{}.jsonl", now.date()));
        let mut file = File::options().create(true).append(true).open(day)?;
        file.write_all(format!("{line}\n").as_bytes())?;

        let kind = self.0.entry(event.on.clone()).or_default();
        kind.count += 1;
        if let Some((cut, _)) = text.char_indices().nth(LONGEST) {
            text.truncate(cut);
            text.push('…');
            kind.cut = true;
        }
        kind.latest.push_back(format!("{who}: {text}"));
        if kind.latest.len() > SHOWN {
            kind.latest.pop_front();
        }
        Ok(())
    }

    /// What the agent reads, and how many it's about.
    pub fn text(&self) -> (String, usize) {
        let mut text = "[While you were away. None of this woke you.]\n".to_owned();
        let mut left_out = false;
        for (on, Kind { count, latest, cut }) in &self.0 {
            left_out |= *cut || latest.len() < *count;
            if latest.len() < *count {
                text.push_str(&format!("\nThe last {} of {count} for {on}:\n", latest.len()));
            } else {
                text.push('\n');
            }
            for line in latest {
                text.push_str(&format!("{line}\n"));
            }
        }
        if left_out {
            text.push_str("\nSome of it is left out. It's all in `read_missed` if you want it.\n");
        }
        (text, self.0.values().map(|kind| kind.count).sum())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Records;

    #[test]
    fn shows_the_latest_and_keeps_everything() {
        let folder = tempfile::tempdir().unwrap();
        let (run, missed) = (folder.path().join("run"), folder.path().join("missed"));
        let mut unseen = Unseen::load(&run).unwrap();
        for number in 1..=60 {
            let text = format!("hello {number}!");
            let from = Some("bee".into());
            let event = Event { on: "chat.new".into(), from, text, ..Event::default() };
            unseen.add(&missed, &event).unwrap();
        }
        let long = Event { on: "mail.new".into(), text: "é".repeat(900), ..Event::default() };
        unseen.add(&missed, &long).unwrap();
        unseen.save(&run).unwrap();

        let (text, count) = Unseen::load(&run).unwrap().text();
        assert_eq!(count, 61);
        assert!(text.contains("The last 50 of 60 for chat.new"));
        assert!(!text.contains("hello 10!") && text.contains("chat.new from bee: hello 11!"));
        assert!(text.contains("read_missed") && !text.contains(&"é".repeat(501)));

        let records = Records::new(missed);
        let day = &records.list().unwrap()[0];
        assert!(records.read(day, 1).unwrap().contains("hello 1!"));
        assert_eq!(records.search("hello 10!").unwrap().len(), 1);
    }
}
