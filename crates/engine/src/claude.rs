//! Claude Code, run as the user's own unmodified `claude` program.
//!
//! The user signs in through Claude Code. Never read or store that login here.

use crate::work::{Freedom, Work, marked, short};
use crate::{
    Agent, CHECK, Context, Event, Launch, Message, Protocol, Refused, Step, TOOL_SECONDS, Usage,
    Web, count, text,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

const SEARCH: &str = "WebSearch";
const OPEN: &str = "WebFetch";

/// Leaves out Claude Code's own tools, except for the web, and the user's Claude Code settings.
pub fn launch(agent: &Agent) -> io::Result<Launch> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--strict-mcp-config",
        "--permission-prompts=none",
        "--setting-sources=",
    ]
    .map(String::from)
    .to_vec();
    let web = agent.web.iter().map(|web| match web {
        Web::Search => SEARCH,
        Web::Open => OPEN,
    });
    let web = web.collect::<Vec<_>>().join(",");
    args.push(format!("--tools={web}"));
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
            args.push(format!("--allowedTools=mcp__chameleon,{web}").trim_end_matches(',').into());
        }
    }
    if let Some(model) = &agent.model {
        args.push(format!("--model={model}"));
    }
    if !agent.keep {
        args.push("--no-session-persistence".into());
    }
    if let Some(chat) = &agent.resume {
        args.push(format!("--resume={chat}"));
        // Otherwise it goes on with the instructions from when the chat began.
        args.push("--system-prompt-snapshot=off".into());
    }
    args.extend(agent.effort.iter().map(|effort| format!("--effort={effort}")));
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
    /// Whether it has yet to say it found an earlier chat.
    looking: bool,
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
    /// Whether it said that safeguards stopped this reply.
    refused: bool,
    /// How much fits in the chat, once it has said.
    most: Option<u64>,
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

const LOOK: &str = "look";
const CONTEXT: &str = "context";

/// The size in its replies can be more than it really lets a chat grow to, so this asks. It
/// doesn't use any tokens.
fn ask_context() -> Value {
    json!({"type": "control_request", "request_id": CONTEXT,
        "request": {"subtype": "get_context_usage", "detail": "summary"}})
}

fn interrupt() -> Step {
    Step::send(json!({"type": "control_request", "request_id": "stop",
        "request": {"subtype": "interrupt"}}))
}

impl Protocol for Claude {
    fn start(&mut self) -> Step {
        if self.looking {
            return Step::send(json!({"type": "control_request", "request_id": LOOK,
                "request": {"subtype": "initialize"}}));
        }
        // Claude Code says nothing until it gets a message.
        Step::event(Event::Ready)
    }

    fn prompt(&mut self, message: &Message) -> Step {
        *self = Claude { last_id: self.last_id, most: self.most, ..Claude::default() };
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
        // It skips a message with an ID that's already in the chat, even from before a restart.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let id = format!("{:08x}-0000-4000-8000-{:012x}", now as u32, self.last_id);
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
            // Chameleon knows what its own tools are used on.
            Some("assistant") => {
                let parts = message["message"]["content"].as_array().into_iter().flatten();
                let web = parts.filter(|part| part["name"] == SEARCH || part["name"] == OPEN);
                let using = web.map(|part| Event::Using {
                    tool: text(&part["name"]),
                    on: used_on(&part["input"], Path::new("")),
                });
                Step { send: vec![], events: using.chain(self.context(message)).collect() }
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
            Some("control_response") if message["response"]["request_id"] == LOOK => {
                self.looking = false;
                Step::event(Event::Ready)
            }
            // One from before it could tell only says that it can't.
            Some("control_response") if message["response"]["request_id"] == CONTEXT => {
                let now = &message["response"]["response"];
                self.most = now["maxTokens"].as_u64().or(self.most);
                let event = Context::event(count(&now["totalTokens"]), self.most);
                Step { send: vec![], events: event.into_iter().collect() }
            }
            Some("system") if message["subtype"] == "init" => {
                let model = message["model"].as_str().map(|model| Event::Model(model.into()));
                let chat = message["session_id"].as_str().map(|chat| Event::Chat(chat.into()));
                let send = if self.most.is_none() { vec![ask_context()] } else { vec![] };
                Step { send, events: model.into_iter().chain(chat).collect() }
            }
            Some("system") if message["subtype"] == "api_retry" => {
                Step::event(Event::Notice("Claude Code hit an error and is trying again".into()))
            }
            Some("system") if message["subtype"] == "model_refusal_no_fallback" => {
                self.refused = true;
                Step::event(Event::Refused(refused(message)))
            }
            // A "local" one was only for something on the side.
            Some("system")
                if message["subtype"] == "model_refusal_fallback"
                    && message["scope"] != "local" =>
            {
                let to = text(&message["fallback_model"]);
                let refused = Refused { to: Some(to.clone()), ..refused(message) };
                Step { send: vec![], events: vec![Event::Refused(refused), Event::Model(to)] }
            }
            Some("result") => self.result(message),
            _ => Step::default(),
        }
    }
}

fn refused(message: &Value) -> Refused {
    let why = ["api_refusal_explanation", "api_refusal_category"];
    let why = why.iter().find_map(|key| message[key].as_str()).map(String::from);
    Refused { model: text(&message["original_model"]), to: None, why }
}

impl Claude {
    pub fn new(agent: &Agent) -> Claude {
        Claude { looking: agent.resume.is_some(), ..Claude::default() }
    }

    /// How full the chat is after one request.
    fn context(&self, message: &Value) -> Option<Event> {
        let usage = &message["message"]["usage"];
        let parts = [
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
            "output_tokens",
        ];
        Context::event(parts.iter().map(|part| count(&usage[part])).sum(), self.most)
    }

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
            if cut { Event::Text(String::new()) } else { Event::Break }
        } else if message["is_error"] == true {
            let reason = message["result"].as_str().map(String::from);
            Event::Failed(reason.unwrap_or_else(|| message["errors"].to_string()))
        } else {
            Event::Done
        };
        // Older ones only say it here.
        let said = std::mem::take(&mut self.refused);
        let refused = message["stop_reason"] == "refusal" && !said;
        let refused = refused.then(|| Event::Refused(Refused::default()));
        let events = [Event::Usage(self.usage)].into_iter().chain(refused).chain([end]).collect();
        Step { send: vec![ask_context()], events }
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
                Step { send: vec![], events: using.chain(self.claude.context(message)).collect() }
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
    fn says_how_full_the_chat_is() {
        let mut claude = Claude::default();
        let init = json!({"type": "system", "subtype": "init"});
        assert_eq!(claude.receive(&init).send, [ask_context()]);
        let request = json!({"type": "assistant", "message": {"content": [], "usage":
            {"input_tokens": 2, "cache_creation_input_tokens": 30,
             "cache_read_input_tokens": 100, "output_tokens": 5}}});
        let context = |used, most| Event::Context(Context { used, most });
        assert_eq!(claude.receive(&request).events, [context(137, None)]);
        let said = json!({"type": "control_response", "response": {"request_id": CONTEXT,
            "response": {"totalTokens": 140, "maxTokens": 400}}});
        assert_eq!(claude.receive(&said).events, [context(140, Some(400))]);
        claude.prompt(&"next".into());
        assert_eq!(claude.receive(&request).events, [context(137, Some(400))]);
        assert!(claude.receive(&init).send.is_empty(), "it knows already");
        assert_eq!(claude.receive(&result()).send, [ask_context()], "the chat has grown");
        let old = json!({"type": "control_response", "response":
            {"request_id": CONTEXT, "subtype": "error"}});
        assert!(claude.receive(&old).events.is_empty());
    }

    #[test]
    fn says_when_safeguards_stop_it() {
        let mut claude = Claude::default();
        let mut system = json!({"type": "system", "subtype": "model_refusal_no_fallback",
            "original_model": "big", "api_refusal_category": "cyber",
            "api_refusal_explanation": null});
        let end = json!({"type": "result", "stop_reason": "refusal"});
        let stopped = Refused { model: "big".into(), to: None, why: Some("cyber".into()) };
        assert_eq!(stopped.to_string(), "the safeguards of big stopped this reply: cyber");
        assert_eq!(claude.receive(&system).events, [Event::Refused(stopped.clone())]);
        assert_eq!(claude.receive(&end).events.len(), 2, "it's said once");
        let events = claude.receive(&end).events;
        assert_eq!(events[1], Event::Refused(Refused::default()), "an older one");

        system["subtype"] = "model_refusal_fallback".into();
        system["fallback_model"] = "small".into();
        let swapped = Refused { to: Some("small".into()), ..stopped };
        let events = [Event::Refused(swapped), Event::Model("small".into())];
        assert_eq!(claude.receive(&system).events, events);
        system["scope"] = "local".into();
        assert!(claude.receive(&system).events.is_empty());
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
