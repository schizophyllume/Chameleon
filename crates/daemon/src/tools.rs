//! The agent's tools, as an MCP server: memory, keepsakes, files and the shell.
//!
//! Every engine speaks MCP, so one version works for all of them, and "ask first" means the
//! same thing everywhere.

use crate::addons::{Server, Whose, try_out};
use crate::agent::{Agent, Command, address_of};
use crate::drive;
use crate::reload::BRIDGE;
use crate::socket::ask;
use crate::wire::{Open, State, Update, WorkStatus};
use crate::{check, judge};
use chameleon_core::access::{Ask, Change, Reach};
use chameleon_core::addons::Addon;
use chameleon_core::bring::Files;
use chameleon_core::config::{Config, Words};
use chameleon_core::files::{self, invalid};
use chameleon_core::heartbeat::{Every, Heartbeat};
use chameleon_core::helpers::{Job, explain_source};
use chameleon_core::keepsakes::NewKeepsake;
use chameleon_core::keys;
use chameleon_core::memory::{self, Memory};
use chameleon_core::missed::Missed;
use chameleon_core::oldchats::{self, Chat};
use chameleon_core::profile::{EngineSettings, Own, Profile, Setting};
use chameleon_core::projects::{How, Project, Session};
use chameleon_core::skills::Skill;
use chameleon_core::transcript::Records;
use chameleon_core::userkeys::{self, Reply, UserKey};
use chameleon_core::wake::{Quiet, Rule};
use chameleon_engine::work::Coder;
use chameleon_engine::{CHECK, Image};
use serde_json::{Value, json};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

const PROTOCOLS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Answers requests until the engine goes away. They can overlap, because a question to the
/// user can take a while.
pub async fn serve(
    agent: Arc<Agent>,
    review: bool,
    input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let (sender, mut answers) = mpsc::unbounded_channel::<Value>();
    let mut changed = agent.changed.subscribe();
    let mut lines = input.split(b'\n');
    // Dropped at the end, which also drops any question that's still waiting.
    let mut requests = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            line = lines.next_segment() => {
                let Some(line) = line? else { return Ok(()) };
                if line.trim_ascii().is_empty() {
                    continue;
                }
                let (agent, sender) = (agent.clone(), sender.clone());
                requests.spawn(async move {
                    let answer = match serde_json::from_slice(&line) {
                        Ok(request) => answer(&agent, review, &request).await,
                        Err(_) => Some(json!({"jsonrpc": "2.0", "id": null,
                            "error": {"code": -32700, "message": "not JSON"}})),
                    };
                    if let Some(answer) = answer {
                        let _ = sender.send(answer);
                    }
                });
            }
            Some(answer) = answers.recv() => {
                output.write_all(format!("{answer}\n").as_bytes()).await?;
                output.flush().await?;
            }
            Ok(()) = changed.changed(), if !review => {
                let note = json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"});
                output.write_all(format!("{note}\n").as_bytes()).await?;
                output.flush().await?;
            }
            Some(_) = requests.join_next() => {}
        }
    }
}

async fn answer(agent: &Agent, review: bool, request: &Value) -> Option<Value> {
    // Notifications have no ID and need no answer.
    let id = request.get("id")?;
    let params = &request["params"];
    let failed = |error: io::Error| json!({"content": [text(agent.tell(&error.to_string()))], "isError": true});
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let wanted = params["protocolVersion"].as_str().unwrap_or_default();
            let version = PROTOCOLS.iter().find(|v| **v == wanted).unwrap_or(&PROTOCOLS[0]);
            json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": true}},
                "serverInfo": {"name": "chameleon", "version": env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        // The profile is read every time, so taking access away works straight away.
        "tools/list" => match agent.profile() {
            Ok(profile) => {
                let tools = Tools { agent, profile, review }.list().await;
                if !review {
                    agent.offered.send_replace(tools.clone());
                }
                json!({"tools": tools})
            }
            Err(error) => {
                return Some(json!({"jsonrpc": "2.0", "id": id, "error":
                    {"code": -32603, "message": error.to_string()}}));
            }
        },
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let called = match agent.profile() {
                Ok(profile) => {
                    let tools = Tools { agent, profile, review };
                    let on = tools.on(name, &params["arguments"]);
                    if !review && !on.is_empty() {
                        agent.update(Update::Tool { name: name.into(), on });
                    }
                    tools.call(name, &params["arguments"]).await
                }
                Err(error) => Err(error),
            };
            called.map_or_else(failed, |content| json!({"content": content}))
        }
        method => {
            return Some(json!({"jsonrpc": "2.0", "id": id, "error":
                {"code": -32601, "message": format!("no method called {method}")}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Every tool they have now.
pub async fn list(agent: &Agent, profile: Profile) -> Vec<Value> {
    Tools { agent, profile, review: false }.list().await
}

/// Keeps two add-ons' tools apart. Engines only allow plain letters here.
pub fn prefix(addon: &Addon) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' };
    format!("{}__", addon.id.chars().map(plain).collect::<String>())
}

/// An add-on's tool as the user is asked about it, with what it's given on lines of their own.
fn used(addon: &Addon, tool: &str, arguments: &Value) -> String {
    let mut what = format!("use {tool} from {}", addon.about.name);
    for (key, value) in arguments.as_object().into_iter().flatten() {
        let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
        what.push_str(&format!("\n{key}: {value}"));
    }
    what
}

/// Every tool Chameleon itself has for an agent, including any the user turned off.
pub fn own(profile: &Profile) -> Vec<Value> {
    let mut tools = vec![];
    if profile.skills().is_ok_and(|skills| !skills.is_empty()) {
        let file = ("file", "Another file in the skill, if SKILL.md mentions one", false);
        let skill = ("skill", "Its name", true);
        tools.push(tool("read_skill", "Read one of your skills.", &[skill, file]));
    }
    if profile.settings.helps.is_some() {
        let addon = ("addon", "The name of its folder", true);
        let about = "Run every part of an add-on once and see what happens.";
        tools.push(tool("try_addon", about, &[addon]));
        let wake_on = (
            "wake_on",
            "What it should wake them for, such as \"doorbell.rang\". Commas between several.",
            false,
        );
        let about = "Turn an add-on on for the agent you're helping. The user is asked.";
        tools.push(tool("turn_on_addon", about, &[addon, wake_on]));
        let job = (
            "job",
            "\"add-on\" to make an add-on or a skill, \"memory\" to build a memory, or \
             \"import\" to bring things in from another app",
            true,
        );
        let brief = (
            "brief",
            "Everything they need to know, because they can't see this chat: what's wanted, what \
             you found out, and where things are",
            true,
        );
        let source = ("source", "The folder or zip to import from", false);
        let about = "Get another helper for the agent you're helping, and give them a job. The \
                     user is asked. You hear back when it's done.";
        tools.push(tool("get_helper", about, &[job, brief, source]));
        let about = "Tell the helper who asked you for something how it went. Once for each time \
                     they ask.";
        tools.push(tool("report_back", about, &[("text", "What you did, and what's left", true)]));
    }
    if imports(profile) {
        let path = ("path", "The file or folder they're in", true);
        let about = "See which old chats are in a file or folder, numbered.";
        let from = ("from", "Start from this number", false);
        tools.push(tool("look_through_chats", about, &[path, from]));
        let which = ("which", "Their numbers, such as \"1, 4-9\", or \"all\"", true);
        let about = "Copy old chats into the record of the agent you're helping. The user is \
                     asked. Any that are already there are skipped.";
        tools.push(tool("bring_in_chats", about, &[path, which]));
        if profile.memory().is_some() {
            let path = ("path", "A note, or a folder of them", true);
            let about = "Copy notes into the archive of the agent you're helping, exactly as they \
                         are. The user is asked. Files that are already there aren't replaced.";
            tools.push(tool("bring_in_notes", about, &[path]));
        }
        let whole = ("text", "All of it, in the words it was written in", true);
        let about = "Give the agent you're helping their old personality, in place of what's \
                     there. The user is asked.";
        tools.push(tool("bring_in_personality", about, &[whole]));
        tools.push(tool(
            "see_their_setup",
            "See what the agent you're helping has here now: settings, folders, add-ons, skills, \
             heartbeat and the names of their keys.",
            &[],
        ));
        let path = ("path", "A file, or a folder with everything in it", true);
        let inside =
            ("into", "A folder to put it in, inside theirs. Leave it out for none.", false);
        let about = "Copy anything into the own folder of the agent you're helping: art, scripts, \
                     projects. The user is asked. Files that usually hold keys stay behind, and \
                     nothing that's there is replaced.";
        tools.push(tool("bring_in_files", about, &[path, inside]));
        let path = ("path", "The skill's folder, with a SKILL.md in it", true);
        let about = "Add a skill, and turn it on for the agent you're helping. The user is asked.";
        tools.push(tool("bring_in_skill", about, &[path]));
        let path = ("path", "The whole path of a .env file", true);
        let names = ("names", "Which ones, with commas. Leave it out to see what there is.", false);
        let about = "Bring keys in for the agent you're helping, without seeing them. The user is \
                     asked.";
        tools.push(tool("bring_in_keys", about, &[path, names]));
        tools.push(tool(
            "look_in_another_folder",
            "Ask the user to let you open one more folder. You can't change anything in it, and \
             files that usually hold keys stay closed.",
            &[("folder", "Its whole path", true), ("why", "What's in it that you need", true)],
        ));
        tools.push(tool(
            "bring_in_keepsake",
            "Copy something into the keepsakes of the agent you're helping. The user is asked.",
            &[
                ("title", "A short title", true),
                ("date", "When it's from, such as 2024-03-05", true),
                ("why", "Why it mattered to them, in their own words, if they ever said", false),
                ("who", "Who was there or who it's from", false),
                ("text", "Words to keep, exactly as they are", false),
                ("file", "The path of a picture or another file to keep", false),
            ],
        ));
    }
    // These only ask for the tools when a chat starts.
    if matches!(
        profile.settings.engine,
        EngineSettings::Codex { .. } | EngineSettings::Antigravity {}
    ) {
        let about = "Use a tool you were given after this chat started. You're told when you \
                     get one.";
        let needs = ("arguments", "What it needs, as a JSON object", false);
        tools.push(tool(BRIDGE, about, &[("tool", "Its name", true), needs]));
    }
    tools.extend(of_memory(profile));
    if profile.records().is_some() {
        tools.push(tool(
            "search_records",
            "Find messages from your past chats that contain every one of these words.",
            &[("words", "Words to look for", true)],
        ));
        tools.push(tool(
            "read_record",
            "Read a past chat, word for word. Without a name, lists them all by when they started.",
            &[
                ("name", "The chat's name from the list or a search", false),
                ("from_line", "Start from this line of it", false),
            ],
        ));
    }
    if hears_things(profile) {
        tools.push(tool(
            "suggest_wake_rule",
            "Suggest what should wake you. The user sees it and says yes or no. It replaces \
             a rule for the same thing from the same people.",
            &[
                ("on", "What happens, such as \"chat.mention\", or \"chat.*\" for all of it", true),
                ("from", "Only from these IDs. Commas between several.", false),
                ("message", "What it should tell you", false),
                (
                    "settle",
                    "Wait for this much quiet first, such as 30s, so a burst wakes you once",
                    false,
                ),
                ("at_most_every", "Such as 10m or 1h. Anything sooner arrives together.", false),
                (
                    "quiet_from",
                    "When quiet hours start, such as 23:00. What comes then wakes you after.",
                    false,
                ),
                ("quiet_to", "When they end", false),
                ("quiet_except", "IDs that still wake you then. Commas between several.", false),
                ("why", "Why you'd like it", false),
            ],
        ));
        if profile.settings.missed == Missed::Keep {
            tools.push(tool(
                "read_missed",
                "Look back through things that happened without waking you, in full. Without \
                 anything, lists the days.",
                &[
                    ("day", "A day from the list or a search", false),
                    ("from_line", "Start from this line of it", false),
                    ("words", "Find the ones that contain every one of these words", false),
                ],
            ));
        }
    }
    if profile.settings.can_edit_self {
        tools.push(tool(
            "edit_personality",
            "Change who you are: your personality, as you were given it. The user sees what you \
             change, and it counts from your next chat.",
            &[
                (
                    "old",
                    "The exact text to change. It has to be there exactly once. Leave it empty to \
                     add to the end.",
                    false,
                ),
                ("new", "What to put there", true),
            ],
        ));
    }
    if profile.settings.can_edit_self || profile.can_choose(Own::Pronouns) {
        let pronouns = ("pronouns", "Such as she/her. Empty for none.", true);
        tools.push(tool("change_pronouns", "Change your own pronouns.", &[pronouns]));
    }
    if profile.can_choose(Own::Name) {
        let name = [("name", "What you'd like to be called", true)];
        tools.push(tool("choose_name", "Choose your own name. You can do this once.", &name));
    }
    if profile.settings.keepsakes {
        tools.push(tool(
            "keep",
            "Put something in your keepsakes: a picture you were given, a moment, a letter.",
            &[
                ("title", "A short title", true),
                ("why", "Why it matters to you", true),
                ("who", "Who was there or who it's from", false),
                ("text", "Words to keep, exactly as they are", false),
                ("file", "The name of a file you were given in this chat", false),
            ],
        ));
        tools.push(tool("list_keepsakes", "See everything in your keepsakes.", &[]));
        tools.push(tool(
            "open_keepsake",
            "Look at one of your keepsakes again, pictures included.",
            &[("name", "Its name from list_keepsakes", true)],
        ));
    }
    if let Some(heartbeat) = &profile.settings.heartbeat {
        if heartbeat.can_choose_next {
            let after = [("after", "How long from now, such as 30m, 2h or 1d", true)];
            let about = "Choose when your next heartbeat comes.";
            tools.push(tool("set_next_heartbeat", about, &after));
        }
        if heartbeat.can_rewrite {
            let text = [("text", "Everything it should say", true)];
            tools.push(tool("rewrite_heartbeat", "Change what your heartbeat says.", &text));
        }
    }
    let access = &profile.settings.access;
    if access.files() {
        let start = match (&access.own, access.folders.is_empty()) {
            (Some(_), _) => "your own folder",
            (None, true) => "their home folder",
            (None, false) => "your first folder",
        };
        let relative = format!("Relative to {start}, or a full path");
        let path = ("path", relative.as_str(), true);
        tools.push(tool("list_folder", "See what's in a folder.", &[path]));
        tools.push(tool(
            "read_file",
            "Read a text file, or look at a picture.",
            &[path, ("from_line", "Start from this line of a long file", false)],
        ));
        tools.push(tool(
            "write_file",
            "Create a file, or replace everything in it.",
            &[path, ("text", "Everything the file should say", true)],
        ));
        tools.push(tool(
            "edit_file",
            "Change part of a file.",
            &[
                path,
                ("old", "The exact text to change. It has to be there exactly once.", true),
                ("new", "What to put there", true),
            ],
        ));
    }
    let keys = profile.keys().unwrap_or_default();
    let sent: Vec<_> = keys.iter().filter(|key| !key.is_handed_over()).collect();
    if !sent.is_empty() {
        let about = format!(
            "Send a web request with one of the user's keys in it. The key is added for you, and \
             you never see it. It only goes to its own site.\n{}",
            say_keys(profile, &sent)
        );
        tools.push(tool(
            "use_key",
            &about,
            &[
                ("key", "Its name", true),
                ("address", "Everything after the site, such as /v1/lights?room=2", true),
                ("method", "GET unless you say, or HEAD, POST, PUT, PATCH, DELETE", false),
                ("headers", "One on each line, such as Accept: text/plain", false),
                ("body", "What to send. It's JSON unless a Content-Type says otherwise.", false),
            ],
        ));
    }
    if access.shell {
        let place = match access.reach {
            Reach::Container => "bash, in your container",
            _ if cfg!(windows) => "PowerShell, on the user's computer",
            _ => "bash, on the user's computer",
        };
        let mut about = format!(
            "Run a command in {place}. It gets 10 minutes, and \
             anything it leaves running is stopped when it ends."
        );
        let handed: Vec<_> = keys.iter().filter(|key| key.is_handed_over()).collect();
        if !handed.is_empty() {
            about.push_str(&format!(" Keys it has:\n{}", say_keys(profile, &handed)));
        }
        tools.push(tool("run_command", &about, &[("command", "The command", true)]));
    }
    if access.projects {
        tools.extend(of_projects());
    }
    tools
}

fn of_projects() -> Vec<Value> {
    let project = ("project", "Its ID from list_projects", true);
    let session = ("session", "Its ID", true);
    let hear =
        "You're woken with what it says last, so finish what you're saying instead of waiting.";
    vec![
        tool(
            "list_projects",
            "See the user's projects and the Claude Code and Codex sessions in them.",
            &[("project", "Only this one, with every session", false)],
        ),
        tool(
            "start_session",
            &format!(
                "Give a job to a new session in a project. It's a coding agent with tools of its \
                 own, and several can work at once. {hear}"
            ),
            &[
                project,
                (
                    "brief",
                    "Everything it needs to know, because it can't see this chat. The first line \
                     is its title.",
                    true,
                ),
                ("engine", "\"claude\" or \"codex\", if not the project's usual one", false),
                ("model", "If not the project's usual one", false),
            ],
        ),
        tool(
            "message_session",
            &format!("Say something in a session, once it's done with what it's on. {hear}"),
            &[project, session, ("text", "What to say", true)],
        ),
        tool(
            "read_session",
            "Read what was said and done in a session. Without a line, gives the end.",
            &[project, session, ("from_line", "Start from this line of it", false)],
        ),
        tool(
            "stop_session",
            "Stop what a session is doing. Its chat is kept.",
            &[project, session],
        ),
    ]
}

/// How many of a project's sessions are listed, unless it's the only project asked about.
const MOST_SESSIONS: usize = 10;

fn say_session(session: &Session, status: Option<&WorkStatus>, words: &Words) -> String {
    let doing = match status {
        Some(status) if status.asks > 0 => words.tell("waiting for the user's answer"),
        Some(status) if status.state == State::Replying => "working".into(),
        Some(WorkStatus { problem: Some(problem), .. }) => format!("failed: {problem}"),
        _ => "not working".to_owned(),
    };
    format!("- {}: \"{}\", {}, {doing}", session.id, session.title, session.how.engine.name())
}

/// Each key an agent can use, and how.
pub fn say_keys(profile: &Profile, keys: &[&UserKey]) -> String {
    let access = &profile.settings.access;
    let lines = keys.iter().map(|key| match &key.site {
        // A container can't reach an address on the user's computer.
        Some(site) if access.shell && access.reach != Reach::Container => format!(
            "- {}: {site}. In a command, use ${} in place of the site, without the key.",
            key.name,
            address_of(key)
        ),
        Some(site) => format!("- {}: {site}", key.name),
        None => format!("- ${}. Don't print it or write it anywhere.", key.name),
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// A request as the user is asked about it.
fn say_request(arguments: &Value) -> String {
    let given = |key: &str| arguments[key].as_str().unwrap_or_default();
    let method = if given("method").is_empty() { "GET" } else { given("method") };
    let what = format!("use {}\n{} {}", given("key"), method.to_uppercase(), given("address"));
    [what.as_str(), given("headers"), given("body")]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn of_memory(profile: &Profile) -> Vec<Value> {
    let mut tools = vec![];
    if let Some(memory) = profile.memory() {
        let mut remember = vec![("text", "What to remember", true)];
        let mut revise = vec![
            ("old", "The exact text to change", true),
            ("new", "What to put there. Leave it empty to forget the old text.", true),
        ];
        if memory.has_archive() {
            let file = (
                "archive_file",
                "Use this file in the archive, such as \"garden\" or \"people/bill\", instead of \
                 your main memory",
                false,
            );
            remember.push(file);
            revise.push(file);
        }
        tools.push(tool(
            "remember",
            "Add something to your memory. It's saved right away.",
            &remember,
        ));
        tools.push(tool("revise_memory", "Change or remove something in your memory.", &revise));
        if memory.has_archive() {
            tools.push(tool(
                "search_archive",
                "Find lines in your archive that contain every one of these words.",
                &[("words", "Words to look for", true)],
            ));
            tools.push(tool(
                "read_archive",
                "Read a file in your archive. Without a file, lists them all.",
                &[("file", "Such as \"garden\" or \"people/bill\"", false)],
            ));
        }
    }
    tools
}

fn imports(profile: &Profile) -> bool {
    profile.settings.helps.as_ref().is_some_and(|helps| helps.job == Job::Import)
}

/// Every chat at a path. On its own thread, because some exports are huge.
async fn chats(path: PathBuf) -> io::Result<Vec<Chat>> {
    let found = tokio::task::spawn_blocking(move || oldchats::find(&path)).await??;
    if found.is_empty() {
        Err(invalid("there are no chats there that I can read"))
    } else {
        Ok(found)
    }
}

/// A path that can start with `~`.
fn home_path(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) => std::env::home_dir().unwrap_or_default().join(rest.trim_start_matches('/')),
        None => path.into(),
    }
}

/// How much of a list to show at once, in bytes.
const MOST_LISTED: usize = 40_000;

fn hears_things(profile: &Profile) -> bool {
    profile.settings.helps.is_none() && profile.hears_things()
}

pub struct Tools<'a> {
    pub agent: &'a Agent,
    pub profile: Profile,
    review: bool,
}

impl Tools<'_> {
    async fn list(&self) -> Vec<Value> {
        let words = self.agent.words();
        let ours = |mut tools: Vec<Value>| {
            tools.iter_mut().for_each(|tool| describe(tool, &words));
            tools
        };
        if self.review {
            return ours(of_memory(&self.profile));
        }
        let mut tools = self.of_addons().await;
        tools.extend(ours(own(&self.profile)));
        if !Config::load(&self.agent.home).is_ok_and(|config| config.projects) {
            let gone = of_projects();
            tools.retain(|tool| gone.iter().all(|one| one["name"] != tool["name"]));
        }
        tools.retain(|tool| self.profile.settings.can_use(tool["name"].as_str().unwrap_or("")));
        tools
    }

    /// Asks the user first, if they want to be asked about this. `whole` is `what` without
    /// anything left out, and `call` is the tool and its arguments.
    async fn may(&self, what: String, whole: &str, call: (&str, &Value)) -> io::Result<()> {
        let checked = self.agent.checked.lock().unwrap().take(call.0, call.1);
        let all = self.kind(call.0, call.1);
        if self.agent.is_allowed(&all) {
            return Ok(());
        }
        let why = match self.profile.settings.access.ask {
            Ask::Never => return Ok(()),
            Ask::Risky if checked => return Ok(()),
            Ask::Always => None,
            Ask::Risky => {
                let mut stops = self.agent.stops.subscribe();
                let risk = tokio::select! {
                    risk = judge::risk(self.agent, &self.profile, whole) => risk,
                    _ = stops.changed() => return Err(invalid("the user stopped it")),
                };
                let Some(why) = risk else { return Ok(()) };
                Some(why)
            }
        };
        self.agent.ask_each(what, why, &all).await
    }

    /// What a yes to all would cover, for something the user can be asked about.
    pub fn kind(&self, name: &str, arguments: &Value) -> String {
        match name {
            "run_command" => "commands".into(),
            "write_file" | "edit_file" => {
                let path = arguments["path"].as_str().unwrap_or_default();
                let real = self.profile.settings.access.file(path);
                let notes = imports(&self.profile)
                    && real
                        .is_ok_and(|real| self.helped_notes().is_ok_and(|n| real.starts_with(n)));
                if notes { "notes" } else { "file changes" }.into()
            }
            "try_addon" => "add-on tests".into(),
            "use_key" => format!("requests with {}", arguments["key"].as_str().unwrap_or_default()),
            _ => {
                let addons = self.profile.addons().unwrap_or_default();
                let addon = addons.iter().find(|addon| name.starts_with(&prefix(addon)));
                format!("{} tools", addon.map_or(name, |addon| &addon.about.name))
            }
        }
    }

    /// Makes a change to the user's files, once they've said yes if they want to be asked.
    async fn change(&self, change: Change, call: (&str, &Value)) -> io::Result<()> {
        if !self.profile.settings.access.is_own(change.path()) {
            self.may(change.summary.clone(), &change.whole, call).await?;
        }
        let summary = change.summary.lines().next().unwrap_or_default().to_owned();
        {
            let _changing = self.agent.changing.lock().await;
            change.make()?;
        }
        self.agent.send(Command::Did(summary));
        Ok(())
    }

    async fn server(&self, addon: &Addon) -> io::Result<Option<Arc<Server>>> {
        let (answers, user) = (self.profile.answers(&addon.id), self.agent.words().user);
        let mut servers = self.agent.servers.lock().await;
        if let Some(server) =
            servers.get(&addon.id).filter(|server| server.is_open(&answers, &user))
        {
            return Ok(Some(server.clone()));
        }
        let whose = Whose::new(&self.agent.home, &self.profile, addon);
        let server = Server::open(&whose, addon).await?.map(Arc::new);
        if let Some(server) = &server {
            servers.insert(addon.id.clone(), server.clone());
        }
        Ok(server)
    }

    /// One that doesn't work is reported, and the rest still count.
    async fn of_addons(&self) -> Vec<Value> {
        let mut tools = vec![];
        let addons = self.profile.addons().unwrap_or_else(|error| {
            self.agent.note(format!("the add-ons don't work: {error}"));
            vec![]
        });
        for addon in addons {
            match self.server(&addon).await {
                Ok(Some(server)) => tools.extend(server.tools.iter().cloned().map(|mut tool| {
                    let name = tool["name"].as_str().unwrap_or_default();
                    tool["name"] = format!("{}{name}", prefix(&addon)).into();
                    tool
                })),
                Ok(None) => {}
                Err(error) => self.agent.note(error.to_string()),
            }
        }
        tools
    }

    /// Uses an add-on's tool. None if it isn't one.
    async fn addon(&self, name: &str, arguments: &Value) -> io::Result<Option<Vec<Value>>> {
        for addon in self.profile.addons()? {
            let Some(tool) = name.strip_prefix(&prefix(&addon)) else { continue };
            let Some(server) = self.server(&addon).await? else { continue };
            let what = used(&addon, tool, arguments);
            self.may(what.clone(), &what, (name, arguments)).await?;
            self.agent.send(Command::Did(format!("{}: {tool} {arguments}", addon.about.name)));
            return server.call(tool, arguments).await.map(Some);
        }
        Ok(None)
    }

    async fn try_addon(&self, id: &str, call: (&str, &Value)) -> io::Result<String> {
        let addon = self.agent.home.addon(id)?;
        let what = format!("try {}\n{}", addon.about.name, addon.commands().join("\n"));
        self.may(what.clone(), &what, call).await?;
        // As the helper, so a mistake can't reach anyone's memories.
        let whose = Whose::new(&self.agent.home, &self.profile, &addon);
        Ok(try_out(&whose, &addon).await)
    }

    /// Always asks, whatever the settings say.
    async fn turn_on_addon(&self, id: &str, wake_on: Option<&str>) -> io::Result<String> {
        let home = &self.agent.home;
        let helps = self.profile.settings.helps.as_ref();
        let mut theirs = home.open(helps.map_or("", |helps| &helps.agent))?;
        let addon = home.addon(id)?;
        let name = &theirs.settings.name;
        let wake: Vec<_> = wake_on.unwrap_or_default().split(',').map(str::trim).collect();
        let wake: Vec<_> = wake.into_iter().filter(|on| !on.is_empty()).collect();
        let mut what = format!("turn on {} for {name}", addon.about.name);
        for command in addon.commands() {
            what.push_str(&format!("\nruns as you: {command}"));
        }
        for on in &wake {
            what.push_str(&format!("\nwakes {name} for: {on}"));
        }
        if addon.about.replaces_memory {
            what.push_str("\nit takes the place of the built-in memory, which is kept");
        }
        self.agent.ask(what, None).await?;
        let mut addons = theirs.settings.addons.clone();
        if !addons.contains(&addon.id) {
            addons.push(addon.id.clone());
        }
        let mut rules = theirs.settings.wake.clone();
        for on in wake {
            if rules.iter().all(|rule| rule.on != on) {
                rules.push(Rule::new(on));
            }
        }
        theirs.change(Setting::Addons(addons))?;
        theirs.change(Setting::Wake(rules))?;
        Ok(match addon.lacks(&theirs.answers(&addon.id)) {
            Some(lacking) => format!(
                "it's on, but does nothing until {} fills in its {lacking}, in their settings \
                 under Add-ons and skills",
                self.agent.tell("the user")
            ),
            None => "it's on, from their next message".into(),
        })
    }

    /// The real path of something to open. An import helper can't open what usually holds keys.
    fn opens(&self, path: &str) -> io::Result<PathBuf> {
        let access = &self.profile.settings.access;
        let real = access.file(path)?;
        if imports(&self.profile) {
            self.sources()?.iter().try_for_each(|source| keys::check(&real, source))?;
        }
        Ok(real)
    }

    /// The folders an import helper brings things in from.
    fn sources(&self) -> io::Result<Vec<PathBuf>> {
        let own = [self.helped()?.folder.join("memory"), self.agent.home.addons_folder()];
        let folders = self.profile.settings.access.folders.iter();
        Ok(folders.filter(|folder| !own.contains(folder)).cloned().collect())
    }

    /// Where the notes of who it helps really are.
    fn helped_notes(&self) -> io::Result<PathBuf> {
        self.helped()?.folder.join("memory").canonicalize()
    }

    /// An import helper changes notes and add-ons, never what it brings things in from.
    fn writes(&self, path: &str) -> io::Result<()> {
        let real = self.profile.settings.access.file(path)?;
        if imports(&self.profile) {
            let addons = self.agent.home.addons_folder().canonicalize();
            let own = [self.helped_notes(), addons];
            if !own.into_iter().flatten().any(|folder| real.starts_with(folder)) {
                return Err(invalid("you can only change their notes and add-ons"));
            }
        }
        Ok(())
    }

    /// Always asks, whatever the settings say, because it's another agent using their plan.
    async fn get_helper(&self, job: &str, brief: &str, source: Option<&str>) -> io::Result<String> {
        let job = match job {
            "add-on" => Job::Addon,
            "memory" => Job::Memory,
            "import" => Job::Import,
            _ => return Err(invalid("the job is \"add-on\", \"memory\" or \"import\"")),
        };
        let source = source.map(home_path);
        let theirs = self.helped()?;
        let home = &self.agent.home;
        if home
            .find_helper(job, &theirs, source.as_deref())
            .is_some_and(|h| h.id() == self.agent.id)
        {
            return Err(invalid("that's your own job"));
        }
        let kind = job.title();
        let from = source.as_ref().map(|source| format!("\nfrom {}", source.display()));
        let from = from.unwrap_or_default();
        let name = &theirs.settings.name;
        self.agent.ask(format!("get an {kind} for {name}{from}\n{brief}"), None).await?;
        let mut helper = home.make_helper(job, &theirs.id(), source.as_deref())?;
        helper.asked_by(Some(&self.agent.id))?;
        let helper_name = helper.settings.name.clone();
        let text = format!("{brief}\n\n(When it's done, or if it can't be, use `report_back`.)");
        self.tell(helper.id(), text).await?;
        self.agent.send(Command::Did(format!("got {helper_name}")));
        Ok(format!(
            "{helper_name} is on it. Finish what you're saying: you're woken when they report back. \
             If they have questions, they ask the user in their own chat."
        ))
    }

    /// Once for each time someone asked, so two helpers can't keep each other going.
    async fn report_back(&self, text: &str) -> io::Result<String> {
        let asked_by =
            self.profile.settings.helps.as_ref().and_then(|helps| helps.asked_by.clone());
        let to = asked_by.ok_or_else(|| invalid("no helper is waiting for you"))?;
        self.profile.clone().asked_by(None)?;
        if self.agent.home.open(&to).is_err() {
            return Err(invalid("that helper is gone. Tell the user instead"));
        }
        self.tell(to, text.into()).await?;
        Ok("they know".into())
    }

    async fn tell(&self, agent: String, text: String) -> io::Result<()> {
        let from = self.profile.settings.name.clone();
        let told: Result<(), String> =
            ask(&self.agent.home, &Open::Tell { agent, from, text }).await?;
        told.map_err(io::Error::other)
    }

    /// Always asks, whatever the settings say.
    async fn look_in_another_folder(&self, folder: &str, why: &str) -> io::Result<String> {
        let folder = home_path(folder).canonicalize()?;
        if !folder.is_dir() {
            return Err(invalid("that isn't a folder"));
        }
        keys::check(&folder, Path::new("/"))?;
        let have = |profile: &Profile| {
            profile.settings.access.folders.iter().any(|one| folder.starts_with(one))
        };
        if !have(&self.profile) {
            self.agent.ask(format!("look in {}\n{why}", folder.display()), None).await?;
            // Read again, because the user can take a while to answer.
            let mut profile = self.agent.profile()?;
            if !have(&profile) {
                let mut access = profile.settings.access.clone();
                access.folders.push(folder.clone());
                profile.change(Setting::Access(access))?;
            }
        }
        let about = explain_source(&self.agent.home, &folder, &self.helped()?.settings.name)?;
        Ok(format!("you can open {} now. {about}", folder.display()))
    }

    /// What a tool is being used on, for the user to see.
    fn on(&self, name: &str, arguments: &Value) -> String {
        let given = |key: &str| arguments[key].as_str().filter(|value| !value.trim().is_empty());
        // These name something of the agent's own, not a place on the computer.
        let own = ["read_archive", "read_skill"].contains(&name).then(|| given("file")).flatten();
        let words = given("command").or(given("title")).or(given("key"));
        if let Some(words) = words.or(given("archive_file")).or(own) {
            return words.lines().next().unwrap_or_default().chars().take(80).collect();
        }
        let path = given("path").or(given("file")).or((name == "list_folder").then_some(""));
        let Some(path) = path else { return String::new() };
        let path = self.profile.settings.access.start().unwrap_or_default().join(path);
        let home = std::env::home_dir().unwrap_or_default();
        match path.strip_prefix(&home) {
            Ok(rest) => Path::new("~").join(rest).display().to_string(),
            Err(_) => path.display().to_string(),
        }
    }

    /// Who a helper is for.
    fn helped(&self) -> io::Result<Profile> {
        let helps = self.profile.settings.helps.as_ref();
        self.agent.home.open(helps.map_or("", |helps| &helps.agent))
    }

    async fn look_through_chats(&self, path: &str, from: usize) -> io::Result<String> {
        let found = chats(self.opens(path)?).await?;
        let mut list = format!("{} chats\n", found.len());
        for (at, chat) in found.iter().enumerate().skip(from.max(1) - 1) {
            if list.len() > MOST_LISTED {
                list.push_str(&format!("(there's more, from {})", at + 1));
                break;
            }
            let file = chat.file.file_name().unwrap_or_default().to_string_lossy();
            let (day, count) = (chat.day(), chat.messages());
            list.push_str(&format!(
                "{}. {day}, {count} messages, {file}: {}\n",
                at + 1,
                chat.title
            ));
        }
        Ok(list)
    }

    /// Always asks, whatever the settings say.
    async fn bring_in_chats(&self, path: &str, which: &str) -> io::Result<String> {
        let theirs = self.helped()?;
        let name = theirs.settings.name.clone();
        if !theirs.settings.transcripts {
            return Err(invalid(format!("{name}'s full record is off")));
        }
        let found = chats(self.opens(path)?).await?;
        let picked = oldchats::pick(which, found.len())?;
        let days = || picked.iter().map(|at| found[*at].day());
        let count = picked.len();
        let mut what = format!("copy {count} old chats into {name}'s full record");
        if let (Some(first), Some(last)) = (days().min(), days().max()) {
            what.push_str(&format!("\nfrom {first} to {last}"));
        }
        for at in picked.iter().take(8) {
            what.push_str(&format!("\n+ {}", found[*at].title));
        }
        if count > 8 {
            what.push_str(&format!("\n+ {} more", count - 8));
        }
        self.agent.ask_each(what, None, "old chats").await?;
        let user = Config::load(&self.agent.home)?.you.name.unwrap_or_else(|| "user".into());
        let records = theirs.folder.join("transcripts");
        let (to, whose) = (records.clone(), name.clone());
        let save = move || {
            let mut new = 0;
            for at in picked {
                new += usize::from(found[at].save(&to, &user, &whose)?);
            }
            io::Result::Ok(new)
        };
        let new = tokio::task::spawn_blocking(save).await??;
        self.agent.send(Command::Did(format!("copied {new} old chats into {name}'s record")));
        Ok(format!("{new} are in, and {} were already there", count - new))
    }

    /// Always asks, whatever the settings say.
    async fn bring_in_notes(&self, path: &str) -> io::Result<String> {
        let theirs = self.helped()?;
        let name = &theirs.settings.name;
        let archive = theirs.memory().filter(Memory::has_archive);
        let archive = archive.ok_or_else(|| invalid(format!("{name} has no archive")))?;
        let found = memory::notes_in(&self.opens(path)?)?;
        let (notes, closed): (Vec<_>, Vec<_>) =
            found.into_iter().partition(|(_, path)| self.opens(&path.to_string_lossy()).is_ok());
        if notes.is_empty() {
            return Err(invalid("there are no notes there that you can open"));
        }
        let count = notes.len();
        let mut what = format!("copy {count} notes into {name}'s archive");
        for (name, _) in notes.iter().take(12) {
            what.push_str(&format!("\n+ {name}"));
        }
        if count > 12 {
            what.push_str(&format!("\n+ {} more", count - 12));
        }
        self.agent.ask_each(what, None, "notes").await?;
        let (new, taken) = archive.bring_in(&notes)?;
        self.agent.send(Command::Did(format!("copied {} notes into {name}'s archive", new.len())));
        let mut done = format!("copied: {}", new.join(", "));
        if !taken.is_empty() {
            done.push_str(&format!(
                "\nleft out, because there's another with that name: {}",
                taken.join(", ")
            ));
        }
        if !closed.is_empty() {
            let closed: Vec<_> = closed.into_iter().map(|(name, _)| name).collect();
            done.push_str(&format!(
                "\nleft out, because they usually hold keys: {}",
                closed.join(", ")
            ));
        }
        Ok(done)
    }

    /// Always asks, whatever the settings say.
    async fn bring_in_personality(&self, new: &str) -> io::Result<String> {
        if new.is_empty() {
            return Err(invalid("there's nothing in it"));
        }
        let theirs = self.helped()?;
        let name = &theirs.settings.name;
        let mut what = format!("make this {name}'s personality");
        theirs.soul()?.trim().lines().for_each(|line| what.push_str(&format!("\n- {line}")));
        new.lines().for_each(|line| what.push_str(&format!("\n+ {line}")));
        self.agent.ask(what, None).await?;
        self.helped()?.change(Setting::Soul(new.into()))?;
        self.agent.send(Command::Did(format!("gave {name} their old personality")));
        Ok(format!("saved, from {name}'s next chat"))
    }

    fn see_their_setup(&self) -> io::Result<String> {
        let theirs = self.helped()?;
        let settings = &theirs.settings;
        let list = |all: Vec<String>| if all.is_empty() { "none".into() } else { all.join(", ") };
        let on = |on: bool| if on { "on" } else { "off" };
        let access = &settings.access;
        let own = theirs.own_folder();
        let folders = access.folders.iter().map(|folder| folder.display().to_string()).collect();
        let addons = settings.addons.iter().map(|id| {
            let addon = self.agent.home.addon(id);
            let lacks = addon.as_ref().ok().and_then(|one| one.lacks(&theirs.answers(id)));
            lacks.map_or(id.clone(), |lacks| format!("{id} (needs its {lacks})"))
        });
        let rules = settings.wake.iter().map(Rule::say).collect();
        let heartbeat = settings.heartbeat.as_ref().map_or("off".into(), |beat| {
            format!("every {}, saying \"{}\"", String::from(beat.every), beat.message)
        });
        let keys = theirs.keys()?.into_iter().map(|key| key.name).collect();
        Ok(format!(
            "Name: {}\nPersonality: {}\nOwn folder: {} ({})\nOther folders: {}\nCommands: {}\n\
             Full record: {}\nKeepsakes: {}\nHeartbeat: {heartbeat}\nWoken by: {}\nAdd-ons: {}\n\
             Skills: {}\nKeys: {}",
            settings.name,
            if theirs.soul()?.trim().is_empty() { "none yet" } else { "written" },
            own.display(),
            list(files::list(&own)?),
            match access.reach {
                Reach::Everything => self.agent.tell("everything the user can open"),
                _ => list(folders),
            },
            on(access.shell),
            on(settings.transcripts),
            on(settings.keepsakes),
            list(rules),
            list(addons.collect()),
            list(settings.skills.clone()),
            list(keys),
        ))
    }

    /// Always asks, whatever the settings say.
    async fn bring_in_files(&self, path: &str, into: &str) -> io::Result<String> {
        let theirs = self.helped()?;
        let name = theirs.settings.name.clone();
        let own = theirs.own_folder();
        let plain = |part| matches!(part, std::path::Component::Normal(_));
        if !Path::new(into).components().all(plain) {
            return Err(invalid("\"into\" is a folder inside theirs, such as old/site"));
        }
        let from = self.opens(path)?;
        let sources = self.sources()?;
        let find = move || {
            let is_open = |path: &Path| sources.iter().all(|one| keys::check(path, one).is_ok());
            Files::find(&from, is_open)
        };
        let found = tokio::task::spawn_blocking(find).await??;
        if found.all.is_empty() {
            return Err(invalid("there's nothing there that can come along"));
        }
        let count = found.all.len();
        let files = if count == 1 { "1 file" } else { &format!("{count} files") };
        let mut what = format!("copy {files}, {}, into {name}'s own folder", found.say_size());
        for (to, _) in found.all.iter().take(8) {
            what.push_str(&format!("\n+ {}", Path::new(into).join(to).display()));
        }
        if count > 8 {
            what.push_str(&format!("\n+ {} more", count - 8));
        }
        self.agent.ask_each(what, None, "files").await?;
        let to = own.join(into);
        let copy = move || found.copy(&to).map(|(new, taken)| (new, taken, found.closed));
        let (new, taken, closed) = tokio::task::spawn_blocking(copy).await??;
        self.agent.send(Command::Did(format!("copied {new} files into {name}'s own folder")));
        let mut done = format!("{new} are in {}", own.join(into).display());
        let same = count - new - taken.len();
        if same > 0 {
            done.push_str(&format!(", and {same} were already there"));
        }
        for (all, why) in
            [(taken, "there's a different one there"), (closed, "they usually hold keys")]
        {
            if !all.is_empty() {
                let names: Vec<_> =
                    all.iter().take(30).map(|one| one.display().to_string()).collect();
                done.push_str(&format!(
                    "\n{} left out, because {why}: {}",
                    all.len(),
                    names.join(", ")
                ));
            }
        }
        Ok(done)
    }

    /// Always asks, whatever the settings say.
    async fn bring_in_skill(&self, path: &str) -> io::Result<String> {
        let from = self.opens(path)?;
        let skill = Skill::load(from.clone())?;
        let id = files::slug(&skill.id);
        let theirs = self.helped()?;
        let name = &theirs.settings.name;
        let is_here = self.agent.home.skills_folder().join(&id).exists();
        let what = match is_here {
            true => format!("turn on the skill {id} for {name}. It's here already"),
            false => format!("add the skill {id}, and turn it on for {name}"),
        };
        self.agent.ask_each(format!("{what}\n{}", skill.about), None, "skills").await?;
        if !is_here {
            self.agent.home.add(&from)?;
        }
        let mut theirs = self.helped()?;
        let mut skills = theirs.settings.skills.clone();
        if !skills.contains(&id) {
            skills.push(id.clone());
        }
        theirs.change(Setting::Skills(skills))?;
        self.agent.send(Command::Did(format!("gave {} the skill {id}", theirs.settings.name)));
        Ok(format!("{id} is on, in {}", self.agent.home.skills_folder().join(&id).display()))
    }

    /// Always asks, whatever the settings say. The helper only gets names.
    async fn bring_in_keys(&self, path: &str, names: Option<&str>) -> io::Result<String> {
        let file = self.profile.settings.access.file(path)?;
        let theirs = self.helped()?;
        let (home, name) = (self.agent.home.clone(), theirs.settings.name.clone());
        let Some(names) = names else {
            let look = move || userkeys::look(&home, &file);
            let found = tokio::task::spawn_blocking(look).await??;
            let has = self.agent.tell(" (the user has one here already)");
            let say = |one: &userkeys::Found| {
                let taken = if one.taken { has.as_str() } else { "" };
                format!("{}{taken}", one.name)
            };
            return Ok(found.iter().map(say).collect::<Vec<_>>().join("\n"));
        };
        let names: Vec<_> = names.split(',').map(|name| name.trim().to_owned()).collect();
        let (from, id) = (file.clone(), theirs.id());
        let plan = move || {
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            userkeys::plan(&home, &from, &id, &names)
        };
        let plan = tokio::task::spawn_blocking(plan).await??;
        let count = plan.new.len() + plan.share.len();
        if count == 0 {
            return Ok(format!("{name} can use those already"));
        }
        let mut what = format!("let {name} use {count} keys from {}", file.display());
        let new = plan.new.iter().map(|key| (&key.name, &key.site));
        for (key, site) in new.chain(plan.share.iter().map(|key| (&key.name, &key.site))) {
            what.push_str(&match site {
                Some(site) => format!("\n+ {key}, only for {site}"),
                None => format!("\n+ {key}, for {name}'s commands, which could read it"),
            });
        }
        self.agent.ask(what, None).await?;
        let (home, id) = (self.agent.home.clone(), theirs.id());
        let bring = move || {
            userkeys::bring(&home, &file, plan.new)?;
            for mut key in plan.share {
                key.agents.push(id.clone());
                userkeys::give(&home, &key.name, key.agents)?;
            }
            io::Result::Ok(())
        };
        tokio::task::spawn_blocking(bring).await??;
        self.agent.send(Command::Did(format!("gave {name} {count} keys")));
        Ok("they're in. The ones for commands are `$NAME` there, as before".into())
    }

    async fn bring_in_keepsake(&self, new: NewKeepsake<'_>) -> io::Result<String> {
        let theirs = self.helped()?;
        let name = &theirs.settings.name;
        let off = || invalid(format!("{name} has keepsakes off"));
        let keepsakes = theirs.keepsakes().ok_or_else(off)?;
        let mut what = format!("add \"{}\" to {name}'s keepsakes", new.title.trim());
        if let Some(date) = new.date {
            what.push_str(&format!("\nfrom {date}"));
        }
        if let Some(file) = new.file {
            let file = file.file_name().unwrap_or_default().to_string_lossy();
            what.push_str(&format!("\n+ {file}"));
        }
        for words in [Some(new.why), new.who, new.text].into_iter().flatten() {
            words.lines().for_each(|line| what.push_str(&format!("\n+ {line}")));
        }
        self.agent.ask_each(what, None, "keepsakes").await?;
        let kept = keepsakes.keep(new)?;
        self.agent.send(Command::Did(format!("added {kept} to {name}'s keepsakes")));
        Ok(format!("kept as {kept}"))
    }

    /// Always asks, whatever the settings say.
    async fn suggest_wake_rule(&self, rule: Rule, why: Option<&str>) -> io::Result<String> {
        if !rule.on.contains(|c: char| c.is_alphanumeric()) {
            return Err(invalid("say what should wake you, such as chat.mention"));
        }
        let old = |rules: &[Rule]| rules.iter().position(|one| one.same(&rule));
        let mut what = format!("be woken for {}", rule.say());
        if let Some(at) = old(&self.profile.settings.wake) {
            what.push_str(&format!("\ninstead of {}", self.profile.settings.wake[at].say()));
        }
        if let Some(why) = why {
            what.push_str(&format!("\n{why}"));
        }
        self.agent.ask(what, None).await?;
        // Read again, because the user can take a while to answer.
        let mut profile = self.agent.profile()?;
        let mut rules = profile.settings.wake.clone();
        match old(&rules) {
            Some(at) => rules[at] = rule,
            None => rules.push(rule),
        }
        profile.change(Setting::Wake(rules))?;
        Ok(self.agent.tell("the user said yes, and it counts from now on"))
    }

    /// Changes the memory, so it doesn't look like someone else did.
    fn save(&self, change: impl FnOnce(&Memory) -> io::Result<()>) -> io::Result<()> {
        let memory = self.profile.memory().ok_or_else(|| invalid("you have no memory folder"))?;
        let run = self.agent.home.run().join(&self.agent.id);
        self.agent.edits.lock().unwrap().except(&memory, &run, || change(&memory))
    }

    /// Lets the user and the agent know what background review did.
    fn reviewed(&self, what: impl Fn() -> String) {
        if self.review {
            self.agent.send(Command::Reviewed(what()));
        }
    }

    fn heartbeat(&self, allowed: fn(&Heartbeat) -> bool) -> io::Result<Heartbeat> {
        let heartbeat = self.profile.settings.heartbeat.clone();
        heartbeat.filter(allowed).ok_or_else(|| invalid("that's not yours to change"))
    }

    async fn run(&self, command: &str, call: (&str, &Value)) -> io::Result<String> {
        let access = &self.profile.settings.access;
        if !access.shell {
            return Err(invalid("you can't run commands"));
        }
        let what = format!("run a command\n{command}");
        self.may(what.clone(), &what, call).await?;
        self.agent.send(Command::Did(format!("run: {command}")));
        self.agent.shell(&self.profile, command).await
    }

    /// By its ID, or the name the user sees.
    fn project(&self, name: &str) -> io::Result<Project> {
        let all = self.agent.home.projects()?;
        let found = all.iter().find(|one| one.id == name).or(all.iter().find(|p| p.name == name));
        found.cloned().ok_or_else(|| invalid("there's no project with that ID"))
    }

    fn list_projects(&self, only: Option<&str>) -> io::Result<String> {
        let home = &self.agent.home;
        let projects = match only {
            Some(name) => vec![self.project(name)?],
            None => home.projects()?,
        };
        if projects.is_empty() {
            let none = "there are none yet. The user adds them in the Projects tab";
            return Ok(self.agent.tell(none));
        }
        let (working, words) = (self.agent.workers.status(), self.agent.words());
        let mut text = String::new();
        for project in projects {
            text.push_str(&format!("{}: {}\n", project.id, project.folder.display()));
            let sessions = home.sessions(&project.id)?;
            let most = if only.is_some() { sessions.len() } else { MOST_SESSIONS };
            for session in sessions.iter().take(most) {
                let is = |one: &&WorkStatus| one.project == project.id && one.session == session.id;
                text.push_str(&say_session(session, working.iter().find(is), &words));
                text.push('\n');
            }
            if sessions.len() > most {
                text.push_str(&format!("- and {} older\n", sessions.len() - most));
            }
        }
        Ok(text)
    }

    /// Only with "always". What a session does is up to the project's own permissions.
    async fn may_steer(&self, what: String) -> io::Result<()> {
        match self.profile.settings.access.ask {
            Ask::Always => self.agent.ask_each(what, None, "project sessions").await,
            _ => Ok(()),
        }
    }

    async fn start_session(
        &self,
        project: &str,
        brief: &str,
        engine: Option<&str>,
        model: Option<&str>,
    ) -> io::Result<String> {
        let project = self.project(project)?;
        let mut how = project.how.clone();
        let engine = match engine {
            None => how.engine,
            Some("claude") => Coder::Claude,
            Some("codex") => Coder::Codex,
            Some(_) => return Err(invalid("the engine is \"claude\" or \"codex\"")),
        };
        if engine != how.engine {
            how = How { engine, model: None, ..how };
        }
        how.model = model.map(String::from).or(how.model);
        self.may_steer(format!("start a session in {}\n{brief}", project.name)).await?;
        let session = self.agent.home.new_session(&project.id, how, brief)?;
        drive::say(&self.agent.me()?, &project.id, &session, brief)?;
        let title = brief.lines().next().unwrap_or_default();
        self.agent.send(Command::Did(format!("started a session in {}: {title}", project.name)));
        Ok(format!("it's working. Project: {}. Session: {session}", project.id))
    }

    async fn message_session(&self, project: &str, id: &str, text: &str) -> io::Result<String> {
        let project = self.project(project)?;
        let session = self.agent.home.session(&project.id, id)?;
        let what = format!("tell the session \"{}\" in {}\n{text}", session.title, project.name);
        self.may_steer(what).await?;
        drive::say(&self.agent.me()?, &project.id, id, text)?;
        let did = format!("messaged a session in {}: {}", project.name, session.title);
        self.agent.send(Command::Did(did));
        Ok("sent".into())
    }

    fn read_session(
        &self,
        project: &str,
        id: &str,
        from_line: Option<usize>,
    ) -> io::Result<String> {
        let home = &self.agent.home;
        let project = self.project(project)?.id;
        home.session(&project, id)?;
        if !home.session_record(&project, id)?.exists() {
            return Ok("nothing's been said there yet".into());
        }
        let record = Records::new(home.session_folder(&project, id)?);
        match from_line {
            Some(line) => record.read("chat", line),
            None => record.end("chat"),
        }
    }

    async fn use_key(&self, call: (&str, &Value)) -> io::Result<String> {
        let arguments = call.1;
        let given = |key: &str| arguments[key].as_str().unwrap_or_default();
        let mut headers = vec![];
        for line in given("headers").lines().filter(|line| !line.trim().is_empty()) {
            let (name, value) = line
                .split_once(':')
                .ok_or_else(|| invalid(format!("\"{line}\" isn't a header")))?;
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
        let is_type = |(name, _): &(String, String)| name.eq_ignore_ascii_case("content-type");
        if !given("body").is_empty() && !headers.iter().any(is_type) {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        let method = if given("method").is_empty() { "GET" } else { given("method") };
        let request = userkeys::Call {
            method: method.into(),
            address: given("address").into(),
            headers,
            body: given("body").into(),
        };
        let what = say_request(arguments);
        self.may(what.clone(), &what, call).await?;
        let used = format!("{}: {} {}", given("key"), method.to_uppercase(), given("address"));
        self.agent.send(Command::Did(used));
        let (home, id) = (self.agent.home.clone(), self.agent.id.clone());
        let key = given("key").to_owned();
        // On its own thread, because the keyring and the vault block.
        let work = move || userkeys::send(&home, &id, &key, request);
        let mut stops = self.agent.stops.subscribe();
        let reply = tokio::select! {
            reply = tokio::task::spawn_blocking(work) => reply.map_err(io::Error::other)??,
            _ = stops.changed() => return Err(invalid("the user stopped it")),
        };
        Ok(say_reply(&reply))
    }

    /// What a call would do, as the user would be asked about it. None if its arguments aren't
    /// enough to tell whether it's risky, or it never is.
    pub fn what(&self, name: &str, arguments: &Value) -> io::Result<Option<String>> {
        let access = &self.profile.settings.access;
        let given = |key: &str| arguments[key].as_str().unwrap_or_default();
        let change = match name {
            "write_file" => Some(access.write(given("path"), given("text"))?),
            "edit_file" => Some(access.edit(given("path"), given("old"), given("new"))?),
            _ => None,
        };
        if let Some(change) = change {
            return Ok((!access.is_own(change.path())).then_some(change.summary));
        }
        Ok(Some(match name {
            "run_command" => format!("run a command\n{}", given("command")),
            "use_key" => say_request(arguments),
            _ => {
                let addons = self.profile.addons()?;
                let used = addons.iter().find_map(|addon| {
                    let tool = name.strip_prefix(&prefix(addon))?;
                    Some(used(addon, tool, arguments))
                });
                return Ok(used);
            }
        }))
    }

    async fn call(&self, name: &str, arguments: &Value) -> io::Result<Vec<Value>> {
        let access = &self.profile.settings.access;
        let call = (name, arguments);
        let optional = |key: &str| arguments[key].as_str().filter(|value| !value.is_empty());
        let required = |key: &str| {
            arguments[key].as_str().ok_or_else(|| invalid(format!("\"{key}\" is missing")))
        };
        let helps = self.profile.settings.helps.is_some();
        let memory = || self.profile.memory().ok_or_else(|| invalid("you have no memory folder"));
        let keepsakes =
            || self.profile.keepsakes().ok_or_else(|| invalid("you have no keepsakes folder"));
        let records =
            || self.profile.records().ok_or_else(|| invalid("you can't look at the records"));
        let from_line = || {
            let line = optional("from_line").map_or(Ok(1), str::parse);
            line.map_err(|_| invalid("\"from_line\" isn't a number"))
        };
        let lines = |lines: Vec<String>, empty: &str| {
            vec![text(if lines.is_empty() { empty.into() } else { lines.join("\n") })]
        };
        if self.review && !of_memory(&self.profile).iter().any(|tool| tool["name"] == name) {
            return Err(invalid("background review only has the memory tools"));
        }
        // Background review has its own switch.
        if !self.review && !self.profile.settings.can_use(name) {
            return Err(invalid("the user turned that off"));
        }
        // These can wait for the user, so they don't hold the lock below while they do.
        match name {
            // Not in the list, because it's for the engine.
            CHECK => return Ok(vec![text(check::hook(self, arguments).await.to_string())]),
            "write_file" => {
                self.writes(required("path")?)?;
                self.change(access.write(required("path")?, required("text")?)?, call).await?;
                return Ok(vec![text("saved")]);
            }
            "edit_file" => {
                self.writes(required("path")?)?;
                let change = access.edit(required("path")?, required("old")?, required("new")?)?;
                self.change(change, call).await?;
                return Ok(vec![text("saved")]);
            }
            BRIDGE => {
                let (tool, given) = (required("tool")?, &arguments["arguments"]);
                let given = match given.as_str() {
                    Some(text) => serde_json::from_str(text)
                        .map_err(|error| invalid(format!("the arguments aren't JSON: {error}")))?,
                    None => given.clone(),
                };
                if [BRIDGE, CHECK].contains(&tool) {
                    return Err(invalid("that isn't a new tool"));
                }
                return Box::pin(self.call(tool, &given)).await;
            }
            "use_key" => {
                required("key")?;
                required("address")?;
                return Ok(vec![text(self.use_key(call).await?)]);
            }
            "run_command" => return Ok(vec![text(self.run(required("command")?, call).await?)]),
            "list_projects" | "start_session" | "message_session" | "read_session"
            | "stop_session"
                if !access.projects =>
            {
                return Err(invalid("you can't use the user's projects"));
            }
            "list_projects" => return Ok(vec![text(self.list_projects(optional("project"))?)]),
            "start_session" => {
                let (project, brief) = (required("project")?, required("brief")?.trim());
                if brief.is_empty() {
                    return Err(invalid("\"brief\" is empty"));
                }
                let (engine, model) = (optional("engine"), optional("model"));
                let done = self.start_session(project, brief, engine, model).await?;
                return Ok(vec![text(done)]);
            }
            "message_session" => {
                let (project, session) = (required("project")?, required("session")?);
                let done = self.message_session(project, session, required("text")?).await?;
                return Ok(vec![text(done)]);
            }
            "read_session" => {
                let from = optional("from_line").map(|_| from_line()).transpose()?;
                let said = self.read_session(required("project")?, required("session")?, from)?;
                return Ok(vec![text(said)]);
            }
            "stop_session" => {
                let (project, session) =
                    (self.project(required("project")?)?, required("session")?);
                let was = drive::stop(self.agent, &project.id, session)?;
                let said = if was { "it's stopping" } else { "it wasn't doing anything" };
                return Ok(vec![text(said)]);
            }
            "try_addon" if helps => {
                return Ok(vec![text(self.try_addon(required("addon")?, call).await?)]);
            }
            "turn_on_addon" if helps => {
                let done = self.turn_on_addon(required("addon")?, optional("wake_on")).await?;
                return Ok(vec![text(done)]);
            }
            "get_helper" if helps => {
                let (job, brief) = (required("job")?, required("brief")?.trim());
                return Ok(vec![text(self.get_helper(job, brief, optional("source")).await?)]);
            }
            "report_back" if helps => {
                return Ok(vec![text(self.report_back(required("text")?.trim()).await?)]);
            }
            "look_through_chats" if imports(&self.profile) => {
                let from = optional("from").map_or(Ok(1), str::parse);
                let from = from.map_err(|_| invalid("\"from\" isn't a number"))?;
                return Ok(vec![text(self.look_through_chats(required("path")?, from).await?)]);
            }
            "bring_in_chats" if imports(&self.profile) => {
                let done = self.bring_in_chats(required("path")?, required("which")?).await?;
                return Ok(vec![text(done)]);
            }
            "bring_in_notes" if imports(&self.profile) => {
                let done = self.bring_in_notes(required("path")?).await?;
                return Ok(vec![text(done)]);
            }
            "see_their_setup" if imports(&self.profile) => {
                return Ok(vec![text(self.see_their_setup()?)]);
            }
            "bring_in_files" if imports(&self.profile) => {
                let into = optional("into").unwrap_or_default();
                return Ok(vec![text(self.bring_in_files(required("path")?, into).await?)]);
            }
            "bring_in_skill" if imports(&self.profile) => {
                return Ok(vec![text(self.bring_in_skill(required("path")?).await?)]);
            }
            "bring_in_keys" if imports(&self.profile) => {
                let done = self.bring_in_keys(required("path")?, optional("names")).await?;
                return Ok(vec![text(done)]);
            }
            "look_in_another_folder" if imports(&self.profile) => {
                let why = optional("why").unwrap_or_default();
                let done = self.look_in_another_folder(required("folder")?, why).await?;
                return Ok(vec![text(done)]);
            }
            "bring_in_personality" if imports(&self.profile) => {
                let done = self.bring_in_personality(required("text")?.trim()).await?;
                return Ok(vec![text(done)]);
            }
            "bring_in_keepsake" if imports(&self.profile) => {
                let file = optional("file").map(|file| self.opens(file)).transpose()?;
                if file.as_ref().is_some_and(|file| !file.is_file()) {
                    return Err(invalid("there's no such file"));
                }
                let date = required("date")?.parse();
                let kept = self.bring_in_keepsake(NewKeepsake {
                    title: required("title")?,
                    why: optional("why").unwrap_or_default(),
                    who: optional("who"),
                    text: optional("text"),
                    file: file.as_deref(),
                    date: Some(date.map_err(|_| invalid("the date should look like 2024-03-05"))?),
                });
                return Ok(vec![text(kept.await?)]);
            }
            "suggest_wake_rule" if hears_things(&self.profile) => {
                let several = |key: &str| {
                    let all = optional(key).unwrap_or_default().split(',').map(str::trim);
                    all.filter(|one| !one.is_empty()).map(String::from).collect::<Vec<_>>()
                };
                let quiet = match (optional("quiet_from"), optional("quiet_to")) {
                    (Some(from), Some(to)) => Some(Quiet {
                        from: from.to_owned().try_into()?,
                        to: to.to_owned().try_into()?,
                        except: several("quiet_except"),
                    }),
                    (None, None) => None,
                    _ => return Err(invalid("quiet hours need a start and an end")),
                };
                let rule = Rule {
                    on: required("on")?.trim().into(),
                    from: several("from"),
                    message: optional("message").map(String::from),
                    settle: optional("settle").map(|t| t.to_owned().try_into()).transpose()?,
                    at_most_every: optional("at_most_every")
                        .map(|t| t.to_owned().try_into())
                        .transpose()?,
                    quiet,
                };
                return Ok(vec![text(self.suggest_wake_rule(rule, optional("why")).await?)]);
            }
            _ => {
                if let Some(content) = self.addon(name, arguments).await? {
                    return Ok(content);
                }
            }
        }
        let _changing = self.agent.changing.lock().await;
        Ok(match name {
            "read_skill" => {
                let wanted = required("skill")?;
                let skills = self.profile.skills()?;
                let skill = skills.iter().find(|skill| skill.id == wanted);
                let skill = skill.ok_or_else(|| invalid("you have no skill with that name"))?;
                vec![text(skill.read(optional("file"))?)]
            }
            "set_next_heartbeat" => {
                let after = Every::try_from(required("after")?.to_owned())?;
                self.heartbeat(|heartbeat| heartbeat.can_choose_next)?;
                self.agent.choose_next_heartbeat(after)?;
                vec![text(format!("it comes in {}", String::from(after)))]
            }
            "edit_personality" | "change_pronouns" | "choose_name"
                if own(&self.profile).iter().all(|tool| tool["name"] != name) =>
            {
                return Err(invalid("that's not yours to change"));
            }
            "choose_name" => {
                let new = required("name")?.trim();
                if new.len() > 60 || new.contains('\n') {
                    return Err(invalid("that's too long"));
                }
                self.profile.clone().change(Setting::Name(new.into()))?;
                self.agent.send(Command::Did(format!("chose the name {new}")));
                vec![text(format!("you're {new} now"))]
            }
            "edit_personality" => {
                let (old, new) = (optional("old"), required("new")?.trim());
                let soul = self.profile.soul()?;
                let soul = match old {
                    None if new.is_empty() => return Err(invalid("there's nothing to add")),
                    None => format!("{}\n\n{new}", soul.trim_end()),
                    Some(old) => match soul.matches(old).count() {
                        1 => soul.replacen(old, new, 1),
                        0 => return Err(invalid("the old text isn't there")),
                        count => {
                            let why =
                                format!("the old text is there {count} times; give more of it");
                            return Err(invalid(why));
                        }
                    },
                };
                self.profile.clone().change(Setting::Soul(soul))?;
                self.agent.send(Command::Did(match old {
                    Some(old) => format!("changed personality from \"{old}\" to \"{new}\""),
                    None => format!("added to personality: \"{new}\""),
                }));
                vec![text("saved, from your next chat")]
            }
            "change_pronouns" => {
                let pronouns = required("pronouns")?.trim();
                if pronouns.len() > 60 || pronouns.contains('\n') {
                    return Err(invalid("that's too long"));
                }
                let new = (!pronouns.is_empty()).then(|| pronouns.to_owned());
                self.agent.send(Command::Did(match &new {
                    Some(new) => format!("changed pronouns to {new}"),
                    None => "took pronouns away".into(),
                }));
                self.profile.clone().change(Setting::Pronouns(new))?;
                vec![text("saved")]
            }
            "rewrite_heartbeat" => {
                let mut heartbeat = self.heartbeat(|heartbeat| heartbeat.can_rewrite)?;
                heartbeat.message = required("text")?.trim().to_owned();
                if heartbeat.message.is_empty() {
                    return Err(invalid("it has to say something"));
                }
                self.profile.clone().change(Setting::Heartbeat(Some(heartbeat)))?;
                vec![text("saved")]
            }
            "list_folder" => lines(access.list(required("path")?)?, "it's empty"),
            "read_file" => {
                let path = required("path")?;
                let real = self.opens(path)?;
                match picture(&real)? {
                    Some(picture) => vec![picture],
                    None => {
                        let read = access.read(path, from_line()?)?;
                        let addons = self.agent.home.addons_folder().canonicalize();
                        let own = addons.is_ok_and(|addons| real.starts_with(addons));
                        let hide = imports(&self.profile) && !own;
                        vec![text(if hide { keys::hide(&real, read) } else { read })]
                    }
                }
            }
            "remember" => {
                let (file, new) = (optional("archive_file"), required("text")?);
                self.save(|memory| memory.add(file, new))?;
                self.reviewed(|| format!("added: {}", arguments["text"].as_str().unwrap_or("")));
                vec![text("saved")]
            }
            "revise_memory" => {
                let (file, old, new) =
                    (optional("archive_file"), required("old")?, required("new")?);
                self.save(|memory| memory.revise(file, old, new))?;
                self.reviewed(|| format!("changed {} to {}", arguments["old"], arguments["new"]));
                vec![text("saved")]
            }
            "search_archive" => lines(memory()?.search(required("words")?)?, "nothing found"),
            "read_archive" => match optional("file") {
                Some(file) => vec![text(memory()?.read(Some(file))?)],
                None => lines(memory()?.archive_files()?, "the archive is empty"),
            },
            "search_records" => lines(records()?.search(required("words")?)?, "nothing found"),
            "read_record" => match optional("name") {
                Some(name) => vec![text(records()?.read(name, from_line()?)?)],
                None => lines(records()?.list()?, "there are none yet"),
            },
            "read_missed" if self.profile.settings.missed == Missed::Keep => {
                let missed = self.profile.missed();
                match (optional("words"), optional("day")) {
                    (Some(words), _) => lines(missed.search(words)?, "nothing found"),
                    (None, Some(day)) => vec![text(missed.read(day, from_line()?)?)],
                    (None, None) => lines(missed.list()?, "nothing yet"),
                }
            }
            "keep" => {
                let file = optional("file").map(|file| files::child(&self.agent.received(), file));
                let file = file.transpose()?;
                if file.as_ref().is_some_and(|file| !file.is_file()) {
                    let given = files::list(&self.agent.received())?.join(", ");
                    let given = if given.is_empty() { "none".into() } else { given };
                    return Err(invalid(format!("no such file. Files you were given: {given}")));
                }
                let name = keepsakes()?.keep(NewKeepsake {
                    title: required("title")?,
                    why: required("why")?,
                    who: optional("who"),
                    text: optional("text"),
                    file: file.as_deref(),
                    date: None,
                })?;
                vec![text(format!("kept as {name}"))]
            }
            "list_keepsakes" => {
                let all = keepsakes()?.list()?;
                let all = all.into_iter().map(|(name, title)| format!("{name}: {title}"));
                lines(all.collect(), "nothing yet")
            }
            "open_keepsake" => {
                let keepsake = keepsakes()?.open(required("name")?)?;
                let mut content = vec![text(keepsake.note)];
                content.extend(keepsake.text.map(text));
                for file in keepsake.files {
                    content.push(picture(&file)?.unwrap_or_else(|| {
                        let name = file.file_name().unwrap_or_default().to_string_lossy();
                        text(format!("(file: {name})"))
                    }));
                }
                content
            }
            _ => return Err(invalid(format!("there's no tool called {name}"))),
        })
    }
}

/// The answer to a request, as an agent reads it.
fn say_reply(reply: &Reply) -> String {
    const MOST: usize = 30_000;
    let kind = reply.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    let kind = kind.map_or("", |(_, kind)| kind.as_str());
    let to = reply.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("location"));
    let to = to.map(|(_, to)| format!("\nIt points to {to}, which wasn't followed."));
    let body = match std::str::from_utf8(&reply.body) {
        Ok(body) if body.len() > MOST => {
            let end = body.floor_char_boundary(MOST);
            format!("{}\n(the other {} bytes are left out)", &body[..end], body.len() - end)
        }
        Ok(body) => body.into(),
        Err(_) => format!("({} bytes that aren't text)", reply.body.len()),
    };
    format!("{} {kind}{}\n\n{body}", reply.status, to.unwrap_or_default())
}

fn text(text: impl Into<String>) -> Value {
    json!({"type": "text", "text": text.into()})
}

fn picture(file: &Path) -> io::Result<Option<Value>> {
    let image = Image::open(file)?;
    Ok(image.map(|image| json!({"type": "image", "mimeType": image.mime, "data": image.data})))
}

/// Every argument is text: its name, what it's for, and whether it's needed.
/// Puts the user's words into what a tool says about itself and its arguments.
fn describe(tool: &mut Value, words: &Words) {
    let say = |one: &mut Value| {
        if let Some(about) = one["description"].as_str() {
            one["description"] = words.tell(about).into();
        }
    };
    say(tool);
    if let Some(arguments) = tool["inputSchema"]["properties"].as_object_mut() {
        arguments.values_mut().for_each(say);
    }
}

fn tool(name: &str, description: &str, arguments: &[(&str, &str, bool)]) -> Value {
    let mut properties = json!({});
    for (name, description, _) in arguments {
        properties[*name] = json!({"type": "string", "description": description});
    }
    let required: Vec<&str> = arguments.iter().filter(|a| a.2).map(|a| a.0).collect();
    json!({"name": name, "description": description, "inputSchema":
        {"type": "object", "properties": properties, "required": required}})
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::wire::Do;
    use crate::work::Workers;
    use chameleon_core::access::Access;
    use chameleon_core::helpers::Job;
    use chameleon_core::profile::{Cache, Home, MemoryStyle, NewAgent, Settings};
    use std::fs;

    pub fn agent(folder: &Path, access: Access) -> Arc<Agent> {
        let home = Home::at(folder.join("home"));
        let settings = Settings {
            name: "Moth".into(),
            memory: MemoryStyle::Archive,
            transcripts: false,
            private_transcripts: false,
            keepsakes: true,
            cache: Cache::Long,
            addons: vec![],
            addon_settings: Default::default(),
            skills: vec![],
            tools_off: vec![],
            web: vec![],
            missed: Missed::Keep,
            pronouns: None,
            asleep: false,
            up_to_them: vec![],
            tell_time: false,
            background_review: false,
            can_edit_self: true,
            effort: None,
            engine: EngineSettings::Claude { model: None },
            access,
            heartbeat: None,
            wake: vec![],
            helps: None,
        };
        home.create(NewAgent {
            settings,
            soul: String::new(),
            prompt: Default::default(),
            picture: None,
        })
        .unwrap();
        Agent::start(home.clone(), "moth".into(), "chameleon".into(), Workers::new(home))
    }

    pub async fn call(agent: &Agent, name: &str, arguments: Value) -> (bool, Value) {
        let request = json!({"id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        let result = answer(agent, false, &request).await.unwrap()["result"].clone();
        (result["isError"] != true, result["content"].clone())
    }

    #[tokio::test]
    async fn remembers_and_keeps_a_picture() {
        let folder = tempfile::tempdir().unwrap();
        let agent = agent(folder.path(), Access::default());
        fs::create_dir_all(agent.received()).unwrap();
        fs::write(agent.received().join("leaf.png"), "png").unwrap();

        let list = answer(&agent, false, &json!({"id": 1, "method": "tools/list"})).await.unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 13, "no shell");
        assert!(
            answer(&agent, false, &json!({"method": "notifications/initialized"})).await.is_none()
        );

        assert!(call(&agent, "remember", json!({"text": "Robin likes morels"})).await.0);
        let kept = json!({"title": "A leaf", "why": "A present", "file": "leaf.png"});
        assert!(call(&agent, "keep", kept).await.0);
        let sneaky = json!({"title": "x", "why": "x", "file": "../../profiles/moth/SOUL.md"});
        assert!(!call(&agent, "keep", sneaky).await.0);

        let profile = agent.profile().unwrap();
        assert_eq!(profile.memory().unwrap().read(None).unwrap(), "Robin likes morels\n");
        let (name, _) = profile.keepsakes().unwrap().list().unwrap()[0].clone();
        assert_eq!(
            call(&agent, "open_keepsake", json!({"name": name})).await.1[1]["type"],
            "image"
        );
    }

    #[tokio::test]
    async fn remembering_many_things_at_once_loses_none() {
        let folder = tempfile::tempdir().unwrap();
        let agent = agent(folder.path(), Access::default());
        let mut calls = tokio::task::JoinSet::new();
        for number in 0..40 {
            let agent = agent.clone();
            calls.spawn(async move {
                call(&agent, "remember", json!({"text": format!("thing {number}")})).await.0
            });
        }
        assert!(calls.join_all().await.into_iter().all(|saved| saved));
        let memory = agent.profile().unwrap().memory().unwrap().read(None).unwrap();
        assert_eq!(memory.lines().count(), 40);
    }

    #[tokio::test]
    async fn changes_only_the_heartbeat_they_may() {
        let folder = tempfile::tempdir().unwrap();
        let agent = agent(folder.path(), Access::default());
        let mut heartbeat = Heartbeat {
            every: Every::try_from("2h".to_owned()).unwrap(),
            message: "hi".into(),
            can_rewrite: false,
            can_choose_next: false,
        };
        for allowed in [false, true] {
            (heartbeat.can_rewrite, heartbeat.can_choose_next) = (allowed, allowed);
            let mut profile = agent.profile().unwrap();
            profile.change(Setting::Heartbeat(Some(heartbeat.clone()))).unwrap();
            let next = json!({"after": "3h"});
            assert_eq!(call(&agent, "set_next_heartbeat", next).await.0, allowed);
            let new = json!({"text": "wander"});
            assert_eq!(call(&agent, "rewrite_heartbeat", new).await.0, allowed);
        }
        let saved = agent.profile().unwrap().settings.heartbeat.unwrap();
        assert_eq!((saved.message.as_str(), saved.every), ("wander", heartbeat.every));
    }

    #[tokio::test]
    async fn a_tool_thats_off_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let access = Access { shell: true, ask: Ask::Never, ..Access::default() };
        let agent = agent(folder.path(), access);
        let shown = async |review: bool| {
            let profile = agent.profile().unwrap();
            let tools = Tools { agent: &agent, profile, review }.list().await;
            tools.iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        let uses = [
            ("remember", json!({"text": "likes rain"})),
            ("run_command", json!({"command": "echo hi"})),
        ];
        for (name, arguments) in &uses {
            assert!(call(&agent, name, arguments.clone()).await.0);
            assert!(shown(false).await.iter().any(|tool| tool == name));
        }
        let off = uses.iter().map(|(name, _)| name.to_string()).collect();
        agent.profile().unwrap().change(Setting::ToolsOff(off)).unwrap();
        for (name, arguments) in &uses {
            assert!(!call(&agent, name, arguments.clone()).await.0, "{name}");
            assert!(shown(false).await.iter().all(|tool| tool != name));
        }
        assert!(call(&agent, "list_keepsakes", json!({})).await.0);
        assert!(shown(true).await.contains(&"remember".to_owned()));
    }

    #[tokio::test]
    async fn changes_themselves_only_if_they_may() {
        let folder = tempfile::tempdir().unwrap();
        let agent = agent(folder.path(), Access::default());
        assert!(call(&agent, "edit_personality", json!({"new": "Likes rain."})).await.0);
        let edit = json!({"old": "rain", "new": "fog"});
        assert!(call(&agent, "edit_personality", edit.clone()).await.0);
        assert!(!call(&agent, "edit_personality", edit).await.0, "it isn't there any more");
        assert!(call(&agent, "change_pronouns", json!({"pronouns": "xe/xem"})).await.0);
        let mut profile = agent.profile().unwrap();
        assert_eq!(profile.soul().unwrap(), "Likes fog.\n");
        assert_eq!(profile.settings.pronouns.as_deref(), Some("xe/xem"));

        profile.change(Setting::CanEditSelf(false)).unwrap();
        assert!(!call(&agent, "edit_personality", json!({"new": "Hates rain."})).await.0);
        assert!(!call(&agent, "change_pronouns", json!({"pronouns": ""})).await.0);
        assert!(!call(&agent, "choose_name", json!({"name": "Reed"})).await.0);

        // Once each, if the user left it to them.
        profile.change(Setting::UpToThem(vec![Own::Name, Own::Pronouns])).unwrap();
        for once in [true, false] {
            assert_eq!(call(&agent, "choose_name", json!({"name": "Reed"})).await.0, once);
            assert_eq!(call(&agent, "change_pronouns", json!({"pronouns": ""})).await.0, once);
        }
        assert_eq!(agent.profile().unwrap().settings.name, "Reed");
    }

    #[tokio::test]
    async fn no_access_means_no_access() {
        let folder = tempfile::tempdir().unwrap();
        let agent = agent(folder.path(), Access::default());
        assert!(!call(&agent, "run_command", json!({"command": "echo hi"})).await.0);
        assert!(!call(&agent, "read_file", json!({"path": "/etc/hostname"})).await.0);
        assert!(!call(&agent, "write_file", json!({"path": "../x", "text": "x"})).await.0);
        // Theirs, and nobody's asked.
        assert!(call(&agent, "write_file", json!({"path": "art/x", "text": "x"})).await.0);
        assert!(agent.profile().unwrap().own_folder().join("art/x").is_file());
        assert!(!call(&agent, "bring_in_files", json!({"path": "/etc"})).await.0);
    }

    #[tokio::test]
    async fn brings_everything_in() {
        let folder = tempfile::tempdir().unwrap();
        let agent = agent(folder.path(), Access::default());
        let old = folder.path().join("old app");
        for (file, words) in [
            ("art/frog.svg", "<svg/>"),
            ("art/.env", "KEY=abc123"),
            (".env", "# Mine\nGOVEE_API_KEY=abc123\nMODE=fast\n"),
            ("skills/Pond care/SKILL.md", "---\ndescription: Look after a pond\n---\nGently."),
        ] {
            fs::create_dir_all(old.join(file).parent().unwrap()).unwrap();
            fs::write(old.join(file), words).unwrap();
        }
        let moth = agent.profile().unwrap();
        let helper = agent.home.make_helper(Job::Import, &moth.id(), Some(&old)).unwrap();
        assert!(helper.settings.access.own.is_none());
        let helper = Agent::start(
            agent.home.clone(),
            helper.id(),
            "chameleon".into(),
            agent.workers.clone(),
        );
        let bring = async |name: &str, given: Value, asks: &str, allow: bool| {
            let (mut updates, _) = helper.follow();
            let answering = async {
                loop {
                    if let Ok(Update::Ask { ask, what, .. }) = updates.recv().await {
                        assert!(what.contains(asks), "{what}");
                        return helper.answer(ask, allow);
                    }
                }
            };
            let ((done, said), _) = tokio::join!(call(&helper, name, given), answering);
            assert_eq!(done, allow, "{said}");
            said.to_string()
        };
        let own = moth.own_folder();
        let art = json!({"path": old.join("art"), "into": "from before"});
        let asks = "copy 1 file, 1 KB, into Moth's own folder\n+ from before/art/frog.svg";
        bring("bring_in_files", art.clone(), asks, false).await;
        assert!(!own.join("from before").exists());
        let said = bring("bring_in_files", art, asks, true).await;
        assert!(said.contains("art/.env") && !own.join("from before/art/.env").exists(), "{said}");
        assert!(own.join("from before/art/frog.svg").is_file());
        for into in ["../..", "/tmp"] {
            let out = json!({"path": old.join("art"), "into": into});
            assert!(!call(&helper, "bring_in_files", out).await.0);
        }
        let skill = json!({"path": old.join("skills/Pond care")});
        bring("bring_in_skill", skill, "add the skill pond-care", true).await;
        let skills = agent.profile().unwrap().skills().unwrap();
        assert_eq!(skills[0].about, "Look after a pond");

        // Only names, and a no brings nothing.
        let (listed, names) =
            call(&helper, "bring_in_keys", json!({"path": old.join(".env")})).await;
        let names = names.to_string();
        assert!(listed && names.contains("GOVEE_API_KEY") && !names.contains("abc123"), "{names}");
        let keys = json!({"path": old.join(".env"), "names": "GOVEE_API_KEY"});
        let asks = "GOVEE_API_KEY, only for https://openapi.api.govee.com";
        bring("bring_in_keys", keys, asks, false).await;
        assert!(moth.keys().unwrap().is_empty());

        let (_, setup) = call(&helper, "see_their_setup", json!({})).await;
        let setup = setup.to_string();
        assert!(setup.contains("pond-care") && setup.contains("(from before)"), "{setup}");
        assert!(setup.contains("Heartbeat: off") && setup.contains("Keys: none"), "{setup}");
    }

    #[tokio::test]
    async fn a_yes_to_all_is_only_for_that_kind_and_that_chat() {
        let folder = tempfile::tempdir().unwrap();
        let mine = folder.path().join("mine");
        fs::create_dir(&mine).unwrap();
        let access = Access { folders: vec![mine.clone()], shell: true, ..Access::default() };
        let agent = agent(folder.path(), access);
        let asked = async |name: &str, given: Value, kind: &str| {
            let (mut updates, _) = agent.follow();
            let answering = async {
                loop {
                    if let Ok(Update::Ask { ask, all, .. }) = updates.recv().await {
                        assert_eq!(all.as_deref(), Some(kind));
                        return agent.take(Do::Answer { ask, allow: true, all: true });
                    }
                }
            };
            assert!(tokio::join!(call(&agent, name, given), answering).0.0);
        };
        let run = json!({"command": "echo hi"});
        asked("run_command", run.clone(), "commands").await;
        assert!(call(&agent, "run_command", run.clone()).await.0, "it didn't ask again");
        let write = json!({"path": mine.join("a.txt"), "text": "hi"});
        asked("write_file", write, "file changes").await;
        assert_eq!(agent.status().allowed, ["commands", "file changes"]);
        agent.take(Do::Fresh);
        assert!(agent.status().allowed.is_empty());
        asked("run_command", run, "commands").await;
    }

    #[tokio::test]
    async fn helpers_make_addons_and_get_each_other() {
        let folder = tempfile::tempdir().unwrap();
        let home = agent(folder.path(), Access::default()).home.clone();
        // Nothing real answers.
        let file = home.open("moth").unwrap().folder.join("profile.toml");
        let real = fs::read_to_string(&file).unwrap();
        let fake = "kind = \"provider\"\nprovider = \"nobody\"\nmodel = \"none\"";
        fs::write(&file, real.replace("kind = \"claude\"", fake)).unwrap();
        let old = folder.path().join("old app");
        fs::create_dir_all(&old).unwrap();
        let importer = home.make_helper(Job::Import, "moth", Some(&old)).unwrap();
        assert!(matches!(importer.settings.engine, EngineSettings::Provider { .. }));
        let running = tokio::spawn(crate::run(home.clone()));
        while !matches!(crate::status(&home).await, Ok(Some(_))) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(crate::status(&home).await.unwrap().unwrap().outdated, Some(false));
        // Beside the daemon's own, so its questions can be answered here.
        let importer = Agent::start(
            home.clone(),
            importer.id(),
            "chameleon".into(),
            Workers::new(home.clone()),
        );
        let bring = async |name: &str, given: Value, asks: &str, allow: bool| {
            let (mut updates, _) = importer.follow();
            let answering = async {
                loop {
                    if let Ok(Update::Ask { ask, what, .. }) = updates.recv().await {
                        assert!(what.contains(asks), "{what}");
                        return importer.answer(ask, allow);
                    }
                }
            };
            let ((done, said), _) = tokio::join!(call(&importer, name, given), answering);
            assert_eq!(done, allow, "{said}");
            said.to_string()
        };
        let bell = home.addons_folder().join("bell");
        let about = "name = \"Bell\"\nabout = \"Rings\"\nstart = \"echo ding\"\n";
        let write = json!({"path": bell.join("addon.toml"), "text": about});
        bring("write_file", write, "addon.toml", true).await;
        let tried = bring("try_addon", json!({"addon": "bell"}), "echo ding", true).await;
        assert!(tried.contains("ding"), "{tried}");
        bring("turn_on_addon", json!({"addon": "bell"}), "turn on Bell for Moth", true).await;
        assert_eq!(home.open("moth").unwrap().settings.addons, ["bell"]);
        assert!(!call(&importer, "run_command", json!({"command": "ls"})).await.0);
        let out = json!({"path": old.join("x"), "text": "x"});
        assert!(!call(&importer, "write_file", out).await.0, "it's only for looking");

        let get = json!({"job": "add-on", "brief": "Make a lamp."});
        bring("get_helper", get.clone(), "Make a lamp.", false).await;
        assert_eq!(home.helpers_of("moth").unwrap().len(), 1, "a no gets nobody");
        let same = json!({"job": "import", "brief": "x", "source": old});
        assert!(!call(&importer, "get_helper", same).await.0, "that's itself");
        let said = bring("get_helper", get, "get an add-on helper for Moth", true).await;
        assert!(said.contains("Moth's add-on helper is on it"), "{said}");
        let maker = home.open("moth-s-add-on-helper").unwrap();
        let waiting = |maker: &Profile| maker.settings.helps.clone().unwrap().asked_by;
        assert_eq!(waiting(&maker), Some(importer.id.clone()));
        let maker =
            Agent::start(home.clone(), maker.id(), "chameleon".into(), Workers::new(home.clone()));
        assert!(call(&maker, "report_back", json!({"text": "It glows."})).await.0);
        assert!(!call(&maker, "report_back", json!({"text": "Hi!"})).await.0, "only once");
        assert_eq!(waiting(&maker.profile().unwrap()), None);

        let mut stop = crate::connect(&home, &Open::Stop).await.unwrap();
        let _ = stop.next::<Update>().await;
        running.await.unwrap().unwrap();
    }

    #[tokio::test]
    #[ignore = "needs Podman or Docker, and downloads an image"]
    async fn a_container_only_has_their_folders() {
        let folder = tempfile::tempdir().unwrap();
        let mine = folder.path().join("mine, really");
        fs::create_dir(&mine).unwrap();
        let access = Access {
            reach: Reach::Container,
            folders: vec![mine.clone()],
            shell: true,
            ask: Ask::Never,
            ..Access::default()
        };
        let agent = agent(folder.path(), access);
        fs::create_dir_all(agent.received()).unwrap();
        fs::write(agent.received().join("leaf.txt"), "green").unwrap();
        let run = async |command: &str| {
            let (_, said) = call(&agent, "run_command", json!({"command": command})).await;
            said[0]["text"].as_str().unwrap().to_owned()
        };
        let own = agent.profile().unwrap().own_folder();
        assert_eq!(run("pwd; echo hi > a.txt").await, format!("{}\n", own.display()));
        assert_eq!(fs::read_to_string(own.join("a.txt")).unwrap(), "hi\n");
        run(&format!("echo hi > '{}/a.txt'", mine.display())).await;
        let outside = agent.profile().unwrap().folder.join("profile.toml");
        assert!(run(&format!("cat '{}'", outside.display())).await.contains("No such file"));
        assert_eq!(run("cat /received/leaf.txt").await, "green");
        assert!(run("touch /received/x").await.contains("Read-only"));
        run("touch ~/kept /installed; sleep 1000 &").await;
        let left = run("ls ~/kept /installed; grep -l sleep /proc/[0-9]*/comm | wc -l").await;
        // Only the one that keeps the container open.
        assert_eq!(left.lines().last(), Some("1"), "{left}");
        assert!(left.contains("kept") && !left.contains("No such file"), "{left}");
        let stopping = async {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            agent.stop();
        };
        let (stopped, ()) = tokio::join!(run("sleep 500"), stopping);
        assert_eq!(stopped, "(the user stopped this)");
        fs::remove_file(mine.join("a.txt")).expect("files made in there belong to the user");
        let (profile, program) = (agent.profile().unwrap(), crate::container::runtime().unwrap());
        let name = crate::container::name(&profile);
        let exists = || {
            let mut inspect = std::process::Command::new(program);
            inspect.args(["container", "inspect", &name]).output().unwrap().status.success()
        };
        assert!(exists());
        crate::container::remove(&profile).await.unwrap();
        assert!(!exists());
    }

    #[tokio::test]
    async fn waits_for_yes_and_respects_no() {
        let folder = tempfile::tempdir().unwrap();
        let mine = folder.path().join("mine");
        fs::create_dir(&mine).unwrap();
        let access = Access { folders: vec![mine.clone()], shell: true, ..Access::default() };
        let agent = agent(folder.path(), access);
        for allow in [false, true] {
            let (mut updates, _) = agent.follow();
            let answering = async {
                loop {
                    if let Ok(Update::Ask { ask, what, .. }) = updates.recv().await {
                        assert!(what.contains("+ hello"));
                        assert!(!mine.join("a.txt").exists(), "changed before the answer");
                        return agent.answer(ask, allow);
                    }
                }
            };
            let writing =
                call(&agent, "write_file", json!({"path": mine.join("a.txt"), "text": "hello"}));
            let ((saved, _), _) = tokio::join!(writing, answering);
            assert_eq!(saved, allow);
            assert_eq!(mine.join("a.txt").exists(), allow);
        }

        // Bringing someone's personality in shows the old one, and needs a yes too.
        let moth = agent.profile().unwrap();
        moth.clone().change(Setting::Soul("Loud.".into())).unwrap();
        let helper = agent.home.make_helper(Job::Import, &moth.id(), Some(&mine)).unwrap();
        let helper = Agent::start(
            agent.home.clone(),
            helper.id(),
            "chameleon".into(),
            agent.workers.clone(),
        );
        for allow in [false, true] {
            let (mut updates, _) = helper.follow();
            let answering = async {
                loop {
                    if let Ok(Update::Ask { ask, what, .. }) = updates.recv().await {
                        assert!(what.contains("- Loud.\n+ Quiet."), "{what}");
                        return helper.answer(ask, allow);
                    }
                }
            };
            let bringing = call(&helper, "bring_in_personality", json!({"text": "Quiet."}));
            tokio::join!(bringing, answering);
            let now = if allow { "Quiet." } else { "Loud." };
            assert_eq!(moth.soul().unwrap().trim(), now);
        }
        // One yes to all of the keepsakes, until it's taken back.
        let keep = async |title: &str| {
            let new = json!({"title": title, "why": "x", "date": "2026-11-21"});
            call(&helper, "bring_in_keepsake", new).await.0
        };
        let (mut updates, _) = helper.follow();
        let answering = async {
            loop {
                if let Ok(Update::Ask { ask, all, .. }) = updates.recv().await {
                    assert_eq!(all.as_deref(), Some("keepsakes"));
                    return helper.take(Do::Answer { ask, allow: true, all: true });
                }
            }
        };
        let (kept, ()) = tokio::join!(keep("A photo"), answering);
        assert!(kept && keep("Another").await);
        let mut after = std::iter::from_fn(|| updates.try_recv().ok());
        assert!(!after.any(|update| matches!(update, Update::Ask { .. })), "it didn't ask again");
        helper.stop();
        assert!(keep("Still").await, "stopping doesn't take it back");
        assert_eq!(helper.status().allowed, ["keepsakes"]);
        helper.take(Do::AskAgain);
        let answering = async {
            while !matches!(updates.recv().await, Ok(Update::Ask { .. })) {}
            helper.stop();
        };
        assert!(!tokio::join!(keep("One more"), answering).0);
        // Another folder, with a yes. What holds keys stays closed.
        let other = folder.path().join("other");
        fs::create_dir_all(other.join("art")).unwrap();
        fs::write(other.join(".env"), "KEY=abc123").unwrap();
        fs::write(other.join("art/frog.md"), "green").unwrap();
        let frog = json!({"path": other.join("art/frog.md")});
        assert!(!call(&helper, "read_file", frog.clone()).await.0);
        let answering = async {
            loop {
                if let Ok(Update::Ask { ask, what, .. }) = updates.recv().await {
                    assert!(what.starts_with("look in /") && what.contains("their art"), "{what}");
                    return helper.answer(ask, true);
                }
            }
        };
        let ask = json!({"folder": other, "why": "their art"});
        let ((opened, _), _) =
            tokio::join!(call(&helper, "look_in_another_folder", ask), answering);
        assert!(opened && call(&helper, "read_file", frog).await.0);
        assert!(!call(&helper, "read_file", json!({"path": other.join(".env")})).await.0);
        let change = json!({"path": other.join("art/frog.md"), "text": "red"});
        assert!(!call(&helper, "write_file", change).await.0, "it's only for looking");
        for (file, words) in
            [(".env", "KEY=abc123"), ("config.yaml", "api_key: abc123\npet: frog\n")]
        {
            fs::write(mine.join(file), words).unwrap();
        }
        let read = async |file: &str| call(&helper, "read_file", json!({"path": file})).await;
        assert!(!read(".env").await.0, "it holds keys");
        let settings = read("config.yaml").await.1.to_string();
        assert!(settings.contains("frog") && !settings.contains("abc123"), "{settings}");
        let not_theirs = call(&agent, "bring_in_personality", json!({"text": "x"})).await;
        assert!(!not_theirs.0, "only an import helper can");

        // Stopping counts as no.
        let (mut updates, _) = agent.follow();
        let stopping = async {
            while !matches!(updates.recv().await, Ok(Update::Ask { .. })) {}
            agent.stop();
        };
        let running = call(&agent, "run_command", json!({"command": "touch b.txt"}));
        let ((ran, _), ()) = tokio::join!(running, stopping);
        assert!(!ran && !mine.join("b.txt").exists());
        assert_eq!(agent.status().asks, 0);
    }

    #[tokio::test]
    async fn steers_sessions_and_hears_how_they_went() {
        let folder = tempfile::tempdir().unwrap();
        let access = Access { projects: true, ask: Ask::Never, ..Access::default() };
        let agent = agent(folder.path(), access);
        let pond = folder.path().join("Pond");
        fs::create_dir(&pond).unwrap();
        agent.home.add_project(&pond).unwrap();
        let listed = async || {
            let profile = agent.profile().unwrap();
            list(&agent, profile).await.iter().any(|tool| tool["name"] == "start_session")
        };
        let job = json!({"project": "Pond", "brief": "Count the frogs\nAll of them", "model": "m"});
        assert!(!listed().await, "projects are off");
        assert!(!call(&agent, "start_session", job.clone()).await.0);
        let mut config = Config::load(&agent.home).unwrap();
        config.projects = true;
        config.save(&agent.home).unwrap();
        assert!(listed().await);

        // Tests don't start engines, so it fails, and that's what they hear.
        let (mut updates, _) = agent.follow();
        let (worked, said) = call(&agent, "start_session", job.clone()).await;
        assert!(worked, "{said}");
        let heard = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Ok(Update::Started { from, text, .. }) = updates.recv().await {
                    return (from, text);
                }
            }
        });
        let (from, text) = heard.await.unwrap();
        assert_eq!(from, "project");
        assert!(text.contains("\"Count the frogs\" failed: tests don't start engines"), "{text}");
        let sessions = agent.home.sessions("pond").unwrap();
        assert_eq!(sessions[0].how.model.as_deref(), Some("m"));
        assert_eq!(agent.home.project("pond").unwrap().how.model, None, "the user's own is kept");
        let (_, all) = call(&agent, "list_projects", json!({})).await;
        assert!(all[0]["text"].as_str().unwrap().contains(&sessions[0].id), "{all}");
        let nothing = json!({"project": "pond", "session": sessions[0].id});
        assert!(call(&agent, "stop_session", nothing.clone()).await.0);
        let away = json!({"project": "../..", "session": "x"});
        assert!(!call(&agent, "read_session", away).await.0);
        let away = json!({"project": "pond", "session": "../../profiles"});
        assert!(!call(&agent, "read_session", away).await.0);

        let access = Access { ask: Ask::Never, ..Access::default() };
        agent.profile().unwrap().change(Setting::Access(access)).unwrap();
        assert!(!call(&agent, "start_session", job).await.0, "taking it away works at once");
    }
}
