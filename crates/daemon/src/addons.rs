//! Running add-ons: their connectors, their tools, and what they do around a chat.
//! docs/addons.md is what this promises them.

use crate::agent::{Agent, Command as Tell};
use crate::shell::{self, Family};
use chameleon_core::addons::Addon;
use chameleon_core::answers::Answers;
use chameleon_core::config::Config;
use chameleon_core::files::invalid;
use chameleon_core::profile::{Home, Profile};
use chameleon_core::wake::Event;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{fs, io, io::Write as _};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const START: Duration = Duration::from_secs(30);
const AFTER: Duration = Duration::from_secs(120);
const SET_UP: Duration = Duration::from_secs(60);
/// Someone has to find their password.
const SIGN_IN: Duration = Duration::from_secs(600);
const TOOL: Duration = Duration::from_secs(600);
/// How long a connector has to last before it counts as working.
const SETTLED: Duration = Duration::from_secs(10);
const LONGEST_WAIT: Duration = Duration::from_secs(300);

/// Who an add-on is running for.
#[derive(Clone)]
pub struct Whose {
    home: Home,
    agent: String,
    data: PathBuf,
    memory: PathBuf,
    answers: Answers,
    /// What the user is called, for `CHAMELEON_USER_WORD`.
    user: String,
}

/// The user's own word for themselves.
fn user_word(home: &Home) -> String {
    Config::load(home).unwrap_or_default().words.user
}

impl Whose {
    pub fn new(home: &Home, profile: &Profile, addon: &Addon) -> Whose {
        Whose {
            home: home.clone(),
            agent: profile.id(),
            data: profile.addon_data(addon),
            memory: profile.folder.join("memory"),
            answers: profile.answers(&addon.id),
            user: user_word(home),
        }
    }

    /// With answers that aren't saved yet.
    pub fn with(self, answers: Answers) -> Whose {
        Whose { answers, ..self }
    }

    /// Nobody, for trying one out.
    pub fn nobody(home: &Home) -> Whose {
        let folder = home.run().join("trying");
        let (data, memory) = (folder.join("data"), folder.join("memory"));
        let agent = "trying".into();
        let user = user_word(home);
        Whose { home: home.clone(), agent, data, memory, answers: Answers::new(), user }
    }

    async fn command(&self, addon: &Addon, text: &str) -> io::Result<Command> {
        if let Some(lacking) = addon.lacks(&self.answers) {
            return Err(invalid(lacks(addon, lacking)));
        }
        self.unchecked(addon, text).await
    }

    /// The same, before everything it needs is there.
    async fn unchecked(&self, addon: &Addon, text: &str) -> io::Result<Command> {
        let (asking, answers) = (addon.clone(), self.answers.clone());
        // The keyring can wait for the user to unlock it.
        let told = tokio::task::spawn_blocking(move || asking.told(&answers));
        let told = told.await.map_err(io::Error::other)??;
        fs::create_dir_all(&self.data)?;
        fs::create_dir_all(&self.memory)?;
        let mut command = shell::command(text);
        command
            .current_dir(&addon.folder)
            .env("PATH", path())
            .env("CHAMELEON_HOME", self.home.path())
            .env("CHAMELEON_AGENT", &self.agent)
            .env("CHAMELEON_DATA", &self.data)
            .env("CHAMELEON_MEMORY", &self.memory)
            .env("CHAMELEON_USER_WORD", &self.user)
            .envs(told)
            // Otherwise Python keeps events to itself until it has a lot of them.
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        Ok(command)
    }

    fn log(&self, addon: &Addon) -> io::Result<fs::File> {
        let folder = self.home.run().join(&self.agent);
        fs::create_dir_all(&folder)?;
        fs::File::options().create(true).append(true).open(folder.join(format!("{}.log", addon.id)))
    }
}

fn lacks(addon: &Addon, lacking: &str) -> String {
    format!("{} needs its {lacking}. It's in Add-ons and skills", addon.about.name)
}

/// This `chameleon` comes first, for the add-ons that come with it.
fn path() -> OsString {
    let usual = chameleon_engine::path();
    let own = std::env::current_exe().ok().and_then(|own| Some(own.parent()?.to_owned()));
    let folders = own.into_iter().chain(std::env::split_paths(&usual));
    std::env::join_paths(folders).unwrap_or(usual)
}

/// Runs a command to its end and returns what it printed.
async fn once(mut command: Command, input: &str, limit: Duration) -> io::Result<String> {
    let mut child = command.spawn()?;
    let _family = Family::of(&child);
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let input = input.to_owned();
    let work = async {
        // It may not care what it's given.
        let _ = stdin.write_all(input.as_bytes()).await;
        drop(stdin);
        child.wait_with_output().await
    };
    let output = timeout(limit, work).await;
    let output = output.map_err(|_| {
        io::Error::other(format!("it took longer than {} seconds", limit.as_secs()))
    })??;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<_> = error.trim().lines().collect();
    let last = lines[lines.len().saturating_sub(6)..].join("\n");
    Err(io::Error::other(if last.is_empty() { output.status.to_string() } else { last }))
}

/// What each add-on that's `wanted` has to say at the start of a chat.
pub async fn told(
    home: &Home,
    profile: &Profile,
    wanted: impl Fn(&str) -> bool,
) -> io::Result<Vec<(String, String)>> {
    let mut told = vec![];
    for addon in profile.addons()?.into_iter().filter(|addon| wanted(&addon.id)) {
        let Some(start) = &addon.about.start else { continue };
        let command = Whose::new(home, profile, &addon).command(&addon, start).await?;
        let name = addon.about.name.clone();
        let said = once(command, "", START).await;
        let said =
            said.map_err(|error| io::Error::other(format!("{name} couldn't get ready: {error}")))?;
        if !said.trim().is_empty() {
            told.push((name, said));
        }
    }
    Ok(told)
}

/// Gives a finished reply to the add-ons that want it. Returns what went wrong.
pub async fn after(home: &Home, profile: &Profile, turn: &Value) -> Vec<String> {
    let addons = match profile.addons() {
        Ok(addons) => addons,
        Err(error) => return vec![error.to_string()],
    };
    let mut problems = vec![];
    for addon in addons {
        let Some(after) = &addon.about.after else { continue };
        let done = async {
            let command = Whose::new(home, profile, &addon).command(&addon, after).await?;
            once(command, &format!("{turn}\n"), AFTER).await
        };
        if let Err(error) = done.await {
            problems.push(format!("{} missed that reply: {error}", addon.about.name));
        }
    }
    problems
}

/// The connectors that are running for one agent.
#[derive(Default)]
pub struct Connectors(BTreeMap<String, Connector>);

struct Connector {
    command: String,
    shows_replying: bool,
    in_parts: bool,
    takes_questions: bool,
    answers: Answers,
    user: String,
    replies: mpsc::UnboundedSender<Value>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Connector {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Connectors {
    /// Starts and stops them to match what's on.
    pub fn look(&mut self, agent: &Arc<Agent>, profile: &Profile, addons: &[Addon]) {
        let user = user_word(&agent.home);
        self.0.retain(|id, connector| {
            let wanted = addons.iter().find(|addon| addon.id == *id);
            wanted.is_some_and(|a| a.about.connector.as_ref() == Some(&connector.command))
                && profile.answers(id) == connector.answers
                && connector.user == user
        });
        agent.forget_problems(|id| !self.0.contains_key(id));
        for addon in addons {
            let Some(command) = &addon.about.connector else { continue };
            if self.0.contains_key(&addon.id) {
                continue;
            }
            let answers = profile.answers(&addon.id);
            if let Some(lacking) = addon.lacks(&answers) {
                agent.addon_problem(&addon.id, Some(lacks(addon, lacking)));
                continue;
            }
            let (replies, receiver) = mpsc::unbounded_channel();
            let whose = Whose::new(&agent.home, profile, addon);
            let task = tokio::spawn(connect(agent.clone(), whose, addon.clone(), receiver));
            let connector = Connector {
                command: command.clone(),
                shows_replying: addon.about.shows_replying,
                in_parts: addon.about.replies_in_parts,
                takes_questions: addon.about.takes_questions,
                answers,
                user: user.clone(),
                replies,
                task,
            };
            self.0.insert(addon.id.clone(), connector);
        }
    }

    /// The next look starts them again.
    pub fn stop(&mut self) {
        self.0.clear();
    }

    /// False if it isn't running any more.
    pub fn reply(&self, addon: &str, text: &str, to: &Value) -> bool {
        self.send(addon, json!({"text": text, "to": to}))
    }

    /// Something Chameleon says itself, not the agent. False if it isn't running any more.
    pub fn note(&self, addon: &str, text: &str, to: &Value) -> bool {
        self.send(addon, json!({"text": text, "note": true, "to": to}))
    }

    /// Passes on a question for the user. `note` is for whoever else is there. False if the
    /// add-on can't take it, and then they only get the note.
    pub fn ask(&self, addon: &str, mut question: Value, note: Option<&str>, to: &Value) -> bool {
        if !self.0.get(addon).is_some_and(|connector| connector.takes_questions) {
            note.map(|note| self.note(addon, note, to));
            return false;
        }
        question["to"] = to.clone();
        question["note"] = note.into();
        self.send(addon, question)
    }

    /// That question is over.
    pub fn asked(&self, addon: &str, ask: u64, allowed: Option<bool>) {
        self.send(addon, json!({"asked": ask, "allowed": allowed}));
    }

    fn send(&self, addon: &str, message: Value) -> bool {
        self.0.get(addon).is_some_and(|connector| connector.replies.send(message).is_ok())
    }

    pub fn in_parts(&self, addon: &str) -> bool {
        self.0.get(addon).is_some_and(|connector| connector.in_parts)
    }

    /// Says whether a reply is on its way, if the add-on shows that.
    pub fn replying(&self, addon: &str, on: bool, to: &Value) {
        if let Some(connector) = self.0.get(addon).filter(|connector| connector.shows_replying) {
            let _ = connector.replies.send(json!({"replying": on, "to": to}));
        }
    }
}

/// Keeps a connector running.
async fn connect(
    agent: Arc<Agent>,
    whose: Whose,
    addon: Addon,
    mut replies: mpsc::UnboundedReceiver<Value>,
) {
    let mut wait = Duration::from_secs(5);
    loop {
        let began = Instant::now();
        let ended = run_connector(&agent, &whose, &addon, &mut replies).await;
        let error = ended.err().map_or("it finished".into(), |error| error.to_string());
        if began.elapsed() > Duration::from_secs(60) {
            wait = Duration::from_secs(5);
        }
        let problem =
            format!("{} stopped: {error}. Trying again in {}s", addon.about.name, wait.as_secs());
        agent.addon_problem(&addon.id, Some(problem));
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(LONGEST_WAIT);
    }
}

/// What a connector can print.
#[derive(Deserialize)]
#[serde(untagged)]
enum Said {
    Problem {
        problem: String,
    },
    Answer {
        answer: u64,
        allow: bool,
        #[serde(default)]
        all: bool,
    },
    Event(Event),
}

async fn run_connector(
    agent: &Agent,
    whose: &Whose,
    addon: &Addon,
    replies: &mut mpsc::UnboundedReceiver<Value>,
) -> io::Result<()> {
    let text = addon.about.connector.as_deref().unwrap_or_default();
    let mut log = whose.log(addon)?;
    let mut child = whose.command(addon, text).await?.spawn()?;
    let _family = Family::of(&child);
    let last = Arc::new(Mutex::new(String::new()));
    let mut errors = BufReader::new(child.stderr.take().expect("stderr is piped")).split(b'\n');
    let said = last.clone();
    let logging = tokio::spawn(async move {
        while let Ok(Some(line)) = errors.next_segment().await {
            let line = String::from_utf8_lossy(&line).into_owned();
            let _ = writeln!(log, "{line}");
            if !line.trim().is_empty() {
                *said.lock().unwrap() = line;
            }
        }
    });
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let mut lines = BufReader::new(child.stdout.take().expect("stdout is piped")).split(b'\n');
    let settled = tokio::time::sleep(SETTLED);
    tokio::pin!(settled);
    let mut working = false;
    loop {
        tokio::select! {
            line = lines.next_segment() => {
                let Some(line) = line? else {
                    let status = child.wait().await?;
                    // Something it started could still have it open.
                    let _ = timeout(Duration::from_secs(1), logging).await;
                    let last = last.lock().unwrap().clone();
                    return match status.success() {
                        true => Ok(()),
                        false if last.is_empty() => Err(io::Error::other(status.to_string())),
                        false => Err(io::Error::other(last)),
                    };
                };
                if line.trim_ascii().is_empty() {
                    continue;
                }
                match serde_json::from_slice::<Said>(&line) {
                    Ok(Said::Problem { problem }) => {
                        agent.note(format!("{}: {problem}", addon.about.name));
                    }
                    Ok(Said::Answer { answer, allow, all }) => {
                        let addon = addon.id.clone();
                        agent.send(Tell::Answer { addon, ask: answer, allow, all });
                    }
                    Ok(Said::Event(event)) => {
                        agent.send(Tell::Event { addon: addon.id.clone(), event });
                    }
                    Err(error) => {
                        let line = String::from_utf8_lossy(&line);
                        let line: String = line.chars().take(200).collect();
                        let problem = format!("{} sent something that isn't an event ({error}): {line}", addon.about.name);
                        agent.addon_problem(&addon.id, Some(problem));
                    }
                }
            }
            Some(reply) = replies.recv() => {
                stdin.write_all(format!("{reply}\n").as_bytes()).await?;
                stdin.flush().await?;
            }
            _ = &mut settled, if !working => {
                working = true;
                agent.addon_problem(&addon.id, None);
            }
        }
    }
}

/// An add-on's MCP server.
pub struct Server {
    requests: mpsc::UnboundedSender<(Value, oneshot::Sender<Value>)>,
    pub tools: Vec<Value>,
    answers: Answers,
    user: String,
}

impl Server {
    pub async fn open(whose: &Whose, addon: &Addon) -> io::Result<Option<Server>> {
        let Some(text) = &addon.about.tools else { return Ok(None) };
        let mut child = whose.command(addon, text).await?.stderr(whose.log(addon)?).spawn()?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let (requests, receiver) = mpsc::unbounded_channel();
        tokio::spawn(pass_requests(child, stdin, receiver));
        let mut server = Server {
            requests,
            tools: vec![],
            answers: whose.answers.clone(),
            user: whose.user.clone(),
        };
        let ready = async {
            let hello = json!({"protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "chameleon", "version": env!("CARGO_PKG_VERSION")}});
            server.ask("initialize", hello).await?;
            // Without an ID, it's a notification.
            let (nobody, _) = oneshot::channel();
            let _ = server.requests.send((json!({"method": "notifications/initialized"}), nobody));
            server.ask("tools/list", json!({})).await
        };
        let found = timeout(START, ready).await.map_err(|_| io::Error::other("it didn't answer"));
        let found = found.and_then(|found| found);
        let found = found.map_err(|error| {
            io::Error::other(format!("{}'s tools don't work: {error}", addon.about.name))
        })?;
        server.tools = found["tools"].as_array().cloned().unwrap_or_default();
        Ok(Some(server))
    }

    /// Whether it's running, with these answers and this word for the user.
    pub fn is_open(&self, answers: &Answers, user: &str) -> bool {
        !self.requests.is_closed() && self.answers == *answers && self.user == user
    }

    async fn ask(&self, method: &str, params: Value) -> io::Result<Value> {
        let (sender, answer) = oneshot::channel();
        let request = json!({"id": 0, "method": method, "params": params});
        let gone = || io::Error::other("it stopped, see its log");
        self.requests.send((request, sender)).map_err(|_| gone())?;
        let mut answer = answer.await.map_err(|_| gone())?;
        match answer["error"]["message"].as_str() {
            Some(error) => Err(io::Error::other(error)),
            None => Ok(answer["result"].take()),
        }
    }

    pub async fn call(&self, name: &str, arguments: &Value) -> io::Result<Vec<Value>> {
        let asked = self.ask("tools/call", json!({"name": name, "arguments": arguments}));
        let answer = timeout(TOOL, asked).await.map_err(|_| invalid("it took too long"))??;
        let content = answer["content"].as_array().cloned().unwrap_or_default();
        if answer["isError"] == true {
            let text: Vec<_> = content.iter().filter_map(|part| part["text"].as_str()).collect();
            return Err(io::Error::other(text.join("\n")));
        }
        Ok(content)
    }
}

/// Numbers the requests and matches up the answers, until nobody's asking any more.
async fn pass_requests(
    mut child: Child,
    mut stdin: ChildStdin,
    mut requests: mpsc::UnboundedReceiver<(Value, oneshot::Sender<Value>)>,
) {
    let _family = Family::of(&child);
    let mut lines = BufReader::new(child.stdout.take().expect("stdout is piped")).split(b'\n');
    let mut waiting = BTreeMap::new();
    let mut last = 0u64;
    loop {
        tokio::select! {
            request = requests.recv() => {
                let Some((mut request, answer)) = request else { return };
                request["jsonrpc"] = "2.0".into();
                if request.get("id").is_some() {
                    last += 1;
                    request["id"] = last.into();
                    waiting.insert(last, answer);
                }
                if stdin.write_all(format!("{request}\n").as_bytes()).await.is_err() {
                    return;
                }
                let _ = stdin.flush().await;
            }
            line = lines.next_segment() => {
                let Ok(Some(line)) = line else { return };
                let Ok(message) = serde_json::from_slice::<Value>(&line) else { continue };
                if message.get("method").is_some() {
                    // It's asking for something, which isn't supported.
                    continue;
                }
                let answer = message["id"].as_u64().and_then(|id| waiting.remove(&id));
                if let Some(answer) = answer {
                    let _ = answer.send(message);
                }
            }
        }
    }
}

/// What an add-on's `setup` is run for.
#[derive(Clone, Copy)]
pub enum Reason<'a> {
    Check,
    /// The setting whose button was pressed.
    SignIn(&'a str),
    /// Part of someone's name.
    Search(&'a str),
}

/// Runs an add-on's `setup` and passes on each thing it says.
pub async fn set_up(
    whose: &Whose,
    addon: &Addon,
    reason: Reason<'_>,
    tell: mpsc::UnboundedSender<Value>,
) -> io::Result<()> {
    let Some(text) = &addon.about.setup else { return Ok(()) };
    let mut command = whose.unchecked(addon, text).await?;
    match reason {
        Reason::Check => &mut command,
        Reason::SignIn(setting) => command.env("SIGN_IN", setting),
        Reason::Search(name) => command.env("SEARCH", name),
    };
    let mut child = command.spawn()?;
    let _family = Family::of(&child);
    let mut lines = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let work = async {
        while let Some(line) = lines.next_line().await? {
            if let Ok(said) = serde_json::from_str(&line) {
                let _ = tell.send(said);
            }
        }
        child.wait_with_output().await
    };
    let limit = if matches!(reason, Reason::SignIn(_)) { SIGN_IN } else { SET_UP };
    let ended = timeout(limit, work).await.map_err(|_| invalid("it took too long"))??;
    if ended.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&ended.stderr);
    let last = error.lines().rfind(|line| !line.trim().is_empty());
    Err(io::Error::other(last.map_or_else(|| ended.status.to_string(), str::to_owned)))
}

/// Runs every part of an add-on once and says what happened.
pub async fn try_out(whose: &Whose, addon: &Addon) -> String {
    let mut report = vec![];
    let mut say = |what: &str, result: io::Result<String>| match result {
        Ok(text) => report.push(format!("{what}: works\n{}", text.trim()).trim().to_owned()),
        Err(error) => report.push(format!("{what}: FAILED\n{error}")),
    };
    let about = &addon.about;
    if let Some(start) = &about.start {
        let command = whose.command(addon, start).await;
        say(
            "start",
            match command {
                Ok(command) => once(command, "", START).await,
                Err(error) => Err(error),
            },
        );
    }
    if let Some(after) = &about.after {
        let turn = json!({"from": "Robin", "text": "Do you like moss?", "reply": "I do.", "time": crate::now()});
        let command = whose.command(addon, after).await;
        say(
            "after",
            match command {
                Ok(command) => once(command, &format!("{turn}\n"), AFTER).await,
                Err(error) => Err(error),
            },
        );
    }
    if about.tools.is_some() {
        let opened = Server::open(whose, addon).await;
        say(
            "tools",
            opened.map(|server| {
                let tools = server.map(|server| server.tools).unwrap_or_default();
                let names: Vec<_> = tools.iter().filter_map(|tool| tool["name"].as_str()).collect();
                names.join(", ")
            }),
        );
    }
    if let Some(connector) = &about.connector {
        say("connector", watch(whose, addon, connector).await);
    }
    match addon.skills() {
        Ok(skills) if skills.is_empty() => {}
        skills => say(
            "skills",
            skills.map(|skills| {
                skills.into_iter().map(|skill| skill.id).collect::<Vec<_>>().join(", ")
            }),
        ),
    }
    if report.is_empty() {
        return "It doesn't do anything yet.".into();
    }
    report.join("\n\n")
}

/// Runs a connector for a few seconds and checks what it prints.
async fn watch(whose: &Whose, addon: &Addon, text: &str) -> io::Result<String> {
    let mut child = whose.command(addon, text).await?.spawn()?;
    let family = Family::of(&child);
    let _open = child.stdin.take();
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let ended = timeout(Duration::from_secs(6), child.wait()).await;
    drop(family);
    let (mut said, mut error) = (String::new(), String::new());
    let read =
        async { tokio::join!(stdout.read_to_string(&mut said), stderr.read_to_string(&mut error)) };
    let _ = timeout(Duration::from_secs(1), read).await;
    if let Ok(status) = ended {
        return Err(io::Error::other(format!("it stopped by itself ({})\n{error}", status?)));
    }
    let lines: Vec<_> = said.lines().filter(|line| !line.trim().is_empty()).collect();
    for line in &lines {
        serde_json::from_str::<Said>(line)
            .map_err(|error| io::Error::other(format!("not an event ({error}): {line}")))?;
    }
    Ok(format!(
        "it kept running, and sent {} events in 6 seconds\n{}",
        lines.len(),
        lines.join("\n")
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use chameleon_core::answers::Answer;

    const TOOLS: &str = r#"
while read -r line; do
    id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
    case "$line" in
        *initialize\"*) echo "{\"id\":$id,\"result\":{}}" ;;
        *tools/list*) echo "{\"id\":$id,\"result\":{\"tools\":[{\"name\":\"ring\"}]}}" ;;
        *tools/call*) echo "{\"id\":$id,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"ding\"}]}}" ;;
    esac
done"#;

    fn addon(folder: &std::path::Path, toml: &str) -> Addon {
        let folder = folder.join("bell");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("tools.sh"), TOOLS).unwrap();
        fs::write(folder.join("addon.toml"), format!("name = \"Bell\"\nabout = \"\"\n{toml}"))
            .unwrap();
        Addon::load(folder).unwrap()
    }

    #[tokio::test]
    async fn tries_every_part() {
        let folder = tempfile::tempdir().unwrap();
        let whose = Whose::nobody(&Home::at(folder.path().join("home")));
        let good = addon(
            folder.path(),
            r#"start = "echo $CHAMELEON_AGENT"
after = "grep moss > $CHAMELEON_DATA/seen"
tools = "bash tools.sh""#,
        );
        let report = try_out(&whose, &good).await;
        assert_eq!(report, "start: works\ntrying\n\nafter: works\n\ntools: works\nring");
        let server = Server::open(&whose, &good).await.unwrap().unwrap();
        assert_eq!(server.call("ring", &json!({})).await.unwrap()[0]["text"], "ding");
        assert!(server.is_open(&Answers::new(), "user"));

        let asks = "[[settings]]\nid = \"key\"\nname = \"key\"";
        let locked = addon(folder.path(), &format!("start = \"echo $SETTING_KEY\"\n{asks}"));
        assert!(try_out(&whose, &locked).await.contains("Bell needs its key"));
        let key = Answers::from([("key".into(), Answer::One("k".into()))]);
        let whole = whose.clone().with(key);
        assert_eq!(try_out(&whole, &locked).await, "start: works\nk");

        let bad = addon(folder.path(), "start = \"echo broken >&2; exit 1\"\ntools = \"true\"");
        let report = try_out(&whose, &bad).await;
        assert!(report.contains("start: FAILED\nbroken") && report.contains("tools: FAILED"));
    }

    #[tokio::test]
    async fn sets_up_with_what_is_not_saved_yet() {
        let folder = tempfile::tempdir().unwrap();
        let whose = Whose::nobody(&Home::at(folder.path().join("home")));
        let bell = addon(
            folder.path(),
            r#"setup = "echo '{\"says\": \"'$SIGN_IN'\"}'; echo no >&2; [ -n \"$SIGN_IN\" ]"
[[settings]]
id = "key"
name = "key""#,
        );
        let (tell, mut told) = mpsc::unbounded_channel();
        set_up(&whose, &bell, Reason::SignIn("key"), tell.clone()).await.unwrap();
        assert_eq!(told.recv().await.unwrap()["says"], "key");
        assert_eq!(set_up(&whose, &bell, Reason::Check, tell).await.unwrap_err().to_string(), "no");
    }

    #[tokio::test]
    async fn watches_a_connector() {
        let folder = tempfile::tempdir().unwrap();
        let whose = Whose::nobody(&Home::at(folder.path().join("home")));
        let event = r#"connector = "echo '{\"on\": \"bell.rang\"}'; sleep 60""#;
        let (good, bad) = (
            addon(&folder.path().join("a"), event),
            addon(folder.path(), "connector = \"exit 3\""),
        );
        let (good, bad) = tokio::join!(try_out(&whose, &good), try_out(&whose, &bad));
        assert!(good.contains("sent 1 events"), "{good}");
        assert!(bad.contains("stopped by itself"), "{bad}");
    }
}
