//! A record of one chat, with one JSON object per line.

use serde_json::json;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

pub struct Transcript(File);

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
                result => return result.map(Transcript),
            }
        }
    }

    /// Saved straight away, so a crash loses nothing.
    pub fn add(&mut self, from: &str, text: &str, files: &[String]) -> io::Result<()> {
        let time = jiff::Timestamp::now().to_string();
        let mut line = json!({"time": time, "from": from, "text": text});
        if !files.is_empty() {
            line["files"] = json!(files);
        }
        self.0.write_all(format!("{line}\n").as_bytes())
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
}
