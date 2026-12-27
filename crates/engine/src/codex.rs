//! Codex, run as the user's own unmodified `codex` program through its app server.

use crate::work::{Freedom, Work, short};
use crate::{
    Agent, Context, Event, Launch, Message, Protocol, Refused, Step, TOOL_SECONDS, Usage, Web,
    count, text,
};
use serde_json::{Value, json};
use std::collections::HashMap;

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

/// For a project: everything Codex has, set up the way the user has it.
pub fn work(work: &Work) -> Launch {
    Launch {
        program: "codex".into(),
        args: vec!["app-server".into()],
        cwd: work.folder.clone(),
        ..Launch::default()
    }
}

enum Kind {
    /// Without Codex's own shell.
    Agent(Agent),
    Work(Work),
}

pub struct Codex {
    kind: Kind,
    /// What it asked, by the ID it's known by here. Codex's own can be a number.
    asked: HashMap<String, Value>,
    /// The changes it's making, by item, because its questions don't say.
    changes: HashMap<String, String>,
    thread: String,
    turn: String,
    next_id: u64,
    usage: Usage,
    /// Messages that joined the reply, by request, until Codex says it has them.
    /// None if it no longer matters.
    joining: Vec<(u64, Option<Value>)>,
    /// The ones it turned down, which start a reply of their own.
    late: Vec<Value>,
    stopping: bool,
    /// Whether it has said something since it last used a tool.
    spoke: bool,
}

fn said(message: &Message) -> Vec<Value> {
    let images =
        message.images.iter().map(|image| json!({"type": "localImage", "path": image.path}));
    images.chain([json!({"type": "text", "text": message.text})]).collect()
}

impl Codex {
    pub fn new(agent: Agent) -> Self {
        Codex::of(Kind::Agent(agent))
    }

    pub fn working(work: Work) -> Self {
        Codex::of(Kind::Work(work))
    }

    fn of(kind: Kind) -> Self {
        Codex {
            kind,
            asked: HashMap::new(),
            changes: HashMap::new(),
            thread: String::new(),
            turn: String::new(),
            next_id: FIRST_TURN,
            usage: Usage::default(),
            joining: vec![],
            late: vec![],
            stopping: false,
            spoke: false,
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
        self.usage = Usage::default();
        self.forget_joining();
        (self.stopping, self.spoke) = (false, false);
        self.turn(said(message))
    }

    fn can_join(&self) -> bool {
        // Before that there's nothing to join.
        !self.turn.is_empty()
    }

    /// Codex reads it after what it's writing, or after the tool it's using.
    fn join(&mut self, message: &Message, _cut: bool) -> Step {
        let id = self.next_id;
        self.next_id += 1;
        let input = said(message);
        self.joining.push((id, Some(input.clone().into())));
        let send = json!({"id": id, "method": "turn/steer", "params":
            {"threadId": self.thread, "expectedTurnId": self.turn, "input": input}});
        Step::send(send)
    }

    fn stop(&mut self) -> Step {
        self.stopping = true;
        let id = self.next_id;
        self.next_id += 1;
        Step::send(json!({"id": id, "method": "turn/interrupt",
            "params": {"threadId": self.thread, "turnId": self.turn}}))
    }

    fn receive(&mut self, message: &Value) -> Step {
        let params = &message["params"];
        match (message["method"].as_str(), message.get("id")) {
            (Some(method), Some(id)) if self.can_ask(method) => {
                let name = id.to_string();
                self.asked.insert(name.clone(), id.clone());
                let what = self.wants(method, params);
                Step::event(Event::Ask { id: name, what })
            }
            // Something else, or an agent, which never needs to ask here.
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
            (Some("serverRequest/resolved"), None) => {
                let id = params["requestId"].to_string();
                match self.asked.remove(&id) {
                    Some(_) => Step::event(Event::Unask(id)),
                    None => Step::default(),
                }
            }
            (Some("item/started"), None) if self.folder().is_some() => self.using(&params["item"]),
            (Some("item/started"), None) => match params["item"]["type"].as_str() {
                // Otherwise it runs into the last one.
                Some("agentMessage") => match std::mem::replace(&mut self.spoke, true) {
                    true => Step::event(Event::Break),
                    false => Step::default(),
                },
                Some("mcpToolCall") => {
                    self.spoke = false;
                    Step::event(Event::Tool(text(&params["item"]["tool"])))
                }
                Some("webSearch") => {
                    self.spoke = false;
                    Step::event(Event::Tool("WebSearch".into()))
                }
                Some(kind @ ("commandExecution" | "fileChange")) => {
                    Step::event(Event::Tool(kind.into()))
                }
                _ => Step::default(),
            },
            // What it's for is only known at the end.
            (Some("item/completed"), None)
                if self.folder().is_none() && params["item"]["type"] == "webSearch" =>
            {
                let item = &params["item"];
                let page = item["action"]["url"].as_str().filter(|url| !url.is_empty());
                let (tool, on) = match page {
                    Some(url) => ("WebFetch", url.into()),
                    None => ("WebSearch", text(&item["query"])),
                };
                Step::event(Event::Using { tool: tool.into(), on })
            }
            // One of these arrives for every request, and a reply can take several.
            (Some("thread/tokenUsage/updated"), None) => {
                let last = &params["tokenUsage"]["last"];
                let most = params["tokenUsage"]["modelContextWindow"].as_u64();
                let context = Context::event(count(&last["totalTokens"]), most);
                // An earlier chat starts by repeating the count for its last reply.
                if params["turnId"] != *self.turn {
                    return Step { send: vec![], events: context.into_iter().collect() };
                }
                self.usage.input += count(&last["inputTokens"]);
                self.usage.cached += count(&last["cachedInputTokens"]);
                self.usage.output += count(&last["outputTokens"]);
                let usage = Event::Usage(self.usage);
                Step { send: vec![], events: [usage].into_iter().chain(context).collect() }
            }
            // A final error also arrives in turn/completed.
            (Some("error"), None) if params["willRetry"] == true => {
                Step::event(Event::Notice(reason(&params["error"]["message"])))
            }
            (Some("model/rerouted"), None) => {
                let to = text(&params["toModel"]);
                let model = text(&params["fromModel"]);
                let refused = Refused { model, to: Some(to.clone()), why: None };
                Step { send: vec![], events: vec![Event::Refused(refused), Event::Model(to)] }
            }
            (Some("turn/completed"), None) => {
                let turn = &params["turn"];
                self.turn.clear();
                if turn["status"] == "completed" && !self.stopping {
                    if !self.late.is_empty() {
                        return self.start_late();
                    }
                    if self.is_joining() {
                        // It ended first, so the answer to each is still to come.
                        return Step::default();
                    }
                }
                self.forget_joining();
                let end = match turn["status"].as_str() {
                    Some("completed") => Event::Done,
                    Some("interrupted") => Event::Failed("stopped".into()),
                    _ => Event::Failed(reason(&turn["error"]["message"])),
                };
                let why = turn["error"]["codexErrorInfo"].as_str();
                let refused = matches!(why, Some("cyberPolicy" | "misalignmentPolicyViolation"));
                let refused = refused.then(|| Event::Refused(Refused::default()));
                Step { send: vec![], events: refused.into_iter().chain([end]).collect() }
            }
            _ => Step::default(),
        }
    }

    fn answer(&mut self, id: &str, allow: bool) -> Step {
        let Some(id) = self.asked.remove(id) else { return Step::default() };
        let decision = if allow { "accept" } else { "decline" };
        Step::send(json!({"id": id, "result": {"decision": decision}}))
    }
}

impl Codex {
    fn turn(&mut self, input: Vec<Value>) -> Step {
        let id = self.next_id;
        self.next_id += 1;
        self.turn.clear();
        Step::send(json!({"id": id, "method": "turn/start",
            "params": {"threadId": self.thread, "input": input}}))
    }

    fn is_joining(&self) -> bool {
        self.joining.iter().any(|(_, input)| input.is_some())
    }

    fn forget_joining(&mut self) {
        self.joining.iter_mut().for_each(|(_, input)| *input = None);
        self.late.clear();
    }

    fn start_late(&mut self) -> Step {
        let late = std::mem::take(&mut self.late);
        self.turn(late.into_iter().flat_map(|input| input.as_array().cloned()).flatten().collect())
    }

    /// Codex's answer to a message that joined. It says no if the reply has just ended.
    fn joined(&mut self, input: Value, refused: bool) -> Step {
        if refused {
            self.late.push(input);
        }
        match self.turn.is_empty() && !self.is_joining() {
            true if self.stopping || self.late.is_empty() => Step::event(Event::Done),
            true => self.start_late(),
            false => Step::default(),
        }
    }

    /// The project it's in.
    fn folder(&self) -> Option<&std::path::Path> {
        match &self.kind {
            Kind::Agent(_) => None,
            Kind::Work(work) => Some(&work.folder),
        }
    }

    fn can_ask(&self, method: &str) -> bool {
        let known = ["item/commandExecution/requestApproval", "item/fileChange/requestApproval"];
        self.folder().is_some() && known.contains(&method)
    }

    fn wants(&self, method: &str, params: &Value) -> String {
        let why = params["reason"].as_str().map(|why| format!("\n\n{why}")).unwrap_or_default();
        if method == "item/commandExecution/requestApproval" {
            return format!("run a command\n{}{why}", plain(&text(&params["command"])));
        }
        let changes = self.changes.get(&text(&params["itemId"])).cloned().unwrap_or_default();
        format!("change files\n{changes}{why}")
    }

    fn using(&mut self, item: &Value) -> Step {
        let folder = self.folder().map(std::path::Path::to_owned).unwrap_or_default();
        let (tool, on) = match item["type"].as_str() {
            Some("commandExecution") => ("Bash", plain(&text(&item["command"]))),
            Some("fileChange") => {
                let changes = item["changes"].as_array().cloned().unwrap_or_default();
                let path = |change: &Value| short(&text(&change["path"]), &folder);
                let all =
                    changes.iter().map(|one| format!("{}\n{}", path(one), text(&one["diff"])));
                self.changes.insert(text(&item["id"]), all.collect::<Vec<_>>().join("\n\n"));
                ("Edit", changes.iter().map(path).collect::<Vec<_>>().join(", "))
            }
            Some("webSearch") => ("WebSearch", text(&item["query"])),
            Some("mcpToolCall") => return Step::event(Event::Tool(text(&item["tool"]))),
            _ => return Step::default(),
        };
        let on = on.lines().next().unwrap_or_default().to_owned();
        Step::event(Event::Using { tool: tool.into(), on })
    }

    fn start_work(work: &Work) -> Value {
        let (sandbox, ask) = match work.freedom {
            Freedom::Look => ("read-only", "on-request"),
            Freedom::Edit | Freedom::Safe => ("workspace-write", "on-request"),
            Freedom::All => ("danger-full-access", "never"),
        };
        let mut params = json!({"cwd": work.folder, "model": work.model, "sandbox": sandbox,
            "approvalPolicy": ask});
        let method = match &work.resume {
            Some(chat) => {
                params["threadId"] = chat.clone().into();
                params["excludeTurns"] = true.into();
                "thread/resume"
            }
            None => "thread/start",
        };
        json!({"id": START_THREAD, "method": method, "params": params})
    }

    fn response(&mut self, id: Option<u64>, message: &Value) -> Step {
        let error = message.get("error");
        if let Some(at) = self.joining.iter().position(|(one, _)| Some(*one) == id) {
            let (_, input) = self.joining.remove(at);
            return input.map_or_else(Step::default, |input| self.joined(input, error.is_some()));
        }
        if let Some(error) = error {
            return Step::event(Event::Failed(text(&error["message"])));
        }
        match id {
            Some(INITIALIZE) if let Kind::Work(work) = &self.kind => Step {
                send: vec![json!({"method": "initialized"}), Self::start_work(work)],
                events: vec![],
            },
            Some(INITIALIZE) => Step {
                send: vec![
                    json!({"method": "initialized"}),
                    json!({"id": READ_CONFIG, "method": "config/read", "params": {}}),
                ],
                events: vec![],
            },
            Some(READ_CONFIG) => {
                let Kind::Agent(agent) = &self.kind else { return Step::default() };
                // The user's own MCP servers would start too, so turn each one off.
                let theirs = message["result"]["config"]["mcp_servers"].as_object();
                let mut servers = json!({});
                for name in theirs.into_iter().flat_map(|servers| servers.keys()) {
                    servers[name] = json!({"enabled": false});
                }
                if let Some(tools) = &agent.tools {
                    let mut server = tools.config();
                    server["enabled"] = true.into();
                    server["required"] = true.into();
                    server["tool_timeout_sec"] = TOOL_SECONDS.into();
                    server["default_tools_approval_mode"] = "approve".into();
                    servers["chameleon"] = server;
                }
                // Its search opens pages too.
                let web = if agent.web.contains(&Web::Search) { "live" } else { "disabled" };
                let mut config = json!({"mcp_servers": servers, "web_search": web,
                    "agents.enabled": false, "skills.include_instructions": false,
                    "include_permissions_instructions": false,
                    "include_collaboration_mode_instructions": false});
                if let Some(effort) = &agent.effort {
                    config["model_reasoning_effort"] = effort.clone().into();
                }
                for feature in TURNED_OFF {
                    config[format!("features.{feature}")] = false.into();
                }
                let mut params = json!({"cwd": agent.cwd, "model": agent.model,
                    "sandbox": "read-only", "approvalPolicy": "never", "config": config,
                    // Instead of Codex's own, which say they're Codex and only for coding.
                    "baseInstructions": agent.instructions});
                let method = match &agent.resume {
                    Some(chat) => {
                        params["threadId"] = chat.clone().into();
                        params["excludeTurns"] = true.into();
                        "thread/resume"
                    }
                    None => {
                        params["ephemeral"] = (!agent.keep).into();
                        "thread/start"
                    }
                };
                Step::send(json!({"id": START_THREAD, "method": method, "params": params}))
            }
            Some(START_THREAD) => {
                self.thread = text(&message["result"]["thread"]["id"]);
                let model = message["result"]["model"].as_str();
                let model = model.map(|model| Event::Model(model.into()));
                let chat = Event::Chat(self.thread.clone());
                let events = model.into_iter().chain([chat, Event::Ready]);
                Step { send: vec![], events: events.collect() }
            }
            _ => Step::default(),
        }
    }
}

/// Codex shows its commands as something like `/usr/bin/bash -lc 'ls -l'`.
fn plain(command: &str) -> String {
    let inner = command.split_once(" -lc ").map(|(_, inner)| inner.trim());
    let Some(inner) = inner else { return command.into() };
    let quoted = ['\'', '"'].iter().find_map(|q| inner.strip_prefix(*q)?.strip_suffix(*q));
    quoted.unwrap_or(inner).replace("'\\''", "'")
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
            effort: Some("high".into()),
            tools: None,
            web: vec![],
            long_cache: true,
            keep: true,
            resume: None,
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
        assert_eq!(
            (&params["sandbox"], &params["ephemeral"]),
            (&json!("read-only"), &json!(false))
        );
        assert_eq!(params["config"]["features.apps"], false);
        assert_eq!(params["config"]["model_reasoning_effort"], "high");
        assert_eq!(params["config"]["mcp_servers"]["unity"]["enabled"], false);
        let step = codex
            .receive(&json!({"id": 3, "result": {"thread": {"id": "t1"}, "model": "gpt-6-luna"}}));
        let chat = Event::Chat("t1".into());
        assert_eq!(step.events, [Event::Model("gpt-6-luna".into()), chat, Event::Ready]);
        assert_eq!(codex.prompt(&"hi".into()).send[0]["params"]["threadId"], "t1");
    }

    #[test]
    fn says_when_safeguards_stop_it() {
        let ends = |why: &str| {
            let error = json!({"message": "no", "codexErrorInfo": why});
            let turn = json!({"status": "failed", "error": error});
            codex().receive(&json!({"method": "turn/completed", "params": {"turn": turn}})).events
        };
        let failed = Event::Failed("no".into());
        assert_eq!(ends("cyberPolicy"), [Event::Refused(Refused::default()), failed.clone()]);
        assert_eq!(ends("other"), [failed]);
        let swapped = codex().receive(&json!({"method": "model/rerouted", "params":
            {"fromModel": "big", "toModel": "small", "reason": "highRiskCyberActivity"}}));
        assert_eq!(swapped.events[1], Event::Model("small".into()));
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
        let begin = json!({"method": "turn/started", "params": {"turn": {"id": "u1"}}});
        let update = json!({"method": "thread/tokenUsage/updated", "params": {"turnId": "u1", "tokenUsage":
            {"last": {"inputTokens": 10, "cachedInputTokens": 4, "outputTokens": 1}}}});
        assert!(codex.receive(&update).events.is_empty(), "it's from before");
        codex.receive(&begin);
        codex.receive(&update);
        let total = Usage { input: 20, cached: 8, output: 2 };
        assert_eq!(codex.receive(&update).events, [Event::Usage(total)]);
        codex.prompt(&"next".into());
        codex.receive(&begin);
        let one = Usage { input: 10, cached: 4, output: 1 };
        assert_eq!(codex.receive(&update).events, [Event::Usage(one)]);
        let old = json!({"method": "thread/tokenUsage/updated", "params": {"turnId": "u0",
            "tokenUsage": {"last": {"totalTokens": 9}, "modelContextWindow": 100}}});
        let full = Event::Context(Context { used: 9, most: Some(100) });
        assert_eq!(codex.receive(&old).events, [full], "the chat is as full as it was");
    }

    #[test]
    fn a_message_joins_the_reply() {
        let mut codex = codex();
        let begin = json!({"method": "turn/started", "params": {"turn": {"id": "u1"}}});
        let end = json!({"method": "turn/completed", "params": {"turn": {"status": "completed"}}});
        codex.prompt(&"hi".into());
        assert!(!codex.can_join(), "it hasn't started");
        codex.receive(&begin);
        let steer = codex.join(&"wait".into(), false);
        assert_eq!(steer.send[0]["params"]["expectedTurnId"], "u1");
        codex.receive(&json!({"id": steer.send[0]["id"], "result": {}}));
        assert_eq!(codex.receive(&end).events, [Event::Done]);

        // This one came just too late.
        codex.prompt(&"hi".into());
        codex.receive(&begin);
        let steer = codex.join(&"wait".into(), false);
        assert!(codex.receive(&end).events.is_empty(), "it isn't over yet");
        let no = codex.receive(&json!({"id": steer.send[0]["id"], "error": {"message": "over"}}));
        assert_eq!(no.send[0]["method"], "turn/start");
        assert_eq!(no.send[0]["params"]["input"][0]["text"], "wait");
        codex.receive(&begin);
        assert_eq!(codex.receive(&end).events, [Event::Done]);

        // A stopped reply takes what joined with it.
        codex.prompt(&"hi".into());
        codex.receive(&begin);
        let steer = codex.join(&"wait".into(), false);
        codex.stop();
        assert_eq!(codex.receive(&end).events, [Event::Done]);
        let no = codex.receive(&json!({"id": steer.send[0]["id"], "error": {"message": "over"}}));
        assert!(no.events.is_empty() && no.send.is_empty());
    }

    #[test]
    fn works_in_a_folder_and_asks() {
        let work = |resume: Option<&str>| Work {
            folder: "/pond".into(),
            model: None,
            freedom: Freedom::Edit,
            resume: resume.map(String::from),
        };
        let start = &Codex::working(work(None)).receive(&json!({"id": 1, "result": {}})).send[1];
        assert_eq!(start["method"], "thread/start");
        assert_eq!(start["params"]["sandbox"], "workspace-write");
        let mut codex = Codex::working(work(Some("t9")));
        let resume = &codex.receive(&json!({"id": 1, "result": {}})).send[1];
        assert_eq!(
            (&resume["method"], &resume["params"]["threadId"]),
            (&json!("thread/resume"), &json!("t9"))
        );

        let item = json!({"type": "fileChange", "id": "i1", "changes":
            [{"path": "/pond/a.md", "diff": "+moss", "kind": {"type": "add"}}]});
        let step = codex.receive(&json!({"method": "item/started", "params": {"item": item}}));
        assert_eq!(step.events, [Event::Using { tool: "Edit".into(), on: "a.md".into() }]);
        let ask = json!({"id": 0, "method": "item/fileChange/requestApproval", "params":
            {"itemId": "i1"}});
        let what = "change files\na.md\n+moss".into();
        assert_eq!(codex.receive(&ask).events, [Event::Ask { id: "0".into(), what }]);
        assert_eq!(
            codex.answer("0", false).send[0],
            json!({"id": 0, "result": {"decision": "decline"}})
        );
        assert_eq!(plain("/usr/bin/bash -lc 'ls -l'"), "ls -l");
        assert_eq!(plain("ls"), "ls");
    }

    #[test]
    fn never_approves() {
        let step = codex().receive(&json!({"id": 9, "params": {},
            "method": "item/commandExecution/requestApproval"}));
        assert_eq!(step.send[0]["id"], 9);
        assert!(step.send[0].get("error").is_some());
    }
}
