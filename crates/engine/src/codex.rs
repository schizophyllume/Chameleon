//! Codex, run as the user's own unmodified `codex` program through its app server.

use crate::{Event, Launch, Protocol, Step, Usage, count, text};
use serde_json::{Value, json};
use std::path::PathBuf;

const INITIALIZE: u64 = 1;
const START_THREAD: u64 = 2;
const FIRST_TURN: u64 = 3;

pub fn launch(cwd: PathBuf) -> Launch {
    Launch {
        program: "codex".into(),
        args: vec!["app-server".into()],
        cwd,
        ..Launch::default()
    }
}

/// A chat that Codex doesn't save, and that can read files but not change them.
pub struct Codex {
    cwd: PathBuf,
    model: Option<String>,
    instructions: String,
    thread: String,
    next_id: u64,
}

impl Codex {
    pub fn new(cwd: PathBuf, model: Option<String>, instructions: String) -> Self {
        Codex {
            cwd,
            model,
            instructions,
            thread: String::new(),
            next_id: FIRST_TURN,
        }
    }
}

impl Protocol for Codex {
    fn start(&mut self) -> Step {
        Step::send(json!({"id": INITIALIZE, "method": "initialize", "params":
            {"clientInfo": {"name": "chameleon", "title": "Chameleon",
                            "version": env!("CARGO_PKG_VERSION")}}}))
    }

    fn prompt(&mut self, prompt: &str) -> Step {
        let id = self.next_id;
        self.next_id += 1;
        Step::send(json!({"id": id, "method": "turn/start", "params":
            {"threadId": self.thread, "input": [{"type": "text", "text": prompt}]}}))
    }

    fn receive(&mut self, message: &Value) -> Step {
        let params = &message["params"];
        match (message["method"].as_str(), message.get("id")) {
            // Codex is asking us something, such as an approval. This chat never approves.
            (Some(method), Some(id)) => Step {
                send: vec![json!({"id": id, "error":
                    {"code": -32601, "message": "Chameleon doesn't support this yet"}})],
                events: vec![Event::Notice(format!(
                    "refused a request from Codex: {method}"
                ))],
            },
            (None, Some(id)) => self.response(id.as_u64(), message),
            (Some("item/agentMessage/delta"), None) => {
                Step::event(Event::Text(text(&params["delta"])))
            }
            (Some("item/started"), None) => match params["item"]["type"].as_str() {
                Some(kind @ ("commandExecution" | "fileChange" | "mcpToolCall" | "webSearch")) => {
                    Step::event(Event::Tool(kind.into()))
                }
                _ => Step::default(),
            },
            (Some("thread/tokenUsage/updated"), None) => {
                let last = &params["tokenUsage"]["last"];
                Step::event(Event::Usage(Usage {
                    input: count(&last["inputTokens"]),
                    cached: count(&last["cachedInputTokens"]),
                    output: count(&last["outputTokens"]),
                }))
            }
            // A final error also arrives in turn/completed.
            (Some("error"), None) if params["willRetry"] == true => {
                Step::event(Event::Notice(text(&params["error"]["message"])))
            }
            (Some("turn/completed"), None) => {
                let turn = &params["turn"];
                Step::event(match turn["status"].as_str() {
                    Some("completed") => Event::Done,
                    Some("interrupted") => Event::Failed("stopped".into()),
                    _ => Event::Failed(text(&turn["error"]["message"])),
                })
            }
            _ => Step::default(),
        }
    }
}

impl Codex {
    fn response(&mut self, id: Option<u64>, message: &Value) -> Step {
        if let Some(error) = message.get("error") {
            return Step::event(Event::Failed(text(&error["message"])));
        }
        match id {
            Some(INITIALIZE) => Step {
                send: vec![
                    json!({"method": "initialized"}),
                    json!({"id": START_THREAD, "method": "thread/start", "params": {
                        "cwd": self.cwd, "model": self.model, "ephemeral": true,
                        "sandbox": "read-only", "approvalPolicy": "never",
                        "developerInstructions": self.instructions}}),
                ],
                events: vec![],
            },
            Some(START_THREAD) => {
                self.thread = text(&message["result"]["thread"]["id"]);
                Step::event(Event::Ready)
            }
            _ => Step::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codex() -> Codex {
        Codex::new("/tmp".into(), None, "Be brief.".into())
    }

    #[test]
    fn starts_a_thread_then_a_turn() {
        let mut codex = codex();
        codex.start();
        let step = codex.receive(&json!({"id": 1, "result": {}}));
        assert_eq!(step.send[1]["params"]["sandbox"], "read-only");
        let step = codex.receive(&json!({"id": 2, "result": {"thread": {"id": "t1"}}}));
        assert_eq!(step.events, [Event::Ready]);
        assert_eq!(codex.prompt("hi").send[0]["params"]["threadId"], "t1");
    }

    #[test]
    fn a_failed_turn_says_why() {
        let step = codex().receive(&json!({"method": "turn/completed", "params":
            {"turn": {"status": "failed", "error": {"message": "usage limit"}}}}));
        assert_eq!(step.events, [Event::Failed("usage limit".into())]);
    }

    #[test]
    fn never_approves() {
        let step = codex().receive(&json!({"id": 9, "params": {},
            "method": "item/commandExecution/requestApproval"}));
        assert_eq!(step.send[0]["id"], 9);
        assert!(step.send[0].get("error").is_some());
    }
}
