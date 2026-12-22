//! Asking engines which models the user can choose from.

use crate::pi::{self, Source};
use crate::{Agent, Event, Launch, Message, Protocol, Session, Step, text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    /// What goes in the agent's settings. None is the engine's own default.
    pub id: Option<String>,
    pub name: String,
    pub about: String,
    /// Whether the engine keeps it apart from its newer ones.
    #[serde(default)]
    pub older: bool,
}

type Read = fn(&Value) -> Option<Vec<Model>>;

/// Asks once, and is done when `read` finds the answer.
struct Asker {
    ask: Vec<Value>,
    read: Read,
    found: Arc<Mutex<Vec<Model>>>,
}

impl Protocol for Asker {
    fn start(&mut self) -> Step {
        Step { send: std::mem::take(&mut self.ask), events: vec![] }
    }

    fn prompt(&mut self, _message: &Message) -> Step {
        Step::default()
    }

    fn stop(&mut self) -> Step {
        Step::default()
    }

    fn receive(&mut self, message: &Value) -> Step {
        match (self.read)(message) {
            Some(models) => {
                *self.found.lock().unwrap() = models;
                Step::event(Event::Done)
            }
            None => Step::default(),
        }
    }
}

async fn ask(launch: Launch, ask: Vec<Value>, read: Read) -> io::Result<Vec<Model>> {
    let found = Arc::new(Mutex::default());
    let mut session =
        Session::start(launch, Box::new(Asker { ask, read, found: found.clone() })).await?;
    let answer = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            match session.next().await {
                Event::Done => return Ok(()),
                Event::Exited(reason) => return Err(io::Error::other(reason)),
                _ => {}
            }
        }
    });
    let answer = answer.await.unwrap_or_else(|_| Err(io::Error::other("it took too long")));
    session.close().await;
    answer?;
    Ok(std::mem::take(&mut *found.lock().unwrap()))
}

fn list(models: &Value) -> impl Iterator<Item = &Value> {
    models.as_array().into_iter().flatten()
}

fn claude(message: &Value) -> Option<Vec<Model>> {
    let models = &message["response"]["response"]["models"];
    let read = |model: &Value| Model {
        id: model["value"].as_str().filter(|id| *id != "default").map(String::from),
        name: text(&model["displayName"]),
        about: text(&model["description"]),
        older: model["overflow"] == true,
    };
    (message["type"] == "control_response").then(|| {
        let mut models: Vec<_> = list(models).map(read).collect();
        // Before 2.1.354 it didn't say, but listed the newest of each family first.
        if !models.iter().any(|model| model.older) {
            let mut families = HashSet::new();
            for model in &mut models {
                let family = model.name.split(' ').next().unwrap_or_default().to_owned();
                model.older = !families.insert(family);
            }
        }
        models
    })
}

fn codex(message: &Value) -> Option<Vec<Model>> {
    let default = Model {
        id: None,
        name: "Codex's default".into(),
        about: "Whatever your Codex is set to".into(),
        older: false,
    };
    let models = list(&message["result"]["data"]).filter(|model| model["hidden"] != true);
    let models = models.map(|model| Model {
        id: model["id"].as_str().map(String::from),
        name: text(&model["displayName"]),
        about: text(&model["description"]),
        // Codex only says so in words.
        older: text(&model["description"]).starts_with("Legacy"),
    });
    (message["id"] == 2).then(|| [default].into_iter().chain(models).collect())
}

fn pi(message: &Value) -> Option<Vec<Model>> {
    let read = |model: &Value| Model {
        id: model["id"].as_str().map(String::from),
        name: text(&model["name"]),
        about: text(&model["id"]),
        older: false,
    };
    (message["command"] == "get_available_models")
        .then(|| list(&message["data"]["models"]).map(read).collect())
}

pub async fn of_claude(folder: &Path) -> io::Result<Vec<Model>> {
    let args = [
        "-p",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--verbose",
        "--tools=",
        "--strict-mcp-config",
        "--setting-sources=",
        "--no-session-persistence",
    ];
    let launch = Launch {
        program: "claude".into(),
        args: args.map(String::from).to_vec(),
        cwd: folder.into(),
        ..Launch::default()
    };
    let question = json!({"type": "control_request", "request_id": "models",
        "request": {"subtype": "initialize"}});
    ask(launch, vec![question], claude).await
}

pub async fn of_codex(folder: &Path) -> io::Result<Vec<Model>> {
    let launch = Launch {
        program: "codex".into(),
        args: vec!["app-server".into()],
        cwd: folder.into(),
        ..Launch::default()
    };
    let questions = vec![
        json!({"id": 1, "method": "initialize", "params":
            {"clientInfo": {"name": "chameleon", "version": env!("CARGO_PKG_VERSION")}}}),
        json!({"method": "initialized"}),
        json!({"id": 2, "method": "model/list", "params": {"limit": 100}}),
    ];
    ask(launch, questions, codex).await
}

/// The models pi knows for a provider. `find` puts the right pi in the launch.
pub async fn of_provider(
    name: &str,
    folder: &Path,
    find: impl FnOnce(&mut Launch) -> io::Result<()>,
) -> io::Result<Vec<Model>> {
    let agent = Agent {
        instructions: String::new(),
        model: Some(String::new()),
        tools: None,
        long_cache: false,
        cwd: folder.into(),
        scratch: folder.into(),
    };
    // pi only lists providers that have a key. It isn't used for anything, so any will do.
    let source = Source::Provider { name: name.into(), key: Some("none".into()) };
    let mut launch = pi::launch(&agent, &source)?;
    // Without a model to start with.
    launch.args = ["--mode", "rpc", "--no-session", "--no-extensions", "--no-context-files"]
        .map(String::from)
        .to_vec();
    find(&mut launch)?;
    let models = ask(launch, vec![json!({"type": "get_available_models"})], pi).await?;
    match models.is_empty() {
        true => Err(io::Error::other(format!("pi doesn't know any models for {name}"))),
        false => Ok(models),
    }
}

/// The answer to `GET /models`, from anything that speaks OpenAI's API.
pub fn of_endpoint(answer: &Value) -> Vec<Model> {
    let models = list(&answer["data"]).filter_map(|model| model["id"].as_str());
    let read = |id: &str| Model {
        id: Some(id.into()),
        name: id.into(),
        about: String::new(),
        older: false,
    };
    models.map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_each_engines_list() {
        assert_eq!(claude(&json!({"type": "system"})), None);
        let models = claude(&json!({"type": "control_response", "response": {"response": {
            "models": [{"value": "default", "displayName": "Default", "description": "a"},
                       {"value": "opus", "displayName": "Opus 5.5", "description": "b"}]}}}));
        let ids = |models: &[Model]| models.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&models.unwrap()), [None, Some("opus".into())]);
        let models = claude(&json!({"type": "control_response", "response": {"response": {
            "models": [{"value": "opus", "displayName": "Opus 5.5"},
                       {"value": "a", "displayName": "Opus 5"}]}}}));
        assert_eq!(models.unwrap().iter().map(|m| m.older).collect::<Vec<_>>(), [false, true]);
        let old = json!({"value": "a", "displayName": "A", "description": "", "overflow": true});
        let old = json!({"type": "control_response", "response": {"response": {"models": [old]}}});
        assert!(claude(&old).unwrap()[0].older);

        assert_eq!(codex(&json!({"id": 1, "result": {}})), None);
        let models = codex(&json!({"id": 2, "result": {"data": [
            {"id": "gpt-6-luna", "displayName": "GPT-6-Luna", "hidden": false},
            {"id": "old", "displayName": "Old", "hidden": true}]}}));
        assert_eq!(ids(&models.unwrap()), [None, Some("gpt-6-luna".into())]);

        let models = of_endpoint(&json!({"object": "list", "data": [{"id": "qwen"}]}));
        assert_eq!(ids(&models), [Some("qwen".into())]);
    }
}
