//! The agent's tools, as an MCP server: memory, keepsakes, files and the shell.
//!
//! Every engine speaks MCP, so one version works for all of them, and "ask first" means the
//! same thing everywhere.

use crate::agent::{Agent, Command};
use chameleon_core::access::Change;
use chameleon_core::files::{self, invalid};
use chameleon_core::keepsakes::NewKeepsake;
use chameleon_core::profile::Profile;
use chameleon_engine::Image;
use serde_json::{Value, json};
use std::io;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

const PROTOCOLS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Answers requests until the engine goes away. They can overlap, because a question to the
/// user can take a while.
pub async fn serve(
    agent: Arc<Agent>,
    input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let (sender, mut answers) = mpsc::unbounded_channel::<Value>();
    let mut lines = input.split(b'\n');
    // Dropped at the end, which also drops any question that's still waiting.
    let mut requests = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            line = lines.next_segment() => {
                let Some(line) = line? else { return Ok(()) };
                if line.trim_ascii().is_empty() {
                    continue;
                }
                let (agent, sender) = (agent.clone(), sender.clone());
                requests.spawn(async move {
                    let answer = match serde_json::from_slice(&line) {
                        Ok(request) => answer(&agent, &request).await,
                        Err(_) => Some(json!({"jsonrpc": "2.0", "id": null,
                            "error": {"code": -32700, "message": "not JSON"}})),
                    };
                    if let Some(answer) = answer {
                        let _ = sender.send(answer);
                    }
                });
            }
            Some(answer) = answers.recv() => {
                output.write_all(format!("{answer}\n").as_bytes()).await?;
                output.flush().await?;
            }
            Some(_) = requests.join_next() => {}
        }
    }
}

async fn answer(agent: &Agent, request: &Value) -> Option<Value> {
    // Notifications have no ID and need no answer.
    let id = request.get("id")?;
    let params = &request["params"];
    let failed = |error: io::Error| json!({"content": [text(error.to_string())], "isError": true});
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let wanted = params["protocolVersion"].as_str().unwrap_or_default();
            let version = PROTOCOLS.iter().find(|v| **v == wanted).unwrap_or(&PROTOCOLS[0]);
            json!({"protocolVersion": version, "capabilities": {"tools": {}},
                "serverInfo": {"name": "chameleon", "version": env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        // The profile is read every time, so taking access away works straight away.
        "tools/list" => match agent.profile() {
            Ok(profile) => json!({"tools": Tools { agent, profile }.list()}),
            Err(error) => {
                return Some(json!({"jsonrpc": "2.0", "id": id, "error":
                    {"code": -32603, "message": error.to_string()}}));
            }
        },
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let called = match agent.profile() {
                Ok(profile) => Tools { agent, profile }.call(name, &params["arguments"]).await,
                Err(error) => Err(error),
            };
            called.map_or_else(failed, |content| json!({"content": content}))
        }
        method => {
            return Some(json!({"jsonrpc": "2.0", "id": id, "error":
                {"code": -32601, "message": format!("no method called {method}")}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

struct Tools<'a> {
    agent: &'a Agent,
    profile: Profile,
}

impl Tools<'_> {
    fn list(&self) -> Vec<Value> {
        let mut tools = vec![];
        if let Some(memory) = self.profile.memory() {
            let mut remember = vec![("text", "What to remember", true)];
            let mut revise = vec![
                ("old", "The exact text to change", true),
                ("new", "What to put there. Leave it empty to forget the old text.", true),
            ];
            if memory.has_archive() {
                let file = (
                    "archive_file",
                    "Use this file in the archive, such as \"garden\", instead of your main memory",
                    false,
                );
                remember.push(file);
                revise.push(file);
            }
            tools.push(tool(
                "remember",
                "Add something to your memory. It's saved right away.",
                &remember,
            ));
            tools.push(tool(
                "revise_memory",
                "Change or remove something in your memory.",
                &revise,
            ));
            if memory.has_archive() {
                tools.push(tool(
                    "search_archive",
                    "Find lines in your archive that contain every one of these words.",
                    &[("words", "Words to look for", true)],
                ));
                tools.push(tool(
                    "read_archive",
                    "Read a file in your archive. Without a file, lists them all.",
                    &[("file", "The file's name", false)],
                ));
            }
        }
        if self.profile.settings.keepsakes {
            tools.push(tool(
                "keep",
                "Put something in your keepsakes: a picture you were given, a moment, a letter.",
                &[
                    ("title", "A short title", true),
                    ("why", "Why it matters to you", true),
                    ("who", "Who was there or who it's from", false),
                    ("text", "Words to keep, exactly as they are", false),
                    ("file", "The name of a file you were given in this chat", false),
                ],
            ));
            tools.push(tool("list_keepsakes", "See everything in your keepsakes.", &[]));
            tools.push(tool(
                "open_keepsake",
                "Look at one of your keepsakes again, pictures included.",
                &[("name", "Its name from list_keepsakes", true)],
            ));
        }
        let access = &self.profile.settings.access;
        if !access.folders.is_empty() {
            let path = ("path", "Relative to your first folder, or a full path", true);
            tools.push(tool("list_folder", "See what's in one of the user's folders.", &[path]));
            tools.push(tool(
                "read_file",
                "Read a text file, or look at a picture.",
                &[path, ("from_line", "Start from this line of a long file", false)],
            ));
            tools.push(tool(
                "write_file",
                "Create a file, or replace everything in it.",
                &[path, ("text", "Everything the file should say", true)],
            ));
            tools.push(tool(
                "edit_file",
                "Change part of a file.",
                &[
                    path,
                    ("old", "The exact text to change. It has to be there exactly once.", true),
                    ("new", "What to put there", true),
                ],
            ));
        }
        if access.shell {
            let shell = if cfg!(windows) { "PowerShell" } else { "bash" };
            let about = format!(
                "Run a command in {shell} on the user's computer. It gets 10 minutes, and \
                 anything it leaves running is stopped when it ends."
            );
            tools.push(tool("run_command", &about, &[("command", "The command", true)]));
        }
        tools
    }

    /// Makes a change to the user's files, once they've said yes if they want to be asked.
    async fn change(&self, change: Change) -> io::Result<()> {
        if self.profile.settings.access.ask {
            self.agent.ask(change.summary.clone()).await?;
        }
        let summary = change.summary.lines().next().unwrap_or_default().to_owned();
        {
            let _changing = self.agent.changing.lock().await;
            change.make()?;
        }
        self.agent.send(Command::Did(summary));
        Ok(())
    }

    async fn run(&self, command: &str) -> io::Result<String> {
        let access = &self.profile.settings.access;
        if !access.shell {
            return Err(invalid("you can't run commands"));
        }
        if access.ask {
            self.agent.ask(format!("run a command\n{command}")).await?;
        }
        self.agent.send(Command::Did(format!("run: {command}")));
        let home = std::env::home_dir();
        let folder = access.folders.first().cloned().or(home);
        let folder = folder.ok_or_else(|| invalid("there's no folder to run it in"))?;
        self.agent.shell(command, &folder).await
    }

    async fn call(&self, name: &str, arguments: &Value) -> io::Result<Vec<Value>> {
        let access = &self.profile.settings.access;
        let optional = |key: &str| arguments[key].as_str().filter(|value| !value.is_empty());
        let required = |key: &str| {
            arguments[key].as_str().ok_or_else(|| invalid(format!("\"{key}\" is missing")))
        };
        let memory = || self.profile.memory().ok_or_else(|| invalid("you have no memory folder"));
        let keepsakes =
            || self.profile.keepsakes().ok_or_else(|| invalid("you have no keepsakes folder"));
        let lines = |lines: Vec<String>, empty: &str| {
            vec![text(if lines.is_empty() { empty.into() } else { lines.join("\n") })]
        };
        // These can wait for the user, so they don't hold the lock below while they do.
        match name {
            "write_file" => {
                self.change(access.write(required("path")?, required("text")?)?).await?;
                return Ok(vec![text("saved")]);
            }
            "edit_file" => {
                let change = access.edit(required("path")?, required("old")?, required("new")?)?;
                self.change(change).await?;
                return Ok(vec![text("saved")]);
            }
            "run_command" => return Ok(vec![text(self.run(required("command")?).await?)]),
            _ => {}
        }
        let _changing = self.agent.changing.lock().await;
        Ok(match name {
            "list_folder" => lines(access.list(required("path")?)?, "it's empty"),
            "read_file" => {
                let path = required("path")?;
                match picture(&access.file(path)?)? {
                    Some(picture) => vec![picture],
                    None => {
                        let line = optional("from_line").map_or(Ok(1), str::parse);
                        let line = line.map_err(|_| invalid("\"from_line\" isn't a number"))?;
                        vec![text(access.read(path, line)?)]
                    }
                }
            }
            "remember" => {
                memory()?.add(optional("archive_file"), required("text")?)?;
                vec![text("saved")]
            }
            "revise_memory" => {
                memory()?.revise(optional("archive_file"), required("old")?, required("new")?)?;
                vec![text("saved")]
            }
            "search_archive" => lines(memory()?.search(required("words")?)?, "nothing found"),
            "read_archive" => match optional("file") {
                Some(file) => vec![text(memory()?.read(Some(file))?)],
                None => lines(memory()?.archive_files()?, "the archive is empty"),
            },
            "keep" => {
                let file = optional("file").map(|file| files::child(&self.agent.received(), file));
                let file = file.transpose()?;
                if file.as_ref().is_some_and(|file| !file.is_file()) {
                    let given = files::list(&self.agent.received())?.join(", ");
                    let given = if given.is_empty() { "none".into() } else { given };
                    return Err(invalid(format!("no such file. Files you were given: {given}")));
                }
                let name = keepsakes()?.keep(NewKeepsake {
                    title: required("title")?,
                    why: required("why")?,
                    who: optional("who"),
                    text: optional("text"),
                    file: file.as_deref(),
                })?;
                vec![text(format!("kept as {name}"))]
            }
            "list_keepsakes" => {
                let all = keepsakes()?.list()?;
                let all = all.into_iter().map(|(name, title)| format!("{name}: {title}"));
                lines(all.collect(), "nothing yet")
            }
            "open_keepsake" => {
                let keepsake = keepsakes()?.open(required("name")?)?;
                let mut content = vec![text(keepsake.note)];
                content.extend(keepsake.text.map(text));
                for file in keepsake.files {
                    content.push(picture(&file)?.unwrap_or_else(|| {
                        let name = file.file_name().unwrap_or_default().to_string_lossy();
                        text(format!("(file: {name})"))
                    }));
                }
                content
            }
            _ => return Err(invalid(format!("there's no tool called {name}"))),
        })
    }
}

fn text(text: impl Into<String>) -> Value {
    json!({"type": "text", "text": text.into()})
}

fn picture(file: &Path) -> io::Result<Option<Value>> {
    let image = Image::open(file)?;
    Ok(image.map(|image| json!({"type": "image", "mimeType": image.mime, "data": image.data})))
}

/// Every argument is text: its name, what it's for, and whether it's needed.
fn tool(name: &str, description: &str, arguments: &[(&str, &str, bool)]) -> Value {
    let mut properties = json!({});
    for (name, description, _) in arguments {
        properties[*name] = json!({"type": "string", "description": description});
    }
    let required: Vec<&str> = arguments.iter().filter(|a| a.2).map(|a| a.0).collect();
    json!({"name": name, "description": description, "inputSchema":
        {"type": "object", "properties": properties, "required": required}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Update;
    use chameleon_core::access::Access;
    use chameleon_core::profile::{Cache, EngineSettings, Home, MemoryStyle, NewAgent, Settings};
    use std::fs;

    fn agent(folder: &Path, access: Access) -> Arc<Agent> {
        let home = Home::at(folder.join("home"));
        let settings = Settings {
            name: "Moth".into(),
            user: None,
            memory: MemoryStyle::Archive,
            transcripts: false,
            keepsakes: true,
            cache: Cache::Long,
            engine: EngineSettings::Claude { model: None },
            access,
            heartbeat: None,
        };
        home.create(NewAgent { settings, soul: String::new(), picture: None }).unwrap();
        Agent::start(home, "moth".into(), "chameleon".into())
    }

    async fn call(agent: &Agent, name: &str, arguments: Value) -> (bool, Value) {
        let request = json!({"id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        let result = answer(agent, &request).await.unwrap()["result"].clone();
        (result["isError"] != true, result["content"].clone())
    }

    #[tokio::test]
    async fn remembers_and_keeps_a_picture() {
        let folder = tempfile::tempdir().unwrap();
        let agent = agent(folder.path(), Access::default());
        fs::create_dir_all(agent.received()).unwrap();
        fs::write(agent.received().join("leaf.png"), "png").unwrap();

        let list = answer(&agent, &json!({"id": 1, "method": "tools/list"})).await.unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 7, "no file or shell tools");
        assert!(answer(&agent, &json!({"method": "notifications/initialized"})).await.is_none());

        assert!(call(&agent, "remember", json!({"text": "Robin likes morels"})).await.0);
        let kept = json!({"title": "A leaf", "why": "A present", "file": "leaf.png"});
        assert!(call(&agent, "keep", kept).await.0);
        let sneaky = json!({"title": "x", "why": "x", "file": "../../profiles/moth/SOUL.md"});
        assert!(!call(&agent, "keep", sneaky).await.0);

        let profile = agent.profile().unwrap();
        assert_eq!(profile.memory().unwrap().read(None).unwrap(), "Robin likes morels\n");
        let (name, _) = profile.keepsakes().unwrap().list().unwrap()[0].clone();
        assert_eq!(
            call(&agent, "open_keepsake", json!({"name": name})).await.1[1]["type"],
            "image"
        );
    }

    #[tokio::test]
    async fn remembering_many_things_at_once_loses_none() {
        let folder = tempfile::tempdir().unwrap();
        let agent = agent(folder.path(), Access::default());
        let mut calls = tokio::task::JoinSet::new();
        for number in 0..40 {
            let agent = agent.clone();
            calls.spawn(async move {
                call(&agent, "remember", json!({"text": format!("thing {number}")})).await.0
            });
        }
        assert!(calls.join_all().await.into_iter().all(|saved| saved));
        let memory = agent.profile().unwrap().memory().unwrap().read(None).unwrap();
        assert_eq!(memory.lines().count(), 40);
    }

    #[tokio::test]
    async fn no_access_means_no_access() {
        let folder = tempfile::tempdir().unwrap();
        let agent = agent(folder.path(), Access::default());
        assert!(!call(&agent, "run_command", json!({"command": "echo hi"})).await.0);
        assert!(!call(&agent, "read_file", json!({"path": "/etc/hostname"})).await.0);
        assert!(!call(&agent, "write_file", json!({"path": "x", "text": "x"})).await.0);
    }

    #[tokio::test]
    async fn waits_for_yes_and_respects_no() {
        let folder = tempfile::tempdir().unwrap();
        let mine = folder.path().join("mine");
        fs::create_dir(&mine).unwrap();
        let access = Access { folders: vec![mine.clone()], shell: true, ask: true };
        let agent = agent(folder.path(), access);
        for allow in [false, true] {
            let (mut updates, _) = agent.follow();
            let answering = async {
                loop {
                    if let Ok(Update::Ask { ask, what }) = updates.recv().await {
                        assert!(what.contains("+ hello"));
                        assert!(!mine.join("a.txt").exists(), "changed before the answer");
                        return agent.answer(ask, allow);
                    }
                }
            };
            let writing = call(&agent, "write_file", json!({"path": "a.txt", "text": "hello"}));
            let ((saved, _), ()) = tokio::join!(writing, answering);
            assert_eq!(saved, allow);
            assert_eq!(mine.join("a.txt").exists(), allow);
        }

        // Stopping counts as no.
        let (mut updates, _) = agent.follow();
        let stopping = async {
            while !matches!(updates.recv().await, Ok(Update::Ask { .. })) {}
            agent.stop();
        };
        let running = call(&agent, "run_command", json!({"command": "touch b.txt"}));
        let ((ran, _), ()) = tokio::join!(running, stopping);
        assert!(!ran && !mine.join("b.txt").exists());
        assert_eq!(agent.status().asks, 0);
    }
}
