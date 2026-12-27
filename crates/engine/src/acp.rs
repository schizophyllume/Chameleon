//! Any program that speaks the Agent Client Protocol. Used for Antigravity.
//!
//! The user signs in through the program itself. Never read or store that login here.

use crate::{Agent, Event, Launch, Message, Protocol, Refused, Step, text};
use serde_json::{Value, json};

const INITIALIZE: u64 = 1;
const NEW_SESSION: u64 = 2;
const FIRST_PROMPT: u64 = 3;

pub fn antigravity(agent: &Agent) -> Launch {
    Launch {
        program: "agy".into(),
        args: vec!["acp".into()],
        cwd: agent.cwd.clone(),
        ..Launch::default()
    }
}

/// A chat that refuses every permission request.
pub struct Acp {
    agent: Agent,
    session: String,
    sees_images: bool,
    next_id: u64,
}

impl Acp {
    pub fn new(agent: Agent) -> Self {
        Acp { agent, session: String::new(), sees_images: false, next_id: FIRST_PROMPT }
    }
}

impl Protocol for Acp {
    fn start(&mut self) -> Step {
        Step::send(json!({"jsonrpc": "2.0", "id": INITIALIZE, "method": "initialize", "params": {
            "protocolVersion": 1, "clientCapabilities": {},
            "clientInfo": {"name": "chameleon", "title": "Chameleon",
                           "version": env!("CARGO_PKG_VERSION")}}}))
    }

    fn prompt(&mut self, message: &Message) -> Step {
        let mut prompt = vec![];
        let mut events = vec![];
        if self.next_id == FIRST_PROMPT {
            // ACP has no system prompt, so the first message carries it.
            prompt.push(json!({"type": "text", "text": self.agent.instructions}));
        }
        if self.sees_images {
            prompt.extend(
                message.images.iter().map(
                    |image| json!({"type": "image", "mimeType": image.mime, "data": image.data}),
                ),
            );
        } else if !message.images.is_empty() {
            events.push(Event::Notice("this engine can't see pictures".into()));
        }
        prompt.push(json!({"type": "text", "text": message.text}));
        let send = json!({"jsonrpc": "2.0", "id": self.next_id, "method": "session/prompt",
            "params": {"sessionId": self.session, "prompt": prompt}});
        self.next_id += 1;
        Step { send: vec![send], events }
    }

    fn stop(&mut self) -> Step {
        Step::send(json!({"jsonrpc": "2.0", "method": "session/cancel",
            "params": {"sessionId": self.session}}))
    }

    fn receive(&mut self, message: &Value) -> Step {
        match (message["method"].as_str(), message.get("id")) {
            (Some("session/request_permission"), Some(id)) => {
                let options = message["params"]["options"].as_array();
                let reject = options.into_iter().flatten().find(|option| {
                    option["kind"].as_str().is_some_and(|kind| kind.starts_with("reject"))
                });
                let outcome = match reject {
                    Some(option) => json!({"outcome": "selected", "optionId": option["optionId"]}),
                    None => json!({"outcome": "cancelled"}),
                };
                Step {
                    send: vec![json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}})],
                    events: vec![Event::Notice("refused a permission request".into())],
                }
            }
            (Some(_), Some(id)) => Step::send(json!({"jsonrpc": "2.0", "id": id, "error":
                {"code": -32601, "message": "Method not found"}})),
            (Some("session/update"), None) => {
                let update = &message["params"]["update"];
                match update["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") => {
                        Step::event(Event::Text(text(&update["content"]["text"])))
                    }
                    Some("tool_call") => Step::event(Event::Tool(text(&update["title"]))),
                    _ => Step::default(),
                }
            }
            (None, Some(id)) => self.response(id.as_u64(), message),
            _ => Step::default(),
        }
    }
}

impl Acp {
    fn response(&mut self, id: Option<u64>, message: &Value) -> Step {
        if let Some(error) = message.get("error") {
            return Step::event(Event::Failed(text(&error["message"])));
        }
        let result = &message["result"];
        match id {
            Some(INITIALIZE) if result["protocolVersion"] != 1 => Step::event(Event::Failed(
                format!("unsupported ACP version {}", result["protocolVersion"]),
            )),
            Some(INITIALIZE) => {
                self.sees_images =
                    result["agentCapabilities"]["promptCapabilities"]["image"] == true;
                let servers = self.agent.tools.iter().map(|tools| {
                    json!({"name": "chameleon", "command": tools.program, "args": tools.args,
                        "env": []})
                });
                let servers: Vec<Value> = servers.collect();
                Step::send(json!({"jsonrpc": "2.0", "id": NEW_SESSION, "method": "session/new",
                    "params": {"cwd": self.agent.cwd, "mcpServers": servers}}))
            }
            Some(NEW_SESSION) => {
                self.session = text(&result["sessionId"]);
                Step::event(Event::Ready)
            }
            _ => Step::event(match result["stopReason"].as_str() {
                Some("end_turn") => Event::Done,
                Some("refusal") => {
                    let refused = Refused::default();
                    let end = Event::Failed(refused.to_string());
                    return Step { send: vec![], events: vec![Event::Refused(refused), end] };
                }
                reason => Event::Failed(format!("stopped early: {}", reason.unwrap_or("unknown"))),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acp() -> Acp {
        Acp::new(Agent {
            instructions: "Be brief.".into(),
            model: None,
            effort: None,
            tools: None,
            web: vec![],
            long_cache: true,
            keep: false,
            resume: None,
            cwd: "/tmp".into(),
            scratch: "/tmp".into(),
        })
    }

    #[test]
    fn has_a_conversation() {
        let mut acp = acp();
        acp.start();
        let step = acp.receive(&json!({"id": 1, "result": {"protocolVersion": 1}}));
        assert_eq!(step.send[0]["method"], "session/new");
        let step = acp.receive(&json!({"id": 2, "result": {"sessionId": "s1"}}));
        assert_eq!(step.events, [Event::Ready]);
        assert_eq!(acp.prompt(&"hi".into()).send[0]["params"]["sessionId"], "s1");
        let step = acp.receive(&json!({"method": "session/update", "params": {"update":
            {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "yo"}}}}));
        assert_eq!(step.events, [Event::Text("yo".into())]);
        let step = acp.receive(&json!({"id": 3, "result": {"stopReason": "end_turn"}}));
        assert_eq!(step.events, [Event::Done]);
        let step = acp.receive(&json!({"id": 3, "result": {"stopReason": "refusal"}}));
        assert_eq!(step.events[0], Event::Refused(Refused::default()));
    }

    #[test]
    fn refuses_permission() {
        let step = acp().receive(&json!({"id": 5,
            "method": "session/request_permission", "params": {"options": [
                {"optionId": "yes", "kind": "allow_once"},
                {"optionId": "no", "kind": "reject_once"}]}}));
        assert_eq!(step.send[0]["result"]["outcome"]["optionId"], "no");
    }
}
