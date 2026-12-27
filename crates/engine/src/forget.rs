//! Deleting the engines' own copies of chats that were kept.

use crate::{Event, Launch, Message, Protocol, Step, models};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Only the files with these IDs. `claude purge` works by project, and can take one of the
/// user's with it.
pub fn claude(ids: &[String]) -> io::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let own = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    let folder = own.or_else(|| Some(std::env::home_dir()?.join(".claude")));
    folder.map_or(Ok(()), |folder| claude_in(&folder.join("projects"), ids))
}

fn claude_in(projects: &Path, ids: &[String]) -> io::Result<()> {
    let projects = match fs::read_dir(projects) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        projects => projects?,
    };
    let is_id =
        |id: &&String| id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    for project in projects {
        let project = project?.path();
        for id in ids.iter().filter(is_id) {
            let (chat, more) = (project.join(format!("{id}.jsonl")), project.join(id));
            if chat.is_file() {
                fs::remove_file(chat)?;
            }
            if more.is_dir() {
                fs::remove_dir_all(more)?;
            }
        }
    }
    Ok(())
}

pub async fn codex(ids: Vec<String>, folder: &Path) -> io::Result<()> {
    let launch = Launch {
        program: "codex".into(),
        args: vec!["app-server".into()],
        cwd: folder.into(),
        ..Launch::default()
    };
    models::finish(launch, Box::new(Codex(ids))).await
}

/// Deletes one after another. One that's already gone isn't a problem.
struct Codex(Vec<String>);

impl Protocol for Codex {
    fn start(&mut self) -> Step {
        Step::send(json!({"id": 1, "method": "initialize", "params":
            {"clientInfo": {"name": "chameleon", "version": env!("CARGO_PKG_VERSION")}}}))
    }

    fn prompt(&mut self, _message: &Message) -> Step {
        Step::default()
    }

    fn stop(&mut self) -> Step {
        Step::default()
    }

    fn receive(&mut self, message: &Value) -> Step {
        let first = message["id"] == 1;
        if !first && message["id"] != 2 {
            return Step::default();
        }
        let mut send = vec![];
        if first {
            send.push(json!({"method": "initialized"}));
        }
        let Some(id) = self.0.pop() else { return Step { send, events: vec![Event::Done] } };
        send.push(json!({"id": 2, "method": "thread/delete", "params": {"threadId": id}}));
        Step { send, events: vec![] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_only_the_chats_it_was_given() {
        let folder = std::env::temp_dir().join(format!("chameleon-forget-{}", std::process::id()));
        let project = folder.join("a-project");
        let (ours, theirs) = ("0".repeat(36), "1".repeat(36));
        fs::create_dir_all(project.join(&ours)).unwrap();
        for id in [&ours, &theirs] {
            fs::write(project.join(format!("{id}.jsonl")), "").unwrap();
        }
        claude_in(&folder, &[ours, "../a-project".into(), String::new()]).unwrap();
        let left: Vec<_> =
            fs::read_dir(&project).unwrap().map(|f| f.unwrap().file_name()).collect();
        assert_eq!(left, [format!("{theirs}.jsonl").as_str()]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn deletes_one_codex_chat_after_another() {
        let mut codex = Codex(vec!["b".into(), "a".into()]);
        codex.start();
        let step = codex.receive(&json!({"id": 1, "result": {}}));
        assert_eq!(step.send[1]["params"]["threadId"], "a");
        let step = codex.receive(&json!({"id": 2, "error": {"message": "gone"}}));
        assert_eq!(step.send[0]["params"]["threadId"], "b");
        assert_eq!(codex.receive(&json!({"id": 2, "result": {}})).events, [Event::Done]);
    }
}
