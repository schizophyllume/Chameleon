//! pi, for API keys, resellers and local models.

use crate::{Event, Launch, Protocol, Step, Usage, count, text};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::{fs, io};

/// The environment variable that carries a custom endpoint's key to pi, so it's never on disk.
const ENDPOINT_KEY: &str = "CHAMELEON_ENDPOINT_KEY";
const ENDPOINT_PROVIDER: &str = "chameleon-endpoint";

pub struct Config {
    /// Where pi keeps its settings. Chameleon's own, not the user's `~/.pi`.
    pub agent_dir: PathBuf,
    pub cwd: PathBuf,
    pub source: Source,
    pub model: String,
    pub system_prompt: String,
}

pub enum Source {
    /// A provider pi knows, with its key in the environment.
    Provider(String),
    /// Anything that speaks OpenAI's chat API: a local server or a reseller.
    Endpoint { url: String, key: Option<String> },
}

/// A chat with no tools, extensions or skills. Writes pi's model list for an endpoint.
pub fn launch(config: &Config) -> io::Result<Launch> {
    fs::create_dir_all(&config.agent_dir)?;
    let mut env = vec![];
    let provider = match &config.source {
        Source::Provider(name) => name.as_str(),
        Source::Endpoint { url, key } => {
            let models = json!({"providers": {ENDPOINT_PROVIDER: {
                "baseUrl": url, "api": "openai-completions", "apiKey": format!("${ENDPOINT_KEY}"),
                "models": [{"id": config.model}]}}});
            fs::write(
                config.agent_dir.join("models.json"),
                format!("{models:#}\n"),
            )?;
            // Local servers ignore the key, but pi hides models that have none.
            env.push((
                ENDPOINT_KEY.into(),
                key.clone().unwrap_or_else(|| "none".into()),
            ));
            ENDPOINT_PROVIDER
        }
    };

    let saved = match fs::read_to_string(config.agent_dir.join("auth.json")) {
        Ok(saved) => saved,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let from_env = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"].map(std::env::var);
    let credentials = from_env
        .iter()
        .flatten()
        .chain(env.iter().map(|(_, value)| value));
    if credentials
        .chain([&saved])
        .any(|credential| is_claude_plan_login(credential))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "that's a Claude plan login, not an API key. Use the Claude Code engine for a plan",
        ));
    }

    let args = [
        "--mode",
        "rpc",
        "--no-session",
        "--no-tools",
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-context-files",
        "--no-approve",
        "--provider",
        provider,
        "--model",
        &config.model,
        "--system-prompt",
        &config.system_prompt,
    ];
    env.push((
        "PI_CODING_AGENT_DIR".into(),
        config.agent_dir.display().to_string(),
    ));
    env.push(("PI_CACHE_RETENTION".into(), "long".into()));
    Ok(Launch {
        program: "pi".into(),
        args: args.map(String::from).to_vec(),
        env,
        env_remove: vec!["ANTHROPIC_OAUTH_TOKEN".into()],
        cwd: config.cwd.clone(),
    })
}

/// Anthropic doesn't allow other apps to use Claude plan logins, so pi must never get one.
fn is_claude_plan_login(credential: &str) -> bool {
    credential.contains("sk-ant-oat")
}

#[derive(Default)]
pub struct Pi {
    usage: Usage,
    error: Option<String>,
}

impl Pi {
    fn finish(&mut self) -> Step {
        let end = self.error.take().map_or(Event::Done, Event::Failed);
        Step {
            send: vec![],
            events: vec![Event::Usage(self.usage), end],
        }
    }
}

impl Protocol for Pi {
    fn start(&mut self) -> Step {
        Step::send(json!({"type": "get_state"}))
    }

    fn prompt(&mut self, prompt: &str) -> Step {
        *self = Pi::default();
        Step::send(json!({"type": "prompt", "message": prompt}))
    }

    fn receive(&mut self, message: &Value) -> Step {
        match message["type"].as_str() {
            Some("response") if message["success"] == false => {
                Step::event(Event::Failed(text(&message["error"])))
            }
            Some("response") if message["command"] == "get_state" => Step::event(Event::Ready),
            // Nothing else follows a prompt that pi handled itself.
            Some("response") if message["data"]["disposition"] == "handled" => self.finish(),
            Some("message_update") if message["assistantMessageEvent"]["type"] == "text_delta" => {
                Step::event(Event::Text(text(
                    &message["assistantMessageEvent"]["delta"],
                )))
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
                    .then(|| {
                        reply["errorMessage"]
                            .as_str()
                            .unwrap_or("stopped")
                            .to_owned()
                    });
                Step::default()
            }
            Some("auto_retry_start") => Step::event(Event::Notice(format!(
                "trying again: {}",
                text(&message["errorMessage"])
            ))),
            Some("tool_execution_start") => Step::event(Event::Tool(text(&message["toolName"]))),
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
        pi.prompt("hi");
        let failed = json!({"type": "message_end", "message": {"role": "assistant",
            "stopReason": "error", "errorMessage": "overloaded", "usage": {}}});
        assert!(pi.receive(&failed).events.is_empty());
        let good = json!({"type": "message_end", "message": {"role": "assistant",
            "stopReason": "stop", "usage": {"input": 5, "cacheRead": 10, "output": 2}}});
        pi.receive(&good);
        assert_eq!(
            pi.receive(&json!({"type": "agent_settled"})).events,
            [
                Event::Usage(Usage {
                    input: 15,
                    cached: 10,
                    output: 2
                }),
                Event::Done
            ]
        );
    }

    #[test]
    fn refuses_a_claude_plan_login() {
        let dir = std::env::temp_dir().join(format!("chameleon-pi-test-{}", std::process::id()));
        let config = |key: &str| Config {
            agent_dir: dir.clone(),
            cwd: dir.clone(),
            source: Source::Endpoint {
                url: "http://localhost".into(),
                key: Some(key.into()),
            },
            model: "m".into(),
            system_prompt: String::new(),
        };
        assert!(launch(&config("sk-ant-oat01-fake")).is_err());
        assert!(launch(&config("sk-ant-api03-fake")).is_ok());
        let models = fs::read_to_string(dir.join("models.json")).unwrap();
        assert!(
            !models.contains("fake"),
            "the key must not be written to disk"
        );
        fs::write(
            dir.join("auth.json"),
            r#"{"anthropic":{"access":"sk-ant-oat01-fake"}}"#,
        )
        .unwrap();
        assert!(launch(&config("fine")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
