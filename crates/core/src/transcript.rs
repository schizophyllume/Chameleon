//! The full record of each chat: a file for each, with one JSON object per line.

use crate::files::{self, invalid};
use crate::oldchats::is_old;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub struct Transcript {
    file: File,
    name: String,
}

impl Transcript {
    /// Starts a new file named after the current time.
    pub fn create(folder: &Path) -> io::Result<Transcript> {
        fs::create_dir_all(folder)?;
        let now = jiff::ZonedDateTime::now().strftime("%Y-%m-%dT%H-%M-%S").to_string();
        let mut name = format!("{now}.jsonl");
        let mut number = 2;
        loop {
            match File::create_new(folder.join(&name)) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    name = format!("{now}-{number}.jsonl");
                    number += 1;
                }
                result => {
                    let name = name.trim_end_matches(".jsonl").into();
                    return result.map(|file| Transcript { file, name });
                }
            }
        }
    }

    /// Carries on with a file, or starts it.
    pub fn open(path: &Path) -> io::Result<Transcript> {
        let file = File::options().append(true).create(true).open(path)?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into();
        Ok(Transcript { file, name })
    }

    /// The file's name, without the ending.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Saved straight away, so a crash loses nothing.
    pub fn add(&mut self, from: &str, text: &str, files: &[String]) -> io::Result<()> {
        let time = jiff::Timestamp::now().to_string();
        let mut line = json!({"time": time, "from": from, "text": text});
        if !files.is_empty() {
            line["files"] = json!(files);
        }
        self.file.write_all(format!("{line}\n").as_bytes())
    }
}

const MOST_RESULTS: usize = 30;
const MOST_BYTES: usize = 60_000;

/// Every record an agent has, for looking back through.
pub struct Records(PathBuf);

impl Records {
    pub fn new(folder: PathBuf) -> Records {
        Records(folder)
    }

    /// Their names, which are when each chat started. The newest is first.
    pub fn list(&self) -> io::Result<Vec<String>> {
        let names = files::list(&self.0)?;
        let names = names.iter().filter_map(|name| name.strip_suffix(".jsonl"));
        let mut names: Vec<_> = names.map(String::from).collect();
        names.sort();
        names.reverse();
        Ok(names)
    }

    /// Each line of a record as `who: what they said`. The last can be half written.
    fn lines(&self, name: &str) -> io::Result<Vec<String>> {
        let name = format!("{}.jsonl", name.trim_end_matches(".jsonl"));
        let text = fs::read_to_string(files::child(&self.0, &name)?)?;
        let lines = text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok());
        Ok(lines
            .map(|line| {
                let part = |name: &str| line[name].as_str().unwrap_or_default().to_owned();
                format!("{}: {}", part("from"), part("text"))
            })
            .collect())
    }

    /// What's new in every record since a line of one of them, in order. Leaves out what nobody
    /// said, such as errors, and records from other apps.
    pub fn since(&self, name: &str, line: usize) -> io::Result<Vec<(String, usize, Vec<String>)>> {
        let mut names = self.list()?;
        names.retain(|one| one.as_str() >= name && !is_old(one));
        names.reverse();
        let mut new = vec![];
        for one in names {
            let lines = self.lines(&one)?;
            let count = lines.len();
            let from = if one == name { line } else { 0 };
            let quiet = |line: &String| ["tool: ", "problem: "].iter().any(|q| line.starts_with(q));
            let lines: Vec<_> = lines.into_iter().skip(from).filter(|line| !quiet(line)).collect();
            if !lines.is_empty() {
                new.push((one, count, lines));
            }
        }
        Ok(new)
    }

    /// Messages that contain every word, as `record:line: who: what they said`.
    pub fn search(&self, query: &str) -> io::Result<Vec<String>> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Err(invalid("nothing to search for"));
        }
        let mut results = vec![];
        for name in self.list()? {
            for (number, line) in self.lines(&name)?.into_iter().enumerate() {
                let lower = line.to_lowercase();
                if !words.iter().all(|word| lower.contains(word)) {
                    continue;
                }
                if results.len() == MOST_RESULTS {
                    results.push("(there's more; use more specific words)".into());
                    return Ok(results);
                }
                let short: String = line.replace('\n', " ").chars().take(300).collect();
                results.push(format!("{name}:{}: {short}", number + 1));
            }
        }
        Ok(results)
    }

    /// The last part of a record, and which line that starts at.
    pub fn end(&self, name: &str) -> io::Result<String> {
        let lines = self.lines(name)?;
        let mut size = 0;
        let fits = lines.iter().rev().take_while(|line| {
            size += line.len() + 2;
            size <= MOST_BYTES
        });
        // Always one, as below.
        let first = lines.len().saturating_sub(fits.count().max(1));
        let text = self.read(name, first + 1)?;
        Ok(if first == 0 { text } else { format!("(from line {})\n\n{text}", first + 1) })
    }

    /// One record, from a line on. Long ones come in parts.
    pub fn read(&self, name: &str, from_line: usize) -> io::Result<String> {
        let mut text = String::new();
        for (number, line) in self.lines(name)?.iter().enumerate().skip(from_line.max(1) - 1) {
            // Always one, so a very long message can't get someone stuck.
            if !text.is_empty() && text.len() + line.len() > MOST_BYTES {
                text.push_str(&format!("(there's more, from line {})", number + 1));
                break;
            }
            text.push_str(&format!("{line}\n\n"));
        }
        Ok(if text.is_empty() { "(nothing there)".into() } else { text.trim_end().into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_chats_in_one_second_get_two_files() {
        let folder = tempfile::tempdir().unwrap();
        Transcript::create(folder.path()).unwrap().add("Robin", "hi\nthere", &[]).unwrap();
        Transcript::create(folder.path()).unwrap();
        let names = crate::files::list(folder.path()).unwrap();
        assert_eq!(names.len(), 2);
        let lines: Vec<_> = names
            .iter()
            .flat_map(|name| {
                let text = fs::read_to_string(folder.path().join(name)).unwrap();
                text.lines().map(String::from).collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""text":"hi\nthere""#));
    }

    #[test]
    fn finds_and_reads_what_was_said() {
        let folder = tempfile::tempdir().unwrap();
        let records = Records::new(folder.path().into());
        assert!(records.list().unwrap().is_empty());
        let mut chat = Transcript::create(folder.path()).unwrap();
        chat.add("Robin", "Did you see\nthe owl?", &[]).unwrap();
        chat.add("Moth", "Yes! A barn owl.", &[]).unwrap();
        let name = records.list().unwrap().remove(0);
        fs::write(folder.path().join("2020-01-01T00-00-00.jsonl"), "{\"from\":\"Rob").unwrap();
        assert_eq!(records.list().unwrap(), [name.clone(), "2020-01-01T00-00-00".into()]);
        let found = records.search("OWL see").unwrap();
        assert_eq!(found, [format!("{name}:1: Robin: Did you see the owl?")]);
        assert_eq!(records.read(&name, 2).unwrap(), "Moth: Yes! A barn owl.");
        assert!(records.read("../../secret", 1).is_err());
        fs::write(folder.path().join("2020-01-01T00-00-00-old.jsonl"), "{\"from\":\"a\"}").unwrap();
        assert_eq!(records.list().unwrap().len(), 3);
        assert_eq!(records.since("", 0).unwrap().len(), 1, "old ones aren't news");
    }
}
