//! Claude Code, run as the user's own unmodified `claude` program.
//!
//! The user signs in through Claude Code. Never read or store that login here.

use crate::{Event, Launch, Protocol, Step, Usage, count, text};
use serde_json::{Value, json};
use std::path::PathBuf;

/// A chat with no tools and none of the user's own Claude Code settings.
pub fn launch(cwd: PathBuf, model: Option<&str>, system_prompt: &str) -> Launch {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--permission-prompts",
        "none",
        "--setting-sources=",
        "--tools=",
    ]
    .map(String::from)
    .to_vec();
    args.push(format!("--system-prompt={system_prompt}"));
    if let Some(model) = model {
        args.push(format!("--model={model}"));
    }
    Launch {
        program: "claude".into(),
        args,
        cwd,
        ..Launch::default()
    }
}

#[derive(Default)]
pub struct Claude;

impl Protocol for Claude {
    fn start(&mut self) -> Step {
        // Claude Code says nothing until it gets a message.
        Step::event(Event::Ready)
    }

    fn prompt(&mut self, prompt: &str) -> Step {
        Step::send(json!({"type": "user", "message": {"role": "user", "content": prompt}}))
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
            Some("system") if message["subtype"] == "api_retry" => Step::event(Event::Notice(
                "Claude Code hit an error and is trying again".into(),
            )),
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
        let delta = json!({"type": "stream_event", "parent_tool_use_id": null, "event":
            {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hello"}}});
        assert_eq!(claude.receive(&delta).events, [Event::Text("hello".into())]);
        let result = json!({"type": "result", "is_error": false, "result": "hello", "usage":
            {"input_tokens": 2, "cache_creation_input_tokens": 548,
             "cache_read_input_tokens": 100, "output_tokens": 4}});
        assert_eq!(
            claude.receive(&result).events,
            [
                Event::Usage(Usage {
                    input: 650,
                    cached: 100,
                    output: 4
                }),
                Event::Done
            ]
        );
    }

    #[test]
    fn an_error_is_not_a_reply() {
        let result = json!({"type": "result", "subtype": "success", "is_error": true,
            "result": "Not logged in", "usage": {}});
        assert_eq!(
            Claude.receive(&result).events[1],
            Event::Failed("Not logged in".into())
        );
    }
}
