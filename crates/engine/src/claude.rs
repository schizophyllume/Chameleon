//! Claude Code, run as the user's own unmodified `claude` program.
//!
//! The user signs in through Claude Code. Never read or store that login here.

use crate::work::{Freedom, Work, marked, short};
use crate::{
    Agent, CHECK, Event, Launch, Message, Protocol, Step, TOOL_SECONDS, Usage, count, text,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Leaves out Claude Code's own tools and the user's Claude Code settings.
pub fn launch(agent: &Agent) -> io::Result<Launch> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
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

#[derive(Default)]
pub struct Claude {
    /// Messages that joined the reply and haven't been read yet, by ID.
    joined: Vec<String>,
    last_id: u64,
    /// How many tools are running.
    tools: usize,
    /// Whether what's being written was thrown away.
    cutting: bool,
    stopping: bool,
    /// Whether a joined message is about to start again what was stopped.
    stop_again: bool,
    usage: Usage,
}

fn said(message: &Message) -> Value {
    let images = message.images.iter().map(|image| {
        json!({"type": "image", "source":
            {"type": "base64", "media_type": image.mime, "data": image.data}})
    });
    let content: Vec<Value> =
        images.chain([json!({"type": "text", "text": message.text})]).collect();
    json!({"type": "user", "message": {"role": "user", "content": content}})
}

fn interrupt() -> Step {
    Step::send(json!({"type": "control_request", "request_id": "stop",
        "request": {"subtype": "interrupt"}}))
}

impl Protocol for Claude {
    fn start(&mut self) -> Step {
        // Claude Code says nothing until it gets a message.
        Step::event(Event::Ready)
    }

    fn prompt(&mut self, message: &Message) -> Step {
        *self = Claude { last_id: self.last_id, ..Claude::default() };
        Step::send(said(message))
    }

    fn asks_again(&self) -> bool {
        true
    }

    fn can_join(&self) -> bool {
        true
    }

    fn can_cut(&self) -> bool {
        // Stopping a tool halfway could leave a mess, and it's read as soon as the tool is done.
        self.tools == 0 && self.joined.is_empty()
    }

    fn join(&mut self, message: &Message, cut: bool) -> Step {
        self.last_id += 1;
        let id = format!("00000000-0000-4000-8000-{:012x}", self.last_id);
        self.cutting |= cut;
        let mut send = said(message);
        send["uuid"] = id.clone().into();
        send["priority"] = if cut { "now" } else { "next" }.into();
        self.joined.push(id);
        Step::send(send)
    }

    fn stop(&mut self) -> Step {
        self.stopping = true;
        interrupt()
    }

    fn receive(&mut self, message: &Value) -> Step {
        // Messages from subagents have a parent.
        if !message["parent_tool_use_id"].is_null() {
            return Step::default();
        }
        match message["type"].as_str() {
            Some("stream_event") => {
                let delta = &message["event"]["delta"];
                if delta["type"] == "text_delta" && !self.cutting {
                    return Step::event(Event::Text(text(&delta["text"])));
                }
                let block = &message["event"]["content_block"];
                if block["type"] == "tool_use" {
                    self.tools += 1;
                    return Step::event(Event::Tool(text(&block["name"])));
                }
                Step::default()
            }
            // It repeats each message once it's been read.
            Some("user") if message["isReplay"] == true => {
                let id = message["uuid"].as_str().unwrap_or_default();
                let before = self.joined.len();
                self.joined.retain(|one| one != id);
                match self.stop_again && self.joined.len() < before {
                    true => interrupt(),
                    false => Step::default(),
                }
            }
            Some("user") => {
                let parts = message["message"]["content"].as_array().into_iter().flatten();
                let done = parts.filter(|part| part["type"] == "tool_result").count();
                self.tools = self.tools.saturating_sub(done);
                Step::default()
            }
            Some("system") if message["subtype"] == "init" => match message["model"].as_str() {
                Some(model) => Step::event(Event::Model(model.into())),
                None => Step::default(),
            },
            Some("system") if message["subtype"] == "api_retry" => {
                Step::event(Event::Notice("Claude Code hit an error and is trying again".into()))
            }
            Some("result") => self.result(message),
            _ => Step::default(),
        }
    }
}

impl Claude {
    fn result(&mut self, message: &Value) -> Step {
        let usage = &message["usage"];
        let cached = count(&usage["cache_read_input_tokens"]);
        self.usage.input +=
            count(&usage["input_tokens"]) + count(&usage["cache_creation_input_tokens"]) + cached;
        self.usage.cached += cached;
        self.usage.output += count(&usage["output_tokens"]);
        self.tools = 0;
        let cut = std::mem::take(&mut self.cutting);
        let end = if !self.joined.is_empty() {
            // It goes straight on with the ones it hasn't read.
            self.stop_again = self.stopping;
            Event::Text(if cut { "" } else { "\n\n" }.into())
        } else if message["is_error"] == true {
            let reason = message["result"].as_str().map(String::from);
            Event::Failed(reason.unwrap_or_else(|| message["errors"].to_string()))
        } else {
            Event::Done
        };
        Step { send: vec![], events: vec![Event::Usage(self.usage), end] }
    }
}

/// For a project: everything Claude Code has, set up the way the user has it.
pub fn work(work: &Work) -> Launch {
    let mode = match work.freedom {
        Freedom::Look => "manual",
        Freedom::Edit => "acceptEdits",
        Freedom::Safe => "auto",
        Freedom::All => "bypassPermissions",
    };
    let mut args: Vec<String> = [
        "-p",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompts=host",
        "--permission-prompt-tool=stdio",
        // The window can only say yes or no, so it asks in words.
        "--disallowedTools=AskUserQuestion",
    ]
    .map(String::from)
    .to_vec();
    args.push(format!("--permission-mode={mode}"));
    args.extend(work.model.iter().map(|model| format!("--model={model}")));
    args.extend(work.resume.iter().map(|chat| format!("--resume={chat}")));
    Launch { program: "claude".into(), args, cwd: work.folder.clone(), ..Launch::default() }
}

/// Claude Code in a project.
pub struct Worker {
    folder: PathBuf,
    /// What it asked to do, which goes back with a yes.
    asked: HashMap<String, Value>,
    claude: Claude,
}

impl Worker {
    pub fn new(folder: PathBuf) -> Worker {
        Worker { folder, asked: HashMap::new(), claude: Claude::default() }
    }
}

impl Protocol for Worker {
    fn start(&mut self) -> Step {
        self.claude.start()
    }

    fn prompt(&mut self, message: &Message) -> Step {
        self.claude.prompt(message)
    }

    fn stop(&mut self) -> Step {
        self.claude.stop()
    }

    fn receive(&mut self, message: &Value) -> Step {
        let id = || text(&message["request_id"]);
        match message["type"].as_str() {
            Some("control_request") if message["request"]["subtype"] == "can_use_tool" => {
                let request = &message["request"];
                self.asked.insert(id(), request["input"].clone());
                let what = wants(&text(&request["tool_name"]), &request["input"], &self.folder);
                Step::event(Event::Ask { id: id(), what })
            }
            Some("control_cancel_request") => {
                self.asked.remove(&id());
                Step::event(Event::Unask(id()))
            }
            // These come before anyone knows what the tool's for.
            Some("stream_event") if message["event"]["content_block"]["type"] == "tool_use" => {
                Step::default()
            }
            Some("assistant") if message["parent_tool_use_id"].is_null() => {
                let parts = message["message"]["content"].as_array().into_iter().flatten();
                let tools = parts.filter(|part| part["type"] == "tool_use");
                let using = tools.map(|part| Event::Using {
                    tool: text(&part["name"]),
                    on: used_on(&part["input"], &self.folder),
                });
                Step { send: vec![], events: using.collect() }
            }
            Some("system") if message["subtype"] == "init" => {
                let mut step = self.claude.receive(message);
                step.events.push(Event::Chat(text(&message["session_id"])));
                step
            }
            Some("system") if message["subtype"] == "compact_boundary" => Step::event(
                Event::Notice("The chat got long, so Claude Code summed up the start of it".into()),
            ),
            _ => self.claude.receive(message),
        }
    }

    fn answer(&mut self, id: &str, allow: bool) -> Step {
        let Some(input) = self.asked.remove(id) else { return Step::default() };
        let answer = match allow {
            true => json!({"behavior": "allow", "updatedInput": input}),
            false => json!({"behavior": "deny", "message": "The user said no."}),
        };
        Step::send(json!({"type": "control_response", "response":
            {"subtype": "success", "request_id": id, "response": answer}}))
    }
}

/// What a tool is being used on, on one line.
fn used_on(input: &Value, folder: &Path) -> String {
    let path = ["file_path", "notebook_path", "path"].iter().find_map(|key| input[key].as_str());
    let other = ["command", "pattern", "description", "url", "query", "skill"];
    // A search has a path too, but the words matter more.
    let words = other.iter().find_map(|key| input[key].as_str());
    let on = words.map(String::from).or_else(|| path.map(|path| short(path, folder)));
    on.unwrap_or_default().lines().next().unwrap_or_default().to_owned()
}

/// What a tool would do, as the user is asked about it.
fn wants(tool: &str, input: &Value, folder: &Path) -> String {
    let path = || short(input["file_path"].as_str().unwrap_or_default(), folder);
    match tool {
        "Bash" | "PowerShell" => format!("run a command\n{}", text(&input["command"])),
        "Edit" => {
            let (old, new) = (marked('-', &input["old_string"]), marked('+', &input["new_string"]));
            format!("change {}{old}{new}", path())
        }
        "Write" => format!("write {}{}", path(), marked('+', &input["content"])),
        "Read" => format!("read {}", path()),
        "WebFetch" => format!("open a page\n{}", text(&input["url"])),
        "WebSearch" => format!("search the web\n{}", text(&input["query"])),
        "ExitPlanMode" => format!("start on this plan\n{}", text(&input["plan"])),
        _ => format!("use {tool}\n{}", serde_json::to_string_pretty(input).unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_reply() {
        let mut claude = Claude::default();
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

    /// A result with one token each way.
    fn result() -> Value {
        json!({"type": "result", "usage": {"input_tokens": 1, "output_tokens": 1}})
    }

    fn read(step: &Step) -> Value {
        json!({"type": "user", "isReplay": true, "uuid": step.send[0]["uuid"], "message": {}})
    }

    #[test]
    fn a_message_joins_what_they_are_writing() {
        let mut claude = Claude::default();
        claude.prompt(&"hi".into());
        assert!(claude.can_cut());
        let now = claude.join(&"wait".into(), true);
        assert!(now.send[0]["priority"] == "now");
        let delta = json!({"type": "stream_event", "event":
            {"delta": {"type": "text_delta", "text": "lost"}}});
        assert!(claude.receive(&delta).events.is_empty());
        assert!(!claude.receive(&result()).events.contains(&Event::Done), "it goes on");
        claude.receive(&read(&now));
        let both = Usage { input: 2, cached: 0, output: 2 };
        assert_eq!(claude.receive(&result()).events, [Event::Usage(both), Event::Done]);
    }

    #[test]
    fn a_message_waits_for_a_tool() {
        let mut claude = Claude::default();
        claude.prompt(&"hi".into());
        let tool = json!({"type": "stream_event", "event":
            {"content_block": {"type": "tool_use", "name": "keep"}}});
        claude.receive(&tool);
        assert!(!claude.can_cut());
        let next = claude.join(&"wait".into(), false);
        assert!(next.send[0]["priority"] == "next");
        claude.receive(&json!({"type": "user", "message": {"content": [{"type": "tool_result"}]}}));
        claude.receive(&read(&next));
        assert!(claude.receive(&result()).events.contains(&Event::Done));
    }

    #[test]
    fn stopping_also_stops_what_joined() {
        let mut claude = Claude::default();
        claude.prompt(&"hi".into());
        let next = claude.join(&"wait".into(), false);
        claude.stop();
        assert!(!claude.receive(&result()).events.contains(&Event::Done));
        assert_eq!(claude.receive(&read(&next)).send[0]["request"]["subtype"], "interrupt");
        assert!(claude.receive(&result()).events.contains(&Event::Done));
    }

    #[test]
    fn asks_before_a_tool_in_a_project() {
        let mut worker = Worker::new("/pond".into());
        let input = json!({"file_path": "/pond/a/b.md", "old_string": "x", "new_string": "y\nz"});
        let ask = json!({"type": "control_request", "request_id": "r1", "request":
            {"subtype": "can_use_tool", "tool_name": "Edit", "input": input}});
        let what = "change a/b.md\n- x\n+ y\n+ z".into();
        assert_eq!(worker.receive(&ask).events, [Event::Ask { id: "r1".into(), what }]);
        let answer = &worker.answer("r1", true).send[0]["response"];
        assert_eq!(
            (&answer["request_id"], &answer["response"]["updatedInput"]),
            (&json!("r1"), &input)
        );
        assert!(worker.answer("r1", true).send.is_empty(), "only once");

        let using = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content":
            [{"type": "tool_use", "name": "Bash", "input": {"command": "ls\npwd"}}]}});
        let on = "ls".into();
        assert_eq!(worker.receive(&using).events, [Event::Using { tool: "Bash".into(), on }]);
        let init = json!({"type": "system", "subtype": "init", "model": "m", "session_id": "s"});
        assert_eq!(worker.receive(&init).events[1], Event::Chat("s".into()));
    }

    #[test]
    fn an_error_is_not_a_reply() {
        let result = json!({"type": "result", "subtype": "success", "is_error": true,
            "result": "Not logged in", "usage": {}});
        assert_eq!(
            Claude::default().receive(&result).events[1],
            Event::Failed("Not logged in".into())
        );
    }
}
