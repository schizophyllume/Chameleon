//! Codex, run as the user's own unmodified `codex` program through its app server.

use crate::{Agent, Event, Launch, Message, Protocol, Step, TOOL_SECONDS, Usage, count, text};
use serde_json::{Value, json};

const INITIALIZE: u64 = 1;
const READ_CONFIG: u64 = 2;
const START_THREAD: u64 = 3;
const FIRST_TURN: u64 = 4;

/// Everything in Codex that would give the agent more than the tools Chameleon gives it.
/// Apps matter most: they include whatever the user connected to their ChatGPT account.
const TURNED_OFF: [&str; 18] = [
    "apps",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "goals",
    "hooks",
    "image_generation",
    "in_app_browser",
    "in_app_local_automation",
    "multi_agent",
    "plugins",
    "remote_plugin",
    "shell_tool",
    "skill_mcp_dependency_install",
    "skill_search",
    "tool_suggest",
    "unified_exec",
    "view_image",
];

pub fn launch(agent: &Agent) -> Launch {
    Launch {
        program: "codex".into(),
        args: vec!["app-server".into()],
        cwd: agent.cwd.clone(),
        ..Launch::default()
    }
}

/// A chat that Codex doesn't save, without Codex's own shell.
pub struct Codex {
    agent: Agent,
    thread: String,
    turn: String,
    next_id: u64,
    usage: Usage,
}

impl Codex {
    pub fn new(agent: Agent) -> Self {
        Codex {
            agent,
            thread: String::new(),
            turn: String::new(),
            next_id: FIRST_TURN,
            usage: Usage::default(),
        }
    }
}

impl Protocol for Codex {
    fn start(&mut self) -> Step {
        Step::send(json!({"id": INITIALIZE, "method": "initialize", "params":
            {"clientInfo": {"name": "chameleon", "title": "Chameleon",
                            "version": env!("CARGO_PKG_VERSION")}}}))
    }

    fn prompt(&mut self, message: &Message) -> Step {
        let id = self.next_id;
        self.next_id += 1;
        self.usage = Usage::default();
        let images =
            message.images.iter().map(|image| json!({"type": "localImage", "path": image.path}));
        let input: Vec<Value> =
            images.chain([json!({"type": "text", "text": message.text})]).collect();
        Step::send(json!({"id": id, "method": "turn/start",
            "params": {"threadId": self.thread, "input": input}}))
    }

    fn stop(&mut self) -> Step {
        let id = self.next_id;
        self.next_id += 1;
        Step::send(json!({"id": id, "method": "turn/interrupt",
            "params": {"threadId": self.thread, "turnId": self.turn}}))
    }

    fn receive(&mut self, message: &Value) -> Step {
        let params = &message["params"];
        match (message["method"].as_str(), message.get("id")) {
            // Codex is asking us something, such as an approval. This chat never approves.
            (Some(method), Some(id)) => Step {
                send: vec![json!({"id": id, "error":
                    {"code": -32601, "message": "Chameleon doesn't support this yet"}})],
                events: vec![Event::Notice(format!("refused a request from Codex: {method}"))],
            },
            (None, Some(id)) => self.response(id.as_u64(), message),
            (Some("turn/started"), None) => {
                self.turn = text(&params["turn"]["id"]);
                Step::default()
            }
            (Some("item/agentMessage/delta"), None) => {
                Step::event(Event::Text(text(&params["delta"])))
            }
            (Some("item/started"), None) => match params["item"]["type"].as_str() {
                Some("mcpToolCall") => Step::event(Event::Tool(text(&params["item"]["tool"]))),
                Some(kind @ ("commandExecution" | "fileChange" | "webSearch")) => {
                    Step::event(Event::Tool(kind.into()))
                }
                _ => Step::default(),
            },
            (Some("thread/tokenUsage/updated"), None) => {
                // One of these arrives for every request, and a reply can take several.
                let last = &params["tokenUsage"]["last"];
                self.usage.input += count(&last["inputTokens"]);
                self.usage.cached += count(&last["cachedInputTokens"]);
                self.usage.output += count(&last["outputTokens"]);
                Step::event(Event::Usage(self.usage))
            }
            // A final error also arrives in turn/completed.
            (Some("error"), None) if params["willRetry"] == true => {
                Step::event(Event::Notice(reason(&params["error"]["message"])))
            }
            (Some("turn/completed"), None) => {
                let turn = &params["turn"];
                Step::event(match turn["status"].as_str() {
                    Some("completed") => Event::Done,
                    Some("interrupted") => Event::Failed("stopped".into()),
                    _ => Event::Failed(reason(&turn["error"]["message"])),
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
                    json!({"id": READ_CONFIG, "method": "config/read", "params": {}}),
                ],
                events: vec![],
            },
            Some(READ_CONFIG) => {
                // The user's own MCP servers would start too, so turn each one off.
                let theirs = message["result"]["config"]["mcp_servers"].as_object();
                let mut servers = json!({});
                for name in theirs.into_iter().flat_map(|servers| servers.keys()) {
                    servers[name] = json!({"enabled": false});
                }
                if let Some(tools) = &self.agent.tools {
                    let mut server = tools.config();
                    server["enabled"] = true.into();
                    server["required"] = true.into();
                    server["tool_timeout_sec"] = TOOL_SECONDS.into();
                    server["default_tools_approval_mode"] = "approve".into();
                    servers["chameleon"] = server;
                }
                let mut config = json!({"mcp_servers": servers, "web_search": "disabled",
                    "agents.enabled": false, "skills.include_instructions": false,
                    "include_permissions_instructions": false,
                    "include_collaboration_mode_instructions": false});
                for feature in TURNED_OFF {
                    config[format!("features.{feature}")] = false.into();
                }
                Step::send(json!({"id": START_THREAD, "method": "thread/start", "params": {
                    "cwd": self.agent.cwd, "model": self.agent.model, "ephemeral": true,
                    "sandbox": "read-only", "approvalPolicy": "never", "config": config,
                    // Instead of Codex's own, which say they're Codex and only for coding.
                    "baseInstructions": self.agent.instructions}}))
            }
            Some(START_THREAD) => {
                self.thread = text(&message["result"]["thread"]["id"]);
                let model = message["result"]["model"].as_str();
                let model = model.map(|model| Event::Model(model.into()));
                Step { send: vec![], events: model.into_iter().chain([Event::Ready]).collect() }
            }
            _ => Step::default(),
        }
    }
}

/// Codex sometimes passes on the whole JSON error from OpenAI.
fn reason(message: &Value) -> String {
    let message = text(message);
    let inner = serde_json::from_str::<Value>(&message).ok();
    let inner = inner.and_then(|error| error["error"]["message"].as_str().map(String::from));
    inner.unwrap_or(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codex() -> Codex {
        Codex::new(Agent {
            instructions: "Be brief.".into(),
            model: None,
            tools: None,
            long_cache: true,
            cwd: "/tmp".into(),
            scratch: "/tmp".into(),
        })
    }

    #[test]
    fn starts_a_thread_then_a_turn() {
        let mut codex = codex();
        codex.start();
        let step = codex.receive(&json!({"id": 1, "result": {}}));
        assert_eq!(step.send[1]["method"], "config/read");
        let theirs = json!({"config": {"mcp_servers": {"unity": {"command": "x"}}}});
        let step = codex.receive(&json!({"id": 2, "result": theirs}));
        let params = &step.send[0]["params"];
        assert_eq!(params["sandbox"], "read-only");
        assert_eq!(params["config"]["features.apps"], false);
        assert_eq!(params["config"]["mcp_servers"]["unity"]["enabled"], false);
        let step = codex
            .receive(&json!({"id": 3, "result": {"thread": {"id": "t1"}, "model": "gpt-6-luna"}}));
        assert_eq!(step.events, [Event::Model("gpt-6-luna".into()), Event::Ready]);
        assert_eq!(codex.prompt(&"hi".into()).send[0]["params"]["threadId"], "t1");
    }

    #[test]
    fn a_failed_turn_says_why() {
        let step = codex().receive(&json!({"method": "turn/completed", "params":
            {"turn": {"status": "failed", "error": {"message": "usage limit"}}}}));
        assert_eq!(step.events, [Event::Failed("usage limit".into())]);
        assert_eq!(reason(&json!(r#"{"error":{"message":"no such model"}}"#)), "no such model");
    }

    #[test]
    fn adds_up_every_request_in_a_reply() {
        let mut codex = codex();
        let update = json!({"method": "thread/tokenUsage/updated", "params": {"tokenUsage":
            {"last": {"inputTokens": 10, "cachedInputTokens": 4, "outputTokens": 1}}}});
        codex.receive(&update);
        let total = Usage { input: 20, cached: 8, output: 2 };
        assert_eq!(codex.receive(&update).events, [Event::Usage(total)]);
        codex.prompt(&"next".into());
        let one = Usage { input: 10, cached: 4, output: 1 };
        assert_eq!(codex.receive(&update).events, [Event::Usage(one)]);
    }

    #[test]
    fn never_approves() {
        let step = codex().receive(&json!({"id": 9, "params": {},
            "method": "item/commandExecution/requestApproval"}));
        assert_eq!(step.send[0]["id"], 9);
        assert!(step.send[0].get("error").is_some());
    }
}
