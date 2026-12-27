//! Chats from Hermes, straight from its database. Its own export stops at 20,000 messages.

use crate::files;
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;

pub const DATABASE: &str = "state.db";
/// Before anything that isn't plain text.
const JSON: &str = "\0json:";
const ORIGIN: &str = "Gateway message origin (JSON data";
const LATE: &str = "[OUT-OF-BAND USER MESSAGE ";
const LATE_END: &str = "[/OUT-OF-BAND USER MESSAGE]";
/// Labels it puts in brackets, where a name could be.
const LABELS: [&str; 6] =
    ["The user", "Image", "screenshot", "Messages prefixed", "Context", "Recent"];

pub struct Session {
    pub title: Option<String>,
    /// Seconds since 1970, like every time here.
    pub started: f64,
    pub said: Vec<Said>,
}

pub struct Said {
    pub who: Who,
    pub content: Value,
    pub time: Option<f64>,
}

#[derive(Debug, PartialEq)]
pub enum Who {
    User,
    Agent,
    /// Someone else, in a group.
    Named(String),
}

/// Whether a folder is a Hermes profile.
pub fn is_profile(folder: &Path) -> bool {
    open(&folder.join(DATABASE)).is_ok()
}

/// The skills that didn't come with Hermes, by where they are in the profile.
pub fn own_skills(profile: &Path) -> io::Result<Vec<String>> {
    let skills = profile.join("skills");
    let came = files::read(&skills.join(".bundled_manifest"))?;
    let came: Vec<_> = came.lines().filter_map(|line| line.split(':').next()).collect();
    let mut own = vec![];
    let mut left = files::list(&skills)?;
    while let Some(name) = left.pop() {
        let folder = skills.join(&name);
        if folder.join("SKILL.md").is_file() {
            if !came.contains(&name.rsplit('/').next().unwrap_or_default()) {
                own.push(format!("skills/{name}"));
            }
        } else if folder.is_dir() && !folder.is_symlink() {
            left.extend(files::list(&folder)?.into_iter().map(|inside| format!("{name}/{inside}")));
        }
    }
    own.sort();
    Ok(own)
}

fn open(file: &Path) -> io::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let database = Connection::open_with_flags(file, flags).map_err(io::Error::other)?;
    let tables = "SELECT count(*) FROM sqlite_master WHERE name IN ('sessions', 'messages')";
    match database.query_row(tables, [], |row| row.get(0)) {
        Ok(2) => Ok(database),
        Ok(_) => Err(io::Error::other("that database isn't from Hermes")),
        Err(error) => Err(io::Error::other(error)),
    }
}

/// Every chat, oldest first.
pub fn sessions(file: &Path) -> io::Result<Vec<Session>> {
    read(&open(file)?).map_err(|error| io::Error::other(format!("{}: {error}", file.display())))
}

fn read(database: &Connection) -> rusqlite::Result<Vec<Session>> {
    let columns = |table: &str| -> rusqlite::Result<BTreeSet<String>> {
        let mut columns = database.prepare(&format!("PRAGMA table_info({table})"))?;
        columns.query_map([], |row| row.get(1))?.collect()
    };
    let (sessions, messages) = (columns("sessions")?, columns("messages")?);
    // Older versions have fewer.
    let or = |columns: &BTreeSet<String>, name: &'static str, other: &'static str| {
        if columns.contains(name) { name } else { other }
    };
    let active = or(&messages, "active", "1");
    let order = match messages.contains("display_order") {
        true => "coalesce(display_order, id)",
        false => "id",
    };
    // A message that was kept through a compaction is there more than once, in the same place.
    let mut find = database.prepare(&format!(
        "SELECT role, content, timestamp FROM (
            SELECT *, {order} AS place, row_number() OVER
                (PARTITION BY {order} ORDER BY {active} DESC, id DESC) AS copy
            FROM messages WHERE session_id = ?1 AND ({active} = 1 OR {compacted} = 1)
        ) WHERE copy = 1 AND role IN ('user', 'assistant') AND content <> ''
            AND coalesce({kind}, 'steer') = 'steer' AND coalesce({summary}, 0) = 0
        ORDER BY place",
        compacted = or(&messages, "compacted", "0"),
        kind = or(&messages, "display_kind", "NULL"),
        summary = or(&messages, "_compressed_summary", "0"),
    ))?;
    let all = format!(
        "SELECT id, {}, {}, started_at FROM sessions ORDER BY started_at",
        or(&sessions, "title", "NULL"),
        or(&sessions, "source", "NULL"),
    );
    let mut all = database.prepare(&all)?;
    let mut all = all.query([])?;
    let mut found = vec![];
    while let Some(row) = all.next()? {
        let id: String = row.get(0)?;
        let said = find.query_map([id], said)?;
        let said = said.filter_map(Result::transpose).collect::<rusqlite::Result<_>>()?;
        found.push(Session { title: title(row.get(1)?, row.get(2)?), started: row.get(3)?, said });
    }
    Ok(found)
}

/// Says where it was, so timed jobs and helpers' chats can be told from the rest.
fn title(title: Option<String>, source: Option<String>) -> Option<String> {
    let source = source.filter(|source| !source.is_empty());
    match (title.filter(|title| !title.trim().is_empty()), source) {
        (Some(title), Some(source)) => Some(format!("{source}: {title}")),
        (title, source) => title.or(source),
    }
}

/// None if nobody said it.
fn said(row: &Row) -> rusqlite::Result<Option<Said>> {
    let (role, content, time): (String, String, Option<f64>) =
        (row.get(0)?, row.get(1)?, row.get(2)?);
    if content.trim_start().starts_with("[CONTEXT COMPACTION") {
        return Ok(None);
    }
    let whole = content.strip_prefix(JSON).and_then(|json| serde_json::from_str(json).ok());
    let (who, content) = match whole {
        _ if role == "assistant" => (Who::Agent, whole.unwrap_or(Value::String(content))),
        Some(parts) => (Who::User, parts),
        None => {
            let (who, words) = speaker(&unwrap(&content));
            (who, Value::String(words))
        }
    };
    Ok(Some(Said { who, content, time }))
}

/// Without what Hermes wraps around a message for the agent.
fn unwrap(text: &str) -> String {
    let text = text.replace(LATE_END, "");
    let mut kept: Vec<&str> = vec![];
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with(ORIGIN) {
            lines.next_if(|line| line.starts_with('{'));
            lines.next_if(|line| line.starts_with("Do not guess "));
        } else if !line.starts_with("[Triggering message id: ")
            && !(line.starts_with(LATE) && line.ends_with(']'))
        {
            kept.push(line);
            continue;
        }
        while lines.next_if(|line| line.is_empty()).is_some() {}
    }
    kept.join("\n").trim().to_owned()
}

/// In a group, messages start with a name in brackets, after anything they answer.
fn speaker(text: &str) -> (Who, String) {
    const NEW: &str = "\n[New message]\n";
    const ANSWERED: &str = "\"]\n\n";
    let at = match (text.rfind(NEW), text.find(ANSWERED)) {
        (Some(at), _) => at + NEW.len(),
        (None, Some(at)) if text.starts_with("[Replying to") => at + ANSWERED.len(),
        _ => 0,
    };
    let (before, rest) = text.split_at(at);
    match name(rest) {
        Some((name, said)) => (Who::Named(name.into()), format!("{before}{said}").trim().into()),
        None => (Who::User, text.into()),
    }
}

/// `[Fern [bot]] hello` as `Fern [bot]` and `hello`.
fn name(text: &str) -> Option<(&str, &str)> {
    let inside = text.strip_prefix('[')?;
    let mut deep = 0;
    let end = inside.char_indices().take(60).find_map(|(at, c)| match c {
        ']' if deep == 0 => Some(at),
        ']' => {
            deep -= 1;
            None
        }
        '[' => {
            deep += 1;
            None
        }
        _ => None,
    })?;
    let (name, said) = (&inside[..end], &inside[end + 1..]);
    let is_name = !name.is_empty()
        && !name.contains([':', '\n'])
        && !LABELS.iter().any(|label| name.starts_with(label))
        && (said.is_empty() || said.starts_with([' ', '\n']));
    is_name.then_some((name, said))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A profile with a chat in it.
    pub fn profile(folder: &Path) {
        let database = Connection::open(folder.join(DATABASE)).unwrap();
        let tables = "CREATE TABLE sessions (id TEXT, title TEXT, source TEXT, started_at REAL);
            CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT,
                content TEXT, timestamp REAL, active INTEGER, compacted INTEGER,
                display_order INTEGER, display_kind TEXT, _compressed_summary INTEGER);
            INSERT INTO sessions VALUES ('a', 'Moss', 'discord', 1770000000.5), ('b', NULL, 'cron', 1);";
        database.execute_batch(tables).unwrap();
        let late = format!(
            "{LATE}— not a new delivery]\n{ORIGIN}):\n{{\"id\": 1}}\nDo not guess a reply.\n\nwait!\n{LATE_END}"
        );
        type Written<'a> = (&'a str, &'a str, u8, u8, u8, Option<&'a str>, u8);
        let rows: [Written; 11] = [
            (
                "user",
                "[Triggering message id: `9` — use it.]\n\n[Robin] hi\n\nyou",
                0,
                1,
                1,
                None,
                0,
            ),
            ("user", "[Robin] hi\n\nyou", 1, 0, 1, None, 0),
            ("assistant", "Hello.", 1, 0, 2, None, 0),
            ("user", "taken back", 0, 0, 3, None, 0),
            ("tool", "KEY=1", 1, 0, 4, None, 0),
            ("user", "a job ended", 1, 0, 5, Some("internal_notification"), 0),
            ("assistant", "What was said so far", 1, 0, 6, None, 1),
            ("user", &late, 1, 0, 7, Some("steer"), 0),
            ("user", "[Replying to: \"Hello.\"]\n\n[newt [bot]] hey", 1, 0, 8, None, 0),
            ("user", "\0json:[{\"type\": \"text\", \"text\": \"look\"}]", 1, 0, 9, None, 0),
            ("user", "[Image attached at: /x]", 1, 0, 10, None, 0),
        ];
        for row in rows {
            let add = "INSERT INTO messages (session_id, timestamp, role, content, active,
                compacted, display_order, display_kind, _compressed_summary)
                VALUES ('a', 1770000001, ?, ?, ?, ?, ?, ?, ?)";
            // A NUL ends text in SQL, but not in a value.
            database.execute(add, row).unwrap();
        }
    }

    #[test]
    fn reads_what_was_said_and_by_whom() {
        let folder = tempfile::tempdir().unwrap();
        assert!(!is_profile(folder.path()));
        profile(folder.path());
        assert!(is_profile(folder.path()));
        let all = sessions(&folder.path().join(DATABASE)).unwrap();
        assert_eq!((all[0].title.as_deref(), all[0].said.len()), (Some("cron"), 0));
        assert_eq!(all[1].title.as_deref(), Some("discord: Moss"));
        let named = |name: &str| Who::Named(name.into());
        let expected = [
            (named("Robin"), "hi\n\nyou"),
            (Who::Agent, "Hello."),
            (Who::User, "wait!"),
            (named("newt [bot]"), "[Replying to: \"Hello.\"]\n\n hey"),
            (Who::User, ""),
            (Who::User, "[Image attached at: /x]"),
        ];
        let said = all[1].said.iter().map(|one| (&one.who, one.content.as_str().unwrap_or("")));
        assert!(said.eq(expected.iter().map(|(who, text)| (who, *text))));
    }

    #[test]
    fn knows_which_skills_are_their_own() {
        let folder = tempfile::tempdir().unwrap();
        use std::fs;
        assert!(own_skills(folder.path()).unwrap().is_empty(), "no skills at all");
        for name in ["media/gifs", "media/frog-songs", "pond"] {
            let skill = folder.path().join("skills").join(name);
            fs::create_dir_all(skill.join("references")).unwrap();
            fs::write(skill.join("SKILL.md"), "").unwrap();
        }
        fs::write(folder.path().join("skills/.bundled_manifest"), "gifs:abc\nmaps:def\n").unwrap();
        assert_eq!(own_skills(folder.path()).unwrap(), ["skills/media/frog-songs", "skills/pond"]);
    }

    #[test]
    fn reads_an_older_database() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(DATABASE);
        let old = "CREATE TABLE sessions (id TEXT, started_at REAL);
            CREATE TABLE messages (id INTEGER, session_id TEXT, role TEXT, content TEXT, timestamp REAL);
            INSERT INTO sessions VALUES ('a', 1);
            INSERT INTO messages VALUES (1, 'a', 'user', 'hi', 1), (2, 'a', 'assistant', 'yes?', 2);";
        Connection::open(&file).unwrap().execute_batch(old).unwrap();
        assert_eq!(sessions(&file).unwrap()[0].said.len(), 2);
    }
}
