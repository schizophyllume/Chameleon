//! Claude Code, run as the user's own unmodified `claude` program.
//!
//! The user signs in through Claude Code. Never read or store that login here.

use crate::{
    Agent, CHECK, Event, Launch, Message, Protocol, Step, TOOL_SECONDS, Usage, count, text,
};
use serde_json::{Value, json};
use std::{fs, io};

/// Leaves out Claude Code's own tools and the user's Claude Code settings.
pub fn launch(agent: &Agent) -> io::Result<Launch> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--verbose",
        "--include-partial-messages",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--permission-prompts=none",
        "--setting-sources=",
        "--tools=",
    ]
    .map(String::from)
    .to_vec();
    // Files, because Windows limits how long a command can be.
    let instructions = agent.scratch.join("instructions.md");
    fs::write(&instructions, &agent.instructions)?;
    args.push(format!("--system-prompt-file={}", instructions.display()));
    if let Some(tools) = &agent.tools {
        let config = agent.scratch.join("claude-mcp.json");
        fs::write(&config, json!({"mcpServers": {"chameleon": tools.config()}}).to_string())?;
        args.push(format!("--mcp-config={}", config.display()));
        if tools.check {
            let settings = agent.scratch.join("claude-settings.json");
            fs::write(&settings, json!({"hooks": hooks()}).to_string())?;
            args.push(format!("--settings={}", settings.display()));
            args.push("--permission-mode=auto".into());
        } else {
            args.push("--allowedTools=mcp__chameleon".into());
        }
    }
    if let Some(model) = &agent.model {
        args.push(format!("--model={model}"));
    }
    Ok(Launch {
        program: "claude".into(),
        args,
        env: vec![
            ("MCP_TOOL_TIMEOUT".into(), (TOOL_SECONDS * 1000).to_string()),
            // Its own memory goes by folder, so an agent could get what it saved about the user's work.
            ("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into()),
            (
                "CLAUDE_CODE_PROMPT_CACHE_TTL".into(),
                if agent.long_cache { "1h" } else { "5m" }.into(),
            ),
        ],
        cwd: agent.cwd.clone(),
        ..Launch::default()
    })
}

/// Auto mode refuses what looks risky. These let Chameleon ask the user instead.
fn hooks() -> Value {
    let hook = json!([{"matcher": "mcp__chameleon__.*", "hooks": [{
        "type": "mcp_tool", "server": "chameleon", "tool": CHECK, "timeout": TOOL_SECONDS,
        "input": {"event": "${hook_event_name}", "mode": "${permission_mode}",
            "tool": "${tool_name}", "arguments": "${tool_input}", "why": "${reason}"}}]}]);
    // It turns to PermissionRequest after it has refused a few times in a row.
    json!({"PreToolUse": hook, "PermissionDenied": hook, "PermissionRequest": hook})
}

pub struct Claude;

impl Protocol for Claude {
    fn start(&mut self) -> Step {
        // Claude Code says nothing until it gets a message.
        Step::event(Event::Ready)
    }

    fn prompt(&mut self, message: &Message) -> Step {
        let images = message.images.iter().map(|image| {
            json!({"type": "image", "source":
                {"type": "base64", "media_type": image.mime, "data": image.data}})
        });
        let content: Vec<Value> =
            images.chain([json!({"type": "text", "text": message.text})]).collect();
        Step::send(json!({"type": "user", "message": {"role": "user", "content": content}}))
    }

    fn stop(&mut self) -> Step {
        Step::send(json!({"type": "control_request", "request_id": "stop",
            "request": {"subtype": "interrupt"}}))
    }

    fn receive(&mut self, message: &Value) -> Step {
        // Messages from subagents have a parent.
        if !message["parent_tool_use_id"].is_null() {
            return Step::default();
        }
        match message["type"].as_str() {
            Some("stream_event") => {
                let delta = &message["event"]["delta"];
                if delta["type"] == "text_delta" {
                    return Step::event(Event::Text(text(&delta["text"])));
                }
                let block = &message["event"]["content_block"];
                if block["type"] == "tool_use" {
                    return Step::event(Event::Tool(text(&block["name"])));
                }
                Step::default()
            }
            Some("system") if message["subtype"] == "init" => match message["model"].as_str() {
                Some(model) => Step::event(Event::Model(model.into())),
                None => Step::default(),
            },
            Some("system") if message["subtype"] == "api_retry" => {
                Step::event(Event::Notice("Claude Code hit an error and is trying again".into()))
            }
            Some("result") => {
                let usage = &message["usage"];
                let cached = count(&usage["cache_read_input_tokens"]);
                let end = if message["is_error"] == true {
                    let reason = message["result"].as_str().map(String::from);
                    Event::Failed(reason.unwrap_or_else(|| message["errors"].to_string()))
                } else {
                    Event::Done
                };
                Step {
                    send: vec![],
                    events: vec![
                        Event::Usage(Usage {
                            input: count(&usage["input_tokens"])
                                + count(&usage["cache_creation_input_tokens"])
                                + cached,
                            cached,
                            output: count(&usage["output_tokens"]),
                        }),
                        end,
                    ],
                }
            }
            _ => Step::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_reply() {
        let mut claude = Claude;
        let init = json!({"type": "system", "subtype": "init", "model": "claude-haiku-5-5"});
        assert_eq!(claude.receive(&init).events, [Event::Model("claude-haiku-5-5".into())]);
        let delta = json!({"type": "stream_event", "parent_tool_use_id": null, "event":
            {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hello"}}});
        assert_eq!(claude.receive(&delta).events, [Event::Text("hello".into())]);
        let result = json!({"type": "result", "is_error": false, "result": "hello", "usage":
            {"input_tokens": 2, "cache_creation_input_tokens": 548,
             "cache_read_input_tokens": 100, "output_tokens": 4}});
        assert_eq!(
            claude.receive(&result).events,
            [Event::Usage(Usage { input: 650, cached: 100, output: 4 }), Event::Done]
        );
    }

    #[test]
    fn an_error_is_not_a_reply() {
        let result = json!({"type": "result", "subtype": "success", "is_error": true,
            "result": "Not logged in", "usage": {}});
        assert_eq!(Claude.receive(&result).events[1], Event::Failed("Not logged in".into()));
    }
}
