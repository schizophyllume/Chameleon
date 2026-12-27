//! pi, for API keys, resellers and local models.

use crate::{
    Agent, Context, Event, Launch, Message, Protocol, Step, TOOL_SECONDS, Usage, count, text,
};
use serde_json::{Value, json};
use std::{fs, io};

/// The environment variable that carries a key to pi, so it's never on disk.
const KEY: &str = "CHAMELEON_MODEL_KEY";
const ENDPOINT: &str = "chameleon-endpoint";
/// Marks pi's answers to messages that joined a reply.
const JOIN: &str = "join";

#[derive(Debug, Clone)]
pub enum Source {
    /// A provider pi knows. Without a key, pi looks for the provider's usual variable.
    Provider { name: String, key: Option<String> },
    /// Anything that speaks OpenAI's chat API: a local server or a reseller.
    Endpoint { url: String, key: Option<String> },
}

/// Leaves out pi's own tools, and any extensions and skills.
pub fn launch(agent: &Agent, source: &Source) -> io::Result<Launch> {
    let Some(model) = &agent.model else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "pi needs to know which model"));
    };
    // Chameleon's own pi settings, not the user's `~/.pi`.
    let agent_dir = agent.scratch.join("pi");
    fs::create_dir_all(&agent_dir)?;

    let key_reference = format!("${KEY}");
    let (provider, key, settings) = match source {
        Source::Provider { name, key: Some(key) } => {
            (name.as_str(), Some(key.as_str()), json!({name: {"apiKey": key_reference}}))
        }
        Source::Provider { name, key: None } => (name.as_str(), None, json!({})),
        Source::Endpoint { url, key } => (
            ENDPOINT,
            // Local servers ignore the key, but pi hides models that have none.
            Some(key.as_deref().unwrap_or("none")),
            json!({ENDPOINT: {"baseUrl": url, "api": "openai-completions",
                "apiKey": key_reference, "models": [{"id": model}]}}),
        ),
    };
    let saved = match fs::read_to_string(agent_dir.join("auth.json")) {
        Ok(saved) => saved,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let from_env = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"].map(std::env::var);
    let mut credentials = from_env.iter().flatten().map(String::as_str).chain(key).chain([&*saved]);
    if credentials.any(is_claude_plan_login) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "that's a Claude plan login, not an API key. Use the Claude Code engine for a plan",
        ));
    }
    fs::write(agent_dir.join("models.json"), json!({"providers": settings}).to_string())?;

    let instructions = agent.scratch.join("instructions.md");
    fs::write(&instructions, &agent.instructions)?;
    let mut args: Vec<String> = [
        "--mode",
        "rpc",
        "--no-builtin-tools",
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-context-files",
        "--no-approve",
        "--provider",
        provider,
        "--model",
        model,
        "--system-prompt",
        &instructions.display().to_string(),
    ]
    .map(String::from)
    .to_vec();
    match &agent.resume {
        Some(chat) => args.extend(["--session", chat].map(String::from)),
        None if !agent.keep => args.push("--no-session".into()),
        None => {}
    }
    if let Some(effort) = &agent.effort {
        args.extend(["--thinking", effort].map(String::from));
    }
    let mut servers = json!({});
    if let Some(tools) = &agent.tools {
        servers["chameleon"] = tools.config();
        servers["chameleon"]["exposure"] = "direct".into();
        servers["chameleon"]["timeout"] = TOOL_SECONDS.into();
        args.extend(["--extension", "builtin:mcp"].map(String::from));
    }
    fs::write(agent_dir.join("mcp.json"), json!({"mcpServers": servers}).to_string())?;

    let mut env = vec![
        ("PI_CODING_AGENT_DIR".into(), agent_dir.display().to_string()),
        ("PI_CACHE_RETENTION".into(), if agent.long_cache { "long" } else { "short" }.into()),
    ];
    env.extend(key.map(|key| (KEY.into(), key.into())));
    Ok(Launch {
        program: "pi".into(),
        args,
        env,
        env_remove: vec!["ANTHROPIC_OAUTH_TOKEN".into()],
        cwd: agent.cwd.clone(),
    })
}

/// Anthropic doesn't allow other apps to use Claude plan logins, so pi must never get one.
pub fn is_claude_plan_login(credential: &str) -> bool {
    credential.contains("sk-ant-oat")
}

#[derive(Default)]
pub struct Pi {
    /// Whether pi knows this model. For an endpoint it guesses.
    knows: bool,
    /// How much fits in the chat.
    most: Option<u64>,
    usage: Usage,
    error: Option<String>,
    /// How many messages joined the reply that pi hasn't answered for yet.
    joining: usize,
    /// Whether it has said something since it last used a tool.
    spoke: bool,
}

impl Pi {
    pub fn new(source: &Source) -> Self {
        Pi { knows: matches!(source, Source::Provider { .. }), ..Pi::default() }
    }

    fn said(&self, message: &Message) -> (Value, Vec<Event>) {
        let mut events = vec![];
        // An endpoint doesn't say what its model can see, so pi treats it as text only.
        if !self.knows && !message.images.is_empty() {
            let notice = "this model gets the file's name, but can't see the picture";
            events.push(Event::Notice(notice.into()));
        }
        let images = message.images.iter().filter(|_| self.knows);
        let images = images
            .map(|image| json!({"type": "image", "data": image.data, "mimeType": image.mime}));
        let images: Vec<Value> = images.collect();
        let send = json!({"type": "prompt", "message": message.text, "images": images});
        (send, events)
    }

    fn finish(&mut self) -> Step {
        let end = self.error.take().map_or(Event::Done, Event::Failed);
        Step { send: vec![], events: vec![Event::Usage(self.usage), end] }
    }
}

impl Protocol for Pi {
    fn start(&mut self) -> Step {
        Step::send(json!({"type": "get_state"}))
    }

    fn prompt(&mut self, message: &Message) -> Step {
        self.usage = Usage::default();
        self.error = None;
        self.spoke = false;
        let (send, events) = self.said(message);
        Step { send: vec![send], events }
    }

    fn asks_again(&self) -> bool {
        true
    }

    fn can_join(&self) -> bool {
        true
    }

    /// pi reads it after what it's writing, or after the tool it's using.
    fn join(&mut self, message: &Message, _cut: bool) -> Step {
        let (mut send, events) = self.said(message);
        // If the reply has just ended, this starts another.
        send["streamingBehavior"] = "steer".into();
        send["id"] = JOIN.into();
        self.joining += 1;
        Step { send: vec![send], events }
    }

    fn stop(&mut self) -> Step {
        // Otherwise it goes on with what joined.
        Step {
            send: vec![json!({"type": "clear_queue"}), json!({"type": "abort"})],
            events: vec![],
        }
    }

    fn receive(&mut self, message: &Value) -> Step {
        if message["type"] == "response" && message["id"] == JOIN {
            self.joining = self.joining.saturating_sub(1);
        }
        match message["type"].as_str() {
            Some("response") if message["success"] == false => {
                Step::event(Event::Failed(text(&message["error"])))
            }
            Some("response") if message["command"] == "get_state" => {
                let most = message["data"]["model"]["contextWindow"].as_u64();
                self.most = most.filter(|_| self.knows);
                let chat = message["data"]["sessionId"].as_str();
                let chat = chat.map(|chat| Event::Chat(chat.into()));
                Step { send: vec![], events: chat.into_iter().chain([Event::Ready]).collect() }
            }
            // Nothing else follows a prompt that pi handled itself.
            Some("response") if message["data"]["disposition"] == "handled" => self.finish(),
            Some("message_update") if message["assistantMessageEvent"]["type"] == "text_delta" => {
                self.spoke = true;
                Step::event(Event::Text(text(&message["assistantMessageEvent"]["delta"])))
            }
            Some("message_end") if message["message"]["role"] == "assistant" => {
                let reply = &message["message"];
                let usage = &reply["usage"];
                let cached = count(&usage["cacheRead"]);
                self.usage.input += count(&usage["input"]) + count(&usage["cacheWrite"]) + cached;
                self.usage.cached += cached;
                self.usage.output += count(&usage["output"]);
                // pi may still retry, which replaces this.
                self.error = matches!(reply["stopReason"].as_str(), Some("error" | "aborted"))
                    .then(|| reply["errorMessage"].as_str().unwrap_or("stopped").to_owned());
                let parts = ["input", "cacheRead", "cacheWrite", "output"];
                let used = parts.iter().map(|part| count(&usage[part])).sum();
                let context = Context::event(used, self.most);
                Step { send: vec![], events: context.into_iter().collect() }
            }
            Some("auto_retry_start") => Step::event(Event::Notice(format!(
                "trying again: {}",
                text(&message["errorMessage"])
            ))),
            // Otherwise it runs into the last one.
            Some("message_start") if message["message"]["role"] == "assistant" => {
                match std::mem::take(&mut self.spoke) {
                    true => Step::event(Event::Break),
                    false => Step::default(),
                }
            }
            Some("tool_execution_start") => {
                self.spoke = false;
                Step::event(Event::Tool(text(&message["toolName"])))
            }
            // Something that joined too late has started another.
            Some("agent_settled") if self.joining > 0 => Step::default(),
            Some("agent_settled") => self.finish(),
            _ => Step::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_retries_before_finishing() {
        let mut pi = Pi::default();
        pi.prompt(&"hi".into());
        let failed = json!({"type": "message_end", "message": {"role": "assistant",
            "stopReason": "error", "errorMessage": "overloaded", "usage": {}}});
        assert!(pi.receive(&failed).events.is_empty());
        let good = json!({"type": "message_end", "message": {"role": "assistant",
            "stopReason": "stop", "usage": {"input": 5, "cacheRead": 10, "output": 2}}});
        let full = Event::Context(Context { used: 17, most: None });
        assert_eq!(pi.receive(&good).events, [full]);
        assert_eq!(
            pi.receive(&json!({"type": "agent_settled"})).events,
            [Event::Usage(Usage { input: 15, cached: 10, output: 2 }), Event::Done]
        );
    }

    #[test]
    fn a_message_joins_the_reply() {
        let mut pi = Pi::default();
        pi.prompt(&"hi".into());
        let join = pi.join(&"wait".into(), false);
        assert_eq!(join.send[0]["streamingBehavior"], "steer");
        let settled = json!({"type": "agent_settled"});
        assert!(pi.receive(&settled).events.is_empty(), "it starts another");
        pi.receive(&json!({"type": "response", "id": "join", "success": true,
            "data": {"disposition": "started"}}));
        assert!(pi.receive(&settled).events.contains(&Event::Done));
    }

    #[test]
    fn refuses_a_claude_plan_login() {
        let dir = std::env::temp_dir().join(format!("chameleon-pi-test-{}", std::process::id()));
        fs::create_dir_all(dir.join("pi")).unwrap();
        let agent = Agent {
            instructions: String::new(),
            model: Some("m".into()),
            effort: None,
            tools: None,
            web: vec![],
            long_cache: true,
            keep: false,
            resume: None,
            cwd: dir.clone(),
            scratch: dir.clone(),
        };
        let try_key = |key: &str| {
            let url = "http://localhost".into();
            launch(&agent, &Source::Endpoint { url, key: Some(key.into()) })
        };
        assert!(try_key("sk-ant-oat01-fake").is_err());
        assert!(try_key("sk-ant-api03-fake").is_ok());
        let models = fs::read_to_string(dir.join("pi/models.json")).unwrap();
        assert!(!models.contains("fake"), "the key must not be written to disk");
        let login = r#"{"anthropic":{"access":"sk-ant-oat01-fake"}}"#;
        fs::write(dir.join("pi/auth.json"), login).unwrap();
        assert!(try_key("fine").is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
