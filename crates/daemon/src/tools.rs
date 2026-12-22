//! The agent's tools, as an MCP server: memory, keepsakes, files and the shell.
//!
//! Every engine speaks MCP, so one version works for all of them, and "ask first" means the
//! same thing everywhere.

use crate::addons::{Server, Whose, try_out};
use crate::agent::{Agent, Command};
use crate::reload::BRIDGE;
use crate::{check, judge};
use chameleon_core::access::{Ask, Change, Reach};
use chameleon_core::addons::Addon;
use chameleon_core::config::Config;
use chameleon_core::files::{self, invalid};
use chameleon_core::heartbeat::{Every, Heartbeat};
use chameleon_core::helpers::Job;
use chameleon_core::keepsakes::NewKeepsake;
use chameleon_core::memory::Memory;
use chameleon_core::missed::Missed;
use chameleon_core::oldchats::{self, Chat};
use chameleon_core::profile::{EngineSettings, Own, Profile, Setting};
use chameleon_core::wake::{Quiet, Rule};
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
    let failed = |error: io::Error| json!({"content": [text(error.to_string())], "isError": true});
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
                    Tools { agent, profile, review }.call(name, &params["arguments"]).await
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
fn prefix(addon: &Addon) -> String {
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
    if builds_addons(profile) {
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
        let whole = ("text", "All of it, in the words it was written in", true);
        let about = "Give the agent you're helping their old personality, in place of what's \
                     there. The user is asked.";
        tools.push(tool("bring_in_personality", about, &[whole]));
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
        let start =
            if access.folders.is_empty() { "their home folder" } else { "your first folder" };
        let relative = format!("Relative to {start}, or a full path");
        let path = ("path", relative.as_str(), true);
        tools.push(tool("list_folder", "See what's in one of the user's folders.", &[path]));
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
    if access.shell {
        let place = match access.reach {
            Reach::Container => "bash, in your container",
            _ if cfg!(windows) => "PowerShell, on the user's computer",
            _ => "bash, on the user's computer",
        };
        let about = format!(
            "Run a command in {place}. It gets 10 minutes, and \
             anything it leaves running is stopped when it ends."
        );
        tools.push(tool("run_command", &about, &[("command", "The command", true)]));
    }
    tools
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
                "Use this file in the archive, such as \"garden\", instead of your main memory",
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
                &[("file", "The file's name", false)],
            ));
        }
    }
    tools
}

fn builds_addons(profile: &Profile) -> bool {
    profile.settings.helps.as_ref().is_some_and(|helps| helps.job != Job::Import)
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
        if self.review {
            return of_memory(&self.profile);
        }
        let mut tools = self.of_addons().await;
        tools.extend(own(&self.profile));
        tools.retain(|tool| self.profile.settings.can_use(tool["name"].as_str().unwrap_or("")));
        tools
    }

    /// Asks the user first, if they want to be asked about this. `whole` is `what` without
    /// anything left out, and `call` is the tool and its arguments.
    async fn may(&self, what: String, whole: &str, call: (&str, &Value)) -> io::Result<()> {
        let checked = self.agent.checked.lock().unwrap().take(call.0, call.1);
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
        self.agent.ask(what, why).await
    }

    /// Makes a change to the user's files, once they've said yes if they want to be asked.
    async fn change(&self, change: Change, call: (&str, &Value)) -> io::Result<()> {
        self.may(change.summary.clone(), &change.whole, call).await?;
        let summary = change.summary.lines().next().unwrap_or_default().to_owned();
        {
            let _changing = self.agent.changing.lock().await;
            change.make()?;
        }
        self.agent.send(Command::Did(summary));
        Ok(())
    }

    async fn server(&self, addon: &Addon) -> io::Result<Option<Arc<Server>>> {
        let answers = self.profile.answers(&addon.id);
        let mut servers = self.agent.servers.lock().await;
        if let Some(server) = servers.get(&addon.id).filter(|server| server.is_open(&answers)) {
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
                "it's on, but does nothing until the user fills in its {lacking}, in the side \
                 panel under Add-ons and skills"
            ),
            None => "it's on, from their next message".into(),
        })
    }

    /// Who a helper is for.
    fn helped(&self) -> io::Result<Profile> {
        let helps = self.profile.settings.helps.as_ref();
        self.agent.home.open(helps.map_or("", |helps| &helps.agent))
    }

    async fn look_through_chats(&self, path: &str, from: usize) -> io::Result<String> {
        let found = chats(self.profile.settings.access.file(path)?).await?;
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
        let found = chats(self.profile.settings.access.file(path)?).await?;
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
        self.agent.ask(what, None).await?;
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
        self.agent.ask(what, None).await?;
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
        Ok("the user said yes, and it counts from now on".into())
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

    /// What a call would do, as the user would be asked about it. None if its arguments aren't
    /// enough to tell whether it's risky, or it never is.
    pub fn what(&self, name: &str, arguments: &Value) -> io::Result<Option<String>> {
        let access = &self.profile.settings.access;
        let given = |key: &str| arguments[key].as_str().unwrap_or_default();
        Ok(Some(match name {
            "write_file" => access.write(given("path"), given("text"))?.summary,
            "edit_file" => access.edit(given("path"), given("old"), given("new"))?.summary,
            "run_command" => format!("run a command\n{}", given("command")),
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
                self.change(access.write(required("path")?, required("text")?)?, call).await?;
                return Ok(vec![text("saved")]);
            }
            "edit_file" => {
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
            "run_command" => return Ok(vec![text(self.run(required("command")?, call).await?)]),
            "try_addon" if builds_addons(&self.profile) => {
                return Ok(vec![text(self.try_addon(required("addon")?, call).await?)]);
            }
            "turn_on_addon" if builds_addons(&self.profile) => {
                let done = self.turn_on_addon(required("addon")?, optional("wake_on")).await?;
                return Ok(vec![text(done)]);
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
            "bring_in_personality" if imports(&self.profile) => {
                let done = self.bring_in_personality(required("text")?.trim()).await?;
                return Ok(vec![text(done)]);
            }
            "bring_in_keepsake" if imports(&self.profile) => {
                let file = optional("file").map(|file| access.file(file)).transpose()?;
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
                match picture(&access.file(path)?)? {
                    Some(picture) => vec![picture],
                    None => vec![text(access.read(path, from_line()?)?)],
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

fn text(text: impl Into<String>) -> Value {
    json!({"type": "text", "text": text.into()})
}

fn picture(file: &Path) -> io::Result<Option<Value>> {
    let image = Image::open(file)?;
    Ok(image.map(|image| json!({"type": "image", "mimeType": image.mime, "data": image.data})))
}

/// Every argument is text: its name, what it's for, and whether it's needed.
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
    use crate::wire::Update;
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
            missed: Missed::Keep,
            pronouns: None,
            asleep: false,
            up_to_them: vec![],
            tell_time: false,
            background_review: false,
            can_edit_self: true,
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
        Agent::start(home, "moth".into(), "chameleon".into())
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
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 9, "no file or shell tools");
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
        assert!(!call(&agent, "write_file", json!({"path": "x", "text": "x"})).await.0);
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
            image: None,
        };
        let agent = agent(folder.path(), access);
        fs::create_dir_all(agent.received()).unwrap();
        fs::write(agent.received().join("leaf.txt"), "green").unwrap();
        let run = async |command: &str| {
            let (_, said) = call(&agent, "run_command", json!({"command": command})).await;
            said[0]["text"].as_str().unwrap().to_owned()
        };
        assert_eq!(run("pwd; echo hi > a.txt").await, format!("{}\n", mine.display()));
        assert_eq!(fs::read_to_string(mine.join("a.txt")).unwrap(), "hi\n");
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
            let writing = call(&agent, "write_file", json!({"path": "a.txt", "text": "hello"}));
            let ((saved, _), ()) = tokio::join!(writing, answering);
            assert_eq!(saved, allow);
            assert_eq!(mine.join("a.txt").exists(), allow);
        }

        // Bringing someone's personality in shows the old one, and needs a yes too.
        let moth = agent.profile().unwrap();
        moth.clone().change(Setting::Soul("Loud.".into())).unwrap();
        let helper = agent.home.make_helper(Job::Import, &moth.id(), Some(&mine)).unwrap();
        let helper = Agent::start(agent.home.clone(), helper.id(), "chameleon".into());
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
}
