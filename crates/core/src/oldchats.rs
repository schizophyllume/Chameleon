//! Old chats from other apps. Knows exports from ChatGPT, Claude, Hermes and Discord, what Claude
//! Code, Codex and Hermes save, and most JSON where each message has a sender and some text. Plain text
//! comes in as it is.

use crate::files::{self, invalid};
use crate::hermes;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use serde::Deserializer as _;
use serde::de::{SeqAccess, Visitor};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

pub struct Chat {
    pub title: String,
    pub started: Timestamp,
    pub file: PathBuf,
    said: Vec<Said>,
}

struct Said {
    who: Who,
    text: String,
    time: Option<Timestamp>,
}

enum Who {
    User,
    Agent,
    Named(String),
}

/// Before anyone's worked out when it started.
struct Found {
    title: Option<String>,
    started: Option<Timestamp>,
    said: Vec<Said>,
}

impl From<hermes::Session> for Found {
    fn from(session: hermes::Session) -> Found {
        let time = |seconds: f64| Timestamp::from_millisecond((seconds * 1000.0) as i64).ok();
        let said = session.said.into_iter().filter_map(|one| {
            let text = words(&one.content);
            let who = match one.who {
                hermes::Who::User => Who::User,
                hermes::Who::Agent => Who::Agent,
                hermes::Who::Named(name) => Who::Named(name),
            };
            (!text.is_empty()).then(|| Said { who, text, time: one.time.and_then(time) })
        });
        Found { title: session.title, started: time(session.started), said: said.collect() }
    }
}

/// What apps put in a chat that nobody said.
const NOBODY: [&str; 7] = [
    "<system-reminder>",
    "<environment_context>",
    "<user_instructions>",
    "<INSTRUCTIONS>",
    "# AGENTS.md instructions",
    "<command-",
    "<local-command-",
];

/// Every chat in a file, or in all of a folder's files, always in the same order.
pub fn find(path: &Path) -> io::Result<Vec<Chat>> {
    let mut all = vec![];
    if !path.is_dir() {
        read(path, &mut all)?;
        return Ok(all);
    }
    // The rest of a Hermes profile is settings, skills and logs.
    if hermes::is_profile(path) {
        read(&path.join(hermes::DATABASE), &mut all)?;
        return Ok(all);
    }
    for name in files::list(path)? {
        let inside = path.join(name);
        let kind = fs::symlink_metadata(&inside)?;
        if kind.is_dir() {
            all.extend(find(&inside)?);
        } else if kind.is_file() {
            // Plenty of files aren't chats.
            let _ = read(&inside, &mut all);
        }
    }
    Ok(all)
}

fn read(path: &Path, all: &mut Vec<Chat>) -> io::Result<()> {
    let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let mut reader = BufReader::new(File::open(path)?);
    let mut pile = Pile::default();
    match kind.as_str() {
        "json" => {
            if reader.fill_buf()?.trim_ascii_start().starts_with(b"[") {
                // One at a time, because some are gigabytes.
                serde_json::Deserializer::from_reader(reader).deserialize_seq(&mut pile)?;
            } else {
                let whole: Value = serde_json::from_reader(reader)?;
                let inside = ["conversations", "chats", "sessions"];
                match inside.iter().find_map(|key| whole[key].as_array()) {
                    Some(list) => list.iter().for_each(|one| pile.add(one)),
                    None => pile.add(&whole),
                }
            }
        }
        "jsonl" => {
            for line in reader.split(b'\n') {
                if let Ok(value) = serde_json::from_slice(&line?) {
                    pile.add(&value);
                }
            }
        }
        "db" => pile.whole = hermes::sessions(path)?.into_iter().map(Found::from).collect(),
        "md" | "txt" => {
            let text = String::from_utf8_lossy(&fs::read(path)?).into_owned();
            let who = || Who::Named("text".into());
            let parts = text.split("\n\n").map(str::trim).filter(|part| !part.is_empty());
            let said = parts.map(|part| Said { who: who(), text: part.into(), time: None });
            let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            pile.whole.push(Found { title: Some(name), started: None, said: said.collect() });
        }
        _ => return Err(invalid("that isn't a kind of file with chats in it")),
    }
    let Pile { mut whole, title, loose } = pile;
    whole.push(Found { title, started: None, said: loose });
    for Found { title, started, said } in whole {
        let Some(first) = said.first() else { continue };
        let started = started.or_else(|| said.iter().find_map(|one| one.time));
        let title = title.unwrap_or_else(|| first.text.clone());
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        all.push(Chat {
            title: title.chars().take(80).collect(),
            started: started.map_or_else(|| date_of(path), Ok)?,
            file: path.into(),
            said,
        });
    }
    Ok(())
}

/// The date in a file's name, or when it was last changed.
fn date_of(path: &Path) -> io::Result<Timestamp> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let dates = (0..name.len()).filter_map(|at| name.get(at..at + 10)?.parse::<Date>().ok());
    let noon = dates.map(|date| date.at(12, 0, 0, 0).to_zoned_datetime(TimeZone::system())).next();
    match noon {
        Some(Ok(noon)) => Ok(noon.timestamp()),
        _ => Timestamp::try_from(fs::metadata(path)?.modified()?).map_err(io::Error::other),
    }
}

/// What a file turned out to have in it: whole chats, or the messages of one.
#[derive(Default)]
struct Pile {
    whole: Vec<Found>,
    title: Option<String>,
    loose: Vec<Said>,
}

impl Pile {
    fn add(&mut self, value: &Value) {
        if let Some(chat) = chat(value) {
            self.whole.push(chat);
        } else if let Some(said) = message(value) {
            self.loose.push(said);
        } else if value["type"] == "summary" {
            self.title = value["summary"].as_str().map(String::from);
        }
    }
}

impl<'de> Visitor<'de> for &mut Pile {
    type Value = ();

    fn expecting(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        to.write_str("a list")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<(), A::Error> {
        while let Some(value) = list.next_element::<Value>()? {
            self.add(&value);
        }
        Ok(())
    }
}

fn chat(value: &Value) -> Option<Found> {
    let said = if value["mapping"].is_object() {
        branch(value)
    } else {
        let list = ["chat_messages", "messages"].iter().find_map(|key| value[key].as_array())?;
        list.iter().filter_map(message).collect()
    };
    let title = [&value["title"], &value["name"], &value["channel"]["name"]];
    let title = title.into_iter().filter_map(Value::as_str).find(|title| !title.is_empty());
    Some(Found { title: title.map(String::from), started: time_of(value), said })
}

/// ChatGPT keeps every version of an edited chat. This is the one that was on screen.
fn branch(value: &Value) -> Vec<Said> {
    let all = &value["mapping"];
    let mut said = vec![];
    let mut at = value["current_node"].as_str();
    // Never more than there are, in case they go in circles.
    for _ in 0..all.as_object().map_or(0, |all| all.len()) {
        let Some(node) = at.map(|id| &all[id]) else { break };
        let kind = node["message"]["content"]["content_type"].as_str().unwrap_or_default();
        let hidden = node["message"]["metadata"]["is_visually_hidden_from_conversation"] == true;
        if !hidden && ["text", "multimodal_text"].contains(&kind) {
            said.extend(message(&node["message"]));
        }
        at = node["parent"].as_str();
    }
    said.reverse();
    said
}

/// None if it's something nobody said, such as a tool's answer.
fn message(value: &Value) -> Option<Said> {
    if value["isMeta"] == true || value["isSidechain"] == true {
        return None;
    }
    let inner = [&value["message"], &value["payload"]].into_iter().find(|inner| inner.is_object());
    let inner = inner.unwrap_or(value);
    let author = &inner["author"];
    let who = [&inner["role"], &inner["sender"], &inner["from"], &author["role"], &author["name"]]
        .into_iter()
        .chain([author, &inner["user"], &inner["username"]])
        .find_map(Value::as_str)?;
    let who = match who.to_lowercase().as_str() {
        "user" | "human" => Who::User,
        "assistant" | "model" | "ai" => Who::Agent,
        "system" | "developer" | "tool" | "function" | "problem" => return None,
        _ => Who::Named(who.into()),
    };
    let text = [&inner["content"], &inner["text"]].into_iter().map(words);
    let text = text.into_iter().find(|text| !text.is_empty())?;
    Some(Said { who, text, time: time_of(inner).or_else(|| time_of(value)) })
}

fn words(content: &Value) -> String {
    let said = |text: &str| {
        let text = text.trim();
        let nobody = NOBODY.iter().any(|start| text.starts_with(start));
        if nobody { String::new() } else { text.to_owned() }
    };
    match content {
        Value::String(text) => said(text),
        Value::Array(parts) => {
            let parts = parts.iter().map(|part| match part {
                Value::String(text) => said(text),
                _ if part["type"].as_str().is_none_or(|kind| kind.contains("text")) => {
                    said(part["text"].as_str().unwrap_or_default())
                }
                _ => String::new(),
            });
            parts.filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
        }
        Value::Object(_) => words(&content["parts"]),
        _ => String::new(),
    }
}

fn time_of(value: &Value) -> Option<Timestamp> {
    let keys = ["create_time", "created_at", "started_at", "timestamp", "time", "date"];
    keys.iter().find_map(|key| match &value[key] {
        Value::String(text) => text.parse().ok().or_else(|| {
            let plain: DateTime = text.parse().ok()?;
            Some(plain.to_zoned_datetime(TimeZone::UTC).ok()?.timestamp())
        }),
        Value::Number(number) => {
            let number = number.as_f64()?;
            // Some count in milliseconds.
            let ms = if number > 1e11 { number } else { number * 1000.0 };
            Timestamp::from_millisecond(ms as i64).ok()
        }
        _ => None,
    })
}

impl Chat {
    pub fn messages(&self) -> usize {
        self.said.len()
    }

    pub fn day(&self) -> Date {
        self.local().date()
    }

    fn local(&self) -> ZonedDateTime {
        self.started.to_zoned_datetime(TimeZone::system())
    }

    /// Puts it with an agent's records. False if it's already there.
    pub fn save(&self, records: &Path, user: &str, agent: &str) -> io::Result<bool> {
        let file = self.file.file_name().unwrap_or_default().to_string_lossy();
        let about = format!("\"{}\", brought in from {file}", self.title);
        let mut text = format!(
            "{}\n",
            json!({"time": self.started.to_string(), "from": "chat", "text": about})
        );
        for Said { who, text: words, time } in &self.said {
            let from = match who {
                Who::User => user,
                Who::Agent => agent,
                Who::Named(name) => name,
            };
            text.push_str(&format!(
                "{}\n",
                json!({"time": time.map(|time| time.to_string()), "from": from, "text": words})
            ));
        }
        fs::create_dir_all(records)?;
        let start = format!("{}{OLD}", self.local().strftime("%Y-%m-%dT%H-%M-%S"));
        let mut path = records.join(format!("{start}.jsonl"));
        let mut number = 2;
        while path.exists() {
            if fs::read(&path)? == text.as_bytes() {
                return Ok(false);
            }
            path = records.join(format!("{start}-{number}.jsonl"));
            number += 1;
        }
        files::write(&path, &text)?;
        Ok(true)
    }
}

/// In the name of every record that was brought in.
const OLD: &str = "-old";

/// Whether a record was brought in from another app.
pub fn is_old(record: &str) -> bool {
    record.contains(OLD)
}

/// Numbers from 1, such as `1, 4-9`, or `all`. Returns them from 0.
pub fn pick(which: &str, count: usize) -> io::Result<Vec<usize>> {
    if which.trim() == "all" {
        return Ok((0..count).collect());
    }
    let mut picked = vec![];
    for part in which.split(',').map(str::trim).filter(|part| !part.is_empty()) {
        let (from, to) = part.split_once('-').unwrap_or((part, part));
        match (from.trim().parse::<usize>(), to.trim().parse::<usize>()) {
            (Ok(from), Ok(to)) if from >= 1 && from <= to && to <= count => {
                picked.extend(from - 1..to);
            }
            _ => return Err(invalid(format!("\"{part}\" isn't one of the {count}"))),
        }
    }
    picked.sort();
    picked.dedup();
    if picked.is_empty() { Err(invalid("say which ones")) } else { Ok(picked) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Records;

    fn found(name: &str, contents: &str) -> Vec<Chat> {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(name), contents).unwrap();
        find(folder.path()).unwrap()
    }

    fn say(chat: &Chat) -> String {
        let folder = tempfile::tempdir().unwrap();
        assert!(chat.save(folder.path(), "Robin", "Moth").unwrap());
        assert!(!chat.save(folder.path(), "Robin", "Moth").unwrap(), "only once");
        let records = Records::new(folder.path().into());
        records.read(&records.list().unwrap()[0], 2).unwrap()
    }

    #[test]
    fn reads_chatgpt() {
        let node = |id: &str, parent: &str, role: &str, text: &str| {
            json!({"id": id, "parent": parent, "message": {"author": {"role": role},
                "create_time": 1709632801.5, "content": {"content_type": "text", "parts": [text]}}})
        };
        let chats = json!([{"title": "Owls", "create_time": 1709632800.0, "current_node": "d",
            "mapping": {"a": node("a", "", "system", "secret"), "b": node("b", "a", "user", "hoot?"),
                "c": node("c", "b", "assistant", "an old answer"),
                "d": node("d", "b", "assistant", "Hoot!")}}]);
        let chats = found("conversations.json", &chats.to_string());
        assert_eq!((chats.len(), chats[0].title.as_str()), (1, "Owls"));
        assert_eq!(chats[0].started.as_second(), 1709632800);
        assert_eq!(say(&chats[0]), "Robin: hoot?\n\nMoth: Hoot!");
    }

    #[test]
    fn reads_claude_and_claude_code() {
        let chats = json!([{"name": "Pond", "created_at": "2025-01-02T03:04:05.123456Z",
            "chat_messages": [{"sender": "human", "text": "hi", "content": []},
                {"sender": "assistant", "text": "raw", "content": [{"type": "thinking",
                    "thinking": "hm"}, {"type": "text", "text": "Hello."}]}]}, {"name": "Empty",
            "chat_messages": []}]);
        let chats = found("conversations.json", &chats.to_string());
        assert_eq!(chats.len(), 1, "empty ones are left out");
        assert_eq!(say(&chats[0]), "Robin: hi\n\nMoth: Hello.");

        let time = "2026-05-06T07:08:09.000Z";
        let lines = [
            json!({"type": "summary", "summary": "Fixing the pond"}),
            json!({"type": "user", "timestamp": time, "message": {"role": "user", "content":
                [{"type": "text", "text": "<system-reminder>x"}, {"type": "text", "text": "go"}]}}),
            json!({"type": "assistant", "timestamp": time, "message": {"role": "assistant",
                "content": [{"type": "tool_use", "name": "Bash"}]}}),
            json!({"type": "user", "timestamp": time, "message": {"role": "user", "content":
                [{"type": "tool_result", "content": "ok"}]}}),
            json!({"type": "assistant", "timestamp": time, "message": {"role": "assistant",
                "content": [{"type": "text", "text": "Done."}]}}),
        ];
        let chats = found("a.jsonl", &lines.map(|line| line.to_string()).join("\n"));
        assert_eq!((chats.len(), chats[0].title.as_str()), (1, "Fixing the pond"));
        assert_eq!(chats[0].started.to_string(), "2026-05-06T07:08:09Z");
        assert_eq!(say(&chats[0]), "Robin: go\n\nMoth: Done.");
    }

    #[test]
    fn reads_codex_hermes_discord_and_text() {
        let codex = json!({"timestamp": "2026-05-06T07:08:09Z", "type": "response_item",
            "payload": {"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "hey"}]}});
        assert_eq!(say(&found("rollout.jsonl", &codex.to_string())[0]), "Robin: hey");

        let hermes = json!({"id": "x", "title": null, "started_at": 1770000000.5, "messages":
            [{"role": "user", "content": "one"}, {"role": "tool", "content": "no"}]});
        let two = format!("{hermes}\n{hermes}\n");
        let chats = found("sessions.jsonl", &two);
        assert_eq!((chats.len(), chats[0].title.as_str()), (2, "one"));

        let discord = json!({"channel": {"name": "garden"}, "messages": [{"content": "hi",
            "timestamp": "2024-01-01T00:00:00+00:00", "author": {"name": "Fern"}}]});
        assert_eq!(say(&found("garden.json", &discord.to_string())[0]), "Fern: hi");

        let text = found("diary 2023-04-05.md", "First.\n\nSecond.\n");
        assert_eq!(text[0].day().to_string(), "2023-04-05");
        assert_eq!(say(&text[0]), "text: First.\n\ntext: Second.");
        assert!(found("settings.json", "{\"theme\": \"dark\"}").is_empty());
    }

    #[test]
    fn reads_a_hermes_profile() {
        let folder = tempfile::tempdir().unwrap();
        hermes::tests::profile(folder.path());
        fs::write(folder.path().join("SOUL.md"), "Not a chat.").unwrap();
        let chats = find(folder.path()).unwrap();
        assert_eq!((chats.len(), chats[0].title.as_str()), (1, "discord: Moss"));
        assert_eq!(chats[0].started.as_millisecond(), 1770000000500);
        let said = "Robin: hi\n\nyou\n\nMoth: Hello.\n\nRobin: wait!";
        assert!(say(&chats[0]).starts_with(said), "{}", say(&chats[0]));
        assert!(say(&chats[0]).contains("Robin: look"));
    }

    #[test]
    fn picks_by_number() {
        assert_eq!(pick("2, 4-5,4", 5).unwrap(), [1, 3, 4]);
        assert_eq!(pick("all", 2).unwrap(), [0, 1]);
        assert!(pick("0", 5).is_err() && pick("6", 5).is_err() && pick("", 5).is_err());
    }
}
