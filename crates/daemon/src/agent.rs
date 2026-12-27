//! One agent's life: their messages, their engine and their heartbeat.

use crate::addons::{self, Connectors, Server};
use crate::check::Checked;
use crate::container::Container;
use crate::door::Door;
use crate::drive::{self, Driving, Place};
use crate::edits::Edits;
use crate::reload::{self, Known};
use crate::review;
use crate::wire::{AgentStatus, Do, HeartbeatStatus, State, Update};
use crate::work::Workers;
use crate::{now, shell};
use chameleon_core::access::{Ask, Reach};
use chameleon_core::chats::Chats;
use chameleon_core::config::{Config, Words};
use chameleon_core::files::invalid;
use chameleon_core::heartbeat::{Beat, Every};
use chameleon_core::instructions;
use chameleon_core::missed::{Missed, Unseen};
use chameleon_core::profile::{Chat, EngineSettings, ExactModel, Home, Profile};
use chameleon_core::usage::Tokens;
use chameleon_core::userkeys::{self, UserKey};
use chameleon_core::wake::{Event, Lately, Moment, Taken, Woken};
use chameleon_engine::{Event as Heard, Image, Launch, Message, Session, ToolServer, Usage, Web};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// How long a question waits for the user. Shorter than the engines' limit for a tool.
const ASK_FOR: Duration = Duration::from_secs(600);
/// How long an engine gets to stop politely.
const STOP_FOR: Duration = Duration::from_secs(10);
/// How long a chat has to be quiet before it's reviewed.
const REVIEW_AFTER: Duration = Duration::from_secs(600);
/// How often one reply can start again for a message, so a busy channel can't keep them from
/// ever finishing.
const MOST_CUTS: usize = 3;
/// How long the user gets to answer in the window before a question goes anywhere else.
const ANSWER_HERE: Duration = Duration::from_secs(5);
/// How often one place is told that a reply failed. It also keeps two agents that can't reply from
/// waking each other for ever.
const EXCUSE_EVERY: Duration = Duration::from_secs(60 * 60);
const LOOK_AT_HEARTBEAT: Duration = Duration::from_secs(5);

pub enum Command {
    Say(Turn),
    Stop,
    Fresh,
    PickUp(String),
    Reload,
    /// Something happened, says an add-on, or nobody in particular.
    Event {
        addon: String,
        event: Event,
    },
    /// The user answered a question somewhere else, says an add-on.
    Answer {
        addon: String,
        ask: u64,
        allow: bool,
        /// Yes to the rest of its kind too.
        all: bool,
    },
    /// A question is over.
    Answered(u64, Option<bool>),
    /// News about a session in a project that they're steering.
    Session(Turn),
    /// Something a tool did, for the user and the transcript.
    Did(String),
    /// Background review changed something in the memory.
    Reviewed(String),
    /// Whether there was anything to read, and what it cost.
    ReviewEnded(io::Result<(bool, Usage)>),
    /// What something beside the chat cost.
    Used(Usage),
    Shutdown,
}

/// One message to the agent, and later its reply.
#[derive(Debug, Clone)]
pub struct Turn {
    pub id: Option<String>,
    pub text: String,
    pub files: Vec<PathBuf>,
    pub why: Why,
}

#[derive(Debug, Clone)]
pub enum Why {
    User,
    Heartbeat,
    Happened(Box<Woken>),
    /// Another helper. The text says which.
    Helper,
    /// A session in a project that they started from the window or on their own.
    Project,
}

impl Turn {
    /// Whether it can join the reply to another. The answer has to go to the same place.
    fn belongs_with(&self, other: &Turn) -> bool {
        match (&self.why, &other.why) {
            (Why::User, Why::User) | (Why::Project, Why::Project) => true,
            (Why::Happened(one), Why::Happened(other)) => other.is_from(&one.addon, &one.reply_to),
            _ => false,
        }
    }

    fn from(&self) -> String {
        match &self.why {
            Why::User => "you".into(),
            Why::Heartbeat => "heartbeat".into(),
            Why::Happened(woken) => woken.on().into(),
            Why::Helper => "helper".into(),
            Why::Project => "project".into(),
        }
    }

    fn is_heartbeat(&self) -> bool {
        matches!(self.why, Why::Heartbeat)
    }
}

/// What a command finds a key's address under, such as `$GOVEE_KEY_URL`.
pub fn address_of(key: &UserKey) -> String {
    format!("{}_URL", key.name)
}

/// The part of an agent that connections and tools can reach.
pub struct Agent {
    pub id: String,
    pub home: Home,
    commands: mpsc::UnboundedSender<Command>,
    /// The tools their engine last heard about.
    pub offered: watch::Sender<Vec<Value>>,
    /// Goes up when the engine should ask for them again.
    pub changed: watch::Sender<u64>,
    updates: broadcast::Sender<Update>,
    status: Mutex<AgentStatus>,
    asks: Mutex<Asks>,
    pub stops: watch::Sender<u64>,
    /// Held while changing files, because tools can be called at the same time.
    pub changing: tokio::sync::Mutex<()>,
    /// Held while a model checks whether something's risky.
    pub judging: tokio::sync::Mutex<()>,
    pub checked: Mutex<Checked>,
    /// Changes to the memory that weren't the agent's own.
    pub edits: Mutex<Edits>,
    container: Container,
    /// Opened when a command could first use a key.
    door: tokio::sync::OnceCell<Door>,
    /// The MCP servers of add-ons, by ID. Opened when they're first needed.
    pub servers: tokio::sync::Mutex<BTreeMap<String, Arc<Server>>>,
    pub workers: Arc<Workers>,
    pub driving: Mutex<Driving>,
    /// Where the reply they're on goes. None is the window.
    pub place: Mutex<Option<Place>>,
    /// For what goes on after a call to one of their tools.
    me: Weak<Agent>,
}

#[derive(Default)]
struct Asks {
    last: u64,
    waiting: BTreeMap<u64, Question>,
    /// What the user said yes to all of, until a new chat.
    all: BTreeSet<String>,
}

/// Who has a question.
enum Asker {
    Agent,
    /// A session they're steering, and where they started it.
    Session(Option<Place>),
}

struct Question {
    since: Instant,
    from: Asker,
    what: String,
    why: Option<String>,
    all: Option<String>,
    answer: oneshot::Sender<Answer>,
}

#[derive(Clone, Copy)]
pub struct Answer {
    pub allow: bool,
    /// For a session, which keeps track of what that covers itself.
    pub all: bool,
}

impl Question {
    fn update(&self, ask: u64) -> Update {
        let (what, why, all) = (self.what.clone(), self.why.clone(), self.all.clone());
        Update::Ask { ask, what, why, all }
    }
}

impl Agent {
    /// Starts an agent's task. `program` is Chameleon itself, which engines run for tools.
    pub fn start(home: Home, id: String, program: PathBuf, workers: Arc<Workers>) -> Arc<Agent> {
        let (commands, receiver) = mpsc::unbounded_channel();
        // A damaged count is reported when there's something to add to it.
        let tokens = home.open(&id).and_then(|profile| Tokens::load(&profile.folder, now()));
        let tokens = tokens.unwrap_or_default();
        let model = ExactModel::load(&home.run().join(&id));
        let context = Chats::load(&home.run().join(&id)).ok().and_then(|chats| chats.context());
        let status =
            AgentStatus { id: id.clone(), tokens, model, context, ..AgentStatus::default() };
        let agent = Arc::new_cyclic(|me| Agent {
            status: Mutex::new(status),
            id,
            home,
            commands,
            updates: broadcast::channel(4096).0,
            asks: Mutex::default(),
            stops: watch::channel(0).0,
            offered: watch::channel(vec![]).0,
            changed: watch::channel(0).0,
            changing: tokio::sync::Mutex::new(()),
            judging: tokio::sync::Mutex::new(()),
            checked: Mutex::default(),
            edits: Mutex::default(),
            container: Container::default(),
            door: Default::default(),
            servers: Default::default(),
            workers,
            driving: Mutex::default(),
            place: Mutex::default(),
            me: me.clone(),
        });
        match drive::lost(&agent) {
            Ok(lost) => lost.into_iter().for_each(|turn| agent.send(Command::Session(turn))),
            Err(error) => agent.note(format!("couldn't look for unfinished sessions: {error}")),
        }
        let life = Life {
            agent: agent.clone(),
            program,
            commands: receiver,
            live: None,
            queue: VecDeque::new(),
            current: None,
            looked: None,
            again: false,
            web_news: None,
            review: Review {
                due: true,
                now: false,
                running: false,
                quiet: Instant::now(),
                changes: vec![],
            },
            waiting: true,
            connectors: Connectors::default(),
            passed: BTreeMap::new(),
            excused: BTreeMap::new(),
        };
        tokio::spawn(life.run());
        agent
    }

    pub fn profile(&self) -> io::Result<Profile> {
        self.home.open(&self.id)
    }

    /// What to tell them about changes to their memory that weren't their own.
    fn edited(&self) -> io::Result<Option<String>> {
        let Some(memory) = self.profile()?.memory() else { return Ok(None) };
        self.edits.lock().unwrap().tell(&memory, &self.home.run().join(&self.id), &self.words())
    }

    /// The usual ones if the settings can't be read, which is reported elsewhere.
    pub fn words(&self) -> Words {
        Config::load(&self.home).unwrap_or_default().words
    }

    /// Something Chameleon says to them, in the user's words.
    pub fn tell(&self, text: &str) -> String {
        self.words().tell(text)
    }

    pub fn run_folder(&self) -> PathBuf {
        self.home.run().join(&self.id)
    }

    pub fn received(&self) -> PathBuf {
        self.run_folder().join("received")
    }

    pub fn me(&self) -> io::Result<Arc<Agent>> {
        self.me.upgrade().ok_or_else(|| io::Error::other("Chameleon is stopping"))
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub async fn finished(&self) {
        self.commands.closed().await;
    }

    pub fn status(&self) -> AgentStatus {
        let mut status = self.status.lock().unwrap().clone();
        let asks = self.asks.lock().unwrap();
        status.asks = asks.waiting.len();
        status.allowed = asks.all.iter().cloned().collect();
        drop(asks);
        status
    }

    /// Updates from now on, and any questions that are already waiting.
    pub fn follow(&self) -> (broadcast::Receiver<Update>, Vec<Update>) {
        // Locked throughout, so a new question lands in exactly one of the two.
        let asks = self.asks.lock().unwrap();
        let waiting = asks.waiting.iter();
        let waiting = waiting.map(|(ask, question)| question.update(*ask));
        (self.updates.subscribe(), waiting.collect())
    }

    pub fn hello(&self) -> io::Result<Update> {
        let state = self.status().state;
        Ok(Update::Hello {
            name: self.profile()?.settings.name,
            version: env!("CARGO_PKG_VERSION").into(),
            chatting: state != State::Asleep || self.carries_on()?,
            replying: state == State::Replying,
        })
    }

    /// Whether the next message carries on with a chat that isn't running now.
    fn carries_on(&self) -> io::Result<bool> {
        let chats = Chats::load(&self.home.run().join(&self.id))?;
        Ok(chats.current(&self.profile()?.settings).is_some())
    }

    pub fn take(&self, request: Do) {
        match request {
            Do::Say { id, text, files } => {
                self.send(Command::Say(Turn { id: Some(id), text, files, why: Why::User }));
            }
            Do::Answer { ask, allow: true, all: true } => {
                self.agree_to_all(ask);
            }
            Do::Answer { ask, allow, .. } => {
                self.answer(ask, allow);
            }
            Do::Interrupt => self.stop(),
            Do::Fresh => {
                self.stop();
                self.ask_again();
                self.send(Command::Fresh);
            }
            Do::PickUp { chat } => {
                self.stop();
                self.ask_again();
                self.send(Command::PickUp(chat));
            }
            Do::Reload => self.send(Command::Reload),
            Do::AskAgain => self.ask_again(),
        }
    }

    /// Asks the user a yes or no question. No answer means no.
    pub async fn ask(&self, what: String, why: Option<String>) -> io::Result<()> {
        self.question(what, why, None).await
    }

    /// For things that come up again and again. The user can say yes to `all` of them at once.
    pub async fn ask_each(&self, what: String, why: Option<String>, all: &str) -> io::Result<()> {
        self.question(what, why, Some(all.into())).await
    }

    /// Whether the user said yes to all of these, in this chat.
    pub fn is_allowed(&self, all: &str) -> bool {
        self.asks.lock().unwrap().all.contains(all)
    }

    pub fn ask_again(&self) {
        self.asks.lock().unwrap().all.clear();
    }

    async fn question(
        &self,
        what: String,
        why: Option<String>,
        all: Option<String>,
    ) -> io::Result<()> {
        if all.as_ref().is_some_and(|all| self.is_allowed(all)) {
            return Ok(());
        }
        let waiting = Agent::open_question(self, what, why, all, Asker::Agent);
        let refused = |why: &str| Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
        match tokio::time::timeout(ASK_FOR, waiting.answer()).await.ok().flatten() {
            Some(Answer { allow: true, .. }) => Ok(()),
            Some(_) => refused("the user said no"),
            None => refused("nobody was there to say yes"),
        }
    }

    /// Asks for a session, which waits as long as it takes. `all` is only what to call them.
    /// Returns the question's number too.
    pub fn ask_for_session(
        self: &Arc<Self>,
        what: String,
        all: Option<String>,
        place: Option<Place>,
    ) -> (u64, Waiting<Arc<Agent>>) {
        let waiting = Agent::open_question(self.clone(), what, None, all, Asker::Session(place));
        (waiting.ask, waiting)
    }

    fn open_question<A: Deref<Target = Agent>>(
        agent: A,
        what: String,
        why: Option<String>,
        all: Option<String>,
        from: Asker,
    ) -> Waiting<A> {
        let (sender, answer) = oneshot::channel();
        let mut asks = agent.asks.lock().unwrap();
        asks.last += 1;
        let ask = asks.last;
        let is_theirs = matches!(from, Asker::Agent);
        if is_theirs && all.as_ref().is_some_and(|all| asks.all.contains(all)) {
            // Said just now.
            let _ = sender.send(Answer { allow: true, all: false });
            drop(asks);
            return Waiting { agent, ask, answer, allowed: None };
        }
        let question = Question { since: Instant::now(), from, what, why, all, answer: sender };
        agent.update(question.update(ask));
        asks.waiting.insert(ask, question);
        drop(asks);
        Waiting { agent, ask, answer, allowed: None }
    }

    /// False if someone else answered first.
    pub fn answer(&self, ask: u64, allow: bool) -> bool {
        let question = self.asks.lock().unwrap().waiting.remove(&ask);
        question.is_some_and(|one| one.answer.send(Answer { allow, all: false }).is_ok())
    }

    /// Yes to this, and to everything of its kind. False if someone else answered first.
    fn agree_to_all(&self, ask: u64) -> bool {
        let mut asks = self.asks.lock().unwrap();
        let yes = Answer { allow: true, all: true };
        let Some(question) = asks.waiting.get(&ask) else { return false };
        let all = question.all.clone().filter(|_| matches!(question.from, Asker::Agent));
        let Some(all) = all else {
            let question = asks.waiting.remove(&ask);
            return question.is_some_and(|question| question.answer.send(yes).is_ok());
        };
        let same =
            |one: &Question| matches!(one.from, Asker::Agent) && one.all.as_ref() == Some(&all);
        for (_, question) in asks.waiting.extract_if(.., |_, one| same(one)) {
            let _ = question.answer.send(yes);
        }
        asks.all.insert(all);
        true
    }

    /// Stops the reply, says no to every question of theirs, and ends running commands. Sessions
    /// they started go on.
    pub fn stop(&self) {
        let mut asks = self.asks.lock().unwrap();
        for (_, question) in asks.waiting.extract_if(.., |_, one| matches!(one.from, Asker::Agent))
        {
            let _ = question.answer.send(Answer { allow: false, all: false });
        }
        drop(asks);
        self.stops.send_modify(|count| *count += 1);
        self.send(Command::Stop);
    }

    /// Runs a command wherever their access says it belongs, with the keys they can use. The ones
    /// it's handed are hidden in what it prints.
    pub async fn shell(&self, profile: &Profile, command: &str) -> io::Result<String> {
        let (home, id) = (self.home.clone(), self.id.clone());
        // On its own thread, because the system keyring blocks.
        let handed = move || userkeys::handed_over(&home, &id);
        let (handed, problems) =
            tokio::task::spawn_blocking(handed).await.map_err(io::Error::other)??;
        problems.into_iter().for_each(|problem| self.note(problem));
        let said = self.shell_with(profile, command, &handed).await?;
        let hidden =
            handed.iter().fold(said.into_bytes(), |said, (_, key)| userkeys::hide(said, key));
        Ok(String::from_utf8_lossy(&hidden).into_owned())
    }

    async fn shell_with(
        &self,
        profile: &Profile,
        command: &str,
        handed: &[(String, String)],
    ) -> io::Result<String> {
        let mut stops = self.stops.subscribe();
        let stopped = async {
            let _ = stops.changed().await;
            self.tell("the user stopped this")
        };
        let access = &profile.settings.access;
        if access.reach == Reach::Container {
            let received = self.received();
            return self.container.run(profile, &received, command, handed, stopped).await;
        }
        let folder = access.start().ok_or_else(|| invalid("there's no folder to run it in"))?;
        let mut shell = shell::command(command);
        shell.current_dir(folder).envs(handed.iter().cloned());
        for key in profile.keys()?.iter().filter(|key| !key.is_handed_over()) {
            let open = || Door::open(self.home.clone(), self.id.clone());
            let door = self.door.get_or_try_init(open).await?;
            shell.env(address_of(key), door.to(&key.name));
        }
        shell::run(shell, stopped).await
    }

    pub fn choose_next_heartbeat(&self, after: Every) -> io::Result<()> {
        let run = self.home.run().join(&self.id);
        let chosen = Some(now() + after.duration().as_secs());
        Beat { chosen, ..Beat::load(&run, now())? }.save(&run)
    }

    /// Takes in something that happened. A kind no rule mentions is probably a typo.
    pub fn happened(&self, event: Event) -> io::Result<()> {
        if !self.profile()?.settings.wake.iter().any(|rule| rule.covers(&event.on)) {
            let problem = format!("no wake rule mentions {}", event.on);
            return Err(invalid(problem));
        }
        self.send(Command::Event { addon: String::new(), event });
        Ok(())
    }

    /// None if it's fine again.
    pub fn addon_problem(&self, addon: &str, problem: Option<String>) {
        let mut status = self.status.lock().unwrap();
        let Some(problem) = problem else {
            status.addon_problems.remove(addon);
            return;
        };
        if status.addon_problems.get(addon) != Some(&problem) {
            self.warn(&problem);
            status.addon_problems.insert(addon.into(), problem);
        }
    }

    pub fn forget_problems(&self, of: impl Fn(&str) -> bool) {
        self.status.lock().unwrap().addon_problems.retain(|addon, _| !of(addon));
    }

    pub fn note(&self, text: String) {
        self.warn(&text);
        self.update(Update::Note { text });
    }

    pub fn update(&self, update: Update) {
        // Fails when nobody's watching, which is fine.
        let _ = self.updates.send(update);
    }

    fn warn(&self, text: &str) {
        eprintln!("warning: {}: {text}", self.id);
    }
}

/// Clears up a question however it ends, including if the engine goes away.
pub struct Waiting<A: Deref<Target = Agent>> {
    agent: A,
    ask: u64,
    answer: oneshot::Receiver<Answer>,
    allowed: Option<bool>,
}

impl<A: Deref<Target = Agent>> Waiting<A> {
    pub async fn answer(mut self) -> Option<Answer> {
        let answer = (&mut self.answer).await.ok();
        self.allowed = answer.map(|answer| answer.allow);
        answer
    }
}

impl<A: Deref<Target = Agent>> Drop for Waiting<A> {
    fn drop(&mut self) {
        self.agent.asks.lock().unwrap().waiting.remove(&self.ask);
        self.agent.update(Update::Answered { ask: self.ask, allowed: self.allowed });
        self.agent.send(Command::Answered(self.ask, self.allowed));
    }
}

struct Life {
    agent: Arc<Agent>,
    program: PathBuf,
    commands: mpsc::UnboundedReceiver<Command>,
    live: Option<Live>,
    queue: VecDeque<Turn>,
    current: Option<Current>,
    /// When the heartbeat was last looked at.
    looked: Option<Instant>,
    /// Whether the user asked for a reload since this chat last heard of its tools.
    again: bool,
    /// What to tell them about the web being turned on or off.
    web_news: Option<String>,
    review: Review,
    /// Whether anything might be waiting for its time to wake them.
    waiting: bool,
    connectors: Connectors,
    /// The questions an add-on has, and which one. Only that one can answer.
    passed: BTreeMap<u64, String>,
    /// Where it last said that a reply failed, and when.
    excused: BTreeMap<String, Instant>,
}

/// When background review is next.
struct Review {
    /// Whether there may be something to read.
    due: bool,
    /// Without waiting for quiet, because the chat has ended.
    now: bool,
    running: bool,
    /// Since when.
    quiet: Instant,
    /// What it changed since they last heard.
    changes: Vec<String>,
}

/// A running engine and its chat.
struct Live {
    session: Session,
    chat: Chat,
    name: String,
    user: String,
    /// The settings this engine started with, which can change while it runs.
    engine: EngineSettings,
    ready: bool,
    known: Known,
}

struct Current {
    turn: Turn,
    /// The IDs of messages that joined it.
    joined: Vec<String>,
    /// How often what they were writing was thrown away for one.
    cuts: usize,
    /// Whether the add-on it came from is showing that a reply is on its way.
    shown: bool,
    said: String,
    /// How much of that has gone to whoever it's for, in bytes.
    sent: usize,
    stopping: Option<Instant>,
    /// What stopped it, if that was the model's safeguards.
    refused: Option<String>,
    /// Whether whoever it's for knows that it's waiting for the user.
    said_waiting: bool,
    /// The latest count for this turn. An engine can send several, each replacing the last.
    usage: Usage,
}

impl Life {
    async fn run(mut self) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                command = self.commands.recv() => match command {
                    Some(Command::Say(turn)) => self.queue.push_back(turn),
                    Some(Command::Stop) => self.stop(),
                    Some(Command::Fresh) => {
                        self.fresh("a new chat was started").await;
                        self.go_to(None);
                    }
                    Some(Command::PickUp(chat)) => self.pick_up(chat).await,
                    Some(Command::Reload) => self.reload_all(),
                    Some(Command::Event { addon, event }) => {
                        if let Err(error) = self.happened(&addon, event) {
                            self.agent.note(format!("couldn't take in something that happened: {error}"));
                        }
                    }
                    Some(Command::Answer { addon, ask, allow, all }) => {
                        let all = allow && all;
                        let answer = || match all {
                            true => self.agent.agree_to_all(ask),
                            false => self.agent.answer(ask, allow),
                        };
                        if self.passed.get(&ask) == Some(&addon) && answer() {
                            let said = match allow {
                                true if all => "yes to all",
                                true => "yes",
                                false => "no",
                            };
                            let who = self.agent.tell("The user");
                            self.did(&format!("{who} said {said} through {addon}"));
                        }
                    }
                    Some(Command::Answered(ask, allowed)) => {
                        if let Some(addon) = self.passed.remove(&ask) {
                            self.connectors.asked(&addon, ask, allowed);
                        }
                    }
                    Some(Command::Session(turn)) => {
                        self.queue.push_back(turn);
                        drive::save(&self.agent);
                    }
                    Some(Command::Did(what)) => self.did(&what),
                    Some(Command::Reviewed(what)) => {
                        self.agent.update(Update::Note { text: format!("Background review {what}") });
                        self.review.changes.push(what);
                    }
                    Some(Command::ReviewEnded(result)) => self.review_ended(result),
                    Some(Command::Used(usage)) => self.count(usage),
                    Some(Command::Shutdown) | None => {
                        self.connectors.stop();
                        self.fresh("Chameleon is stopping").await;
                        return;
                    }
                },
                event = next(&mut self.live) => self.event(event),
                _ = tick.tick() => self.tick(),
            }
            self.start_next().await;
            self.join();
        }
    }

    fn did(&mut self, what: &str) {
        self.agent.update(Update::Note { text: what.into() });
        self.record("tool", what, &[]);
    }

    fn event(&mut self, event: Heard) {
        match event {
            Heard::Ready => {
                if let Some(live) = &mut self.live {
                    live.ready = true;
                }
                self.prompt("");
            }
            Heard::Model(name) => self.model(name),
            Heard::Text(text) => {
                if let Some(current) = &mut self.current {
                    current.said.push_str(&text);
                    // It went on after all.
                    current.refused = None;
                }
                self.agent.update(Update::Text { text });
            }
            Heard::Tool(name) => {
                self.end_part();
                self.agent.update(Update::Tool { name, on: String::new() });
            }
            Heard::Break => {
                self.end_part();
                self.agent.update(Update::Text { text: "\n\n".into() });
            }
            Heard::Notice(text) => self.agent.update(Update::Note { text }),
            Heard::Chat(id) => self.keep(&id),
            // The engine's own web tools. The rest go through Chameleon.
            Heard::Using { tool, on } => {
                self.record("tool", &format!("{tool}: {on}"), &[]);
                self.agent.update(Update::Tool { name: tool, on });
            }
            // Only in projects.
            Heard::Ask { .. } | Heard::Unask(_) => {}
            Heard::Usage(usage @ Usage { input, cached, output }) => {
                if let Some(current) = &mut self.current {
                    current.usage = usage;
                }
                self.agent.update(Update::Usage { input, cached, output });
            }
            Heard::Context(now) => {
                self.agent.status.lock().unwrap().context = Some(now);
                // While they're busy it changes all the time.
                if self.current.is_none() {
                    self.save_context();
                }
            }
            Heard::Refused(refused) if refused.to.is_some() => {
                let text = refused.to_string();
                self.record("problem", &text, &[]);
                self.agent.note(text);
            }
            Heard::Refused(refused) => {
                if let Some(current) = &mut self.current {
                    current.refused = Some(refused.to_string());
                }
            }
            Heard::Done => self.finish(None),
            Heard::Failed(reason) | Heard::Exited(reason) if self.is_looking() => {
                self.agent.note(format!(
                    "Couldn't pick up the earlier chat, so this is a new one: {reason}"
                ));
                self.end();
                self.go_to(None);
            }
            Heard::Failed(reason) => {
                self.finish(Some(reason));
                // An engine that failed before it was ready never will be.
                if self.live.as_ref().is_some_and(|live| !live.ready) {
                    self.end();
                }
            }
            Heard::Exited(reason) => {
                let problem = format!("the engine stopped: {reason}");
                self.agent.warn(&problem);
                match self.current {
                    Some(_) => self.finish(Some(problem)),
                    None => {
                        self.agent.update(Update::Note { text: problem.clone() });
                        self.agent.status.lock().unwrap().problem = Some(problem);
                    }
                }
                self.end();
            }
        }
    }

    /// What they've said so far is whole.
    fn end_part(&mut self) {
        let Some(mut current) = self.current.take() else { return };
        if let Why::Happened(woken) = &current.turn.why
            && current.stopping.is_none()
            && self.connectors.in_parts(&woken.addon)
        {
            self.pass_on(&mut current);
        }
        // Otherwise the words before and after run together in the transcript.
        if !current.said.is_empty() && !current.said.ends_with("\n\n") {
            current.said.push_str("\n\n");
        }
        self.current = Some(current);
    }

    /// Sends what hasn't been sent yet to whoever it's for.
    fn pass_on(&self, current: &mut Current) {
        let said = without_silent(&current.said[current.sent..]);
        current.sent = current.said.len();
        if let Why::Happened(woken) = &current.turn.why
            && let Some(to) = &woken.reply_to
            && !said.is_empty()
            && !self.connectors.reply(&woken.addon, &said, to)
        {
            let addon = &woken.addon;
            self.agent.note(format!("that reply wasn't sent: {addon} isn't running"));
        }
    }

    /// Whether the engine was given an earlier chat and hasn't found it yet.
    fn is_looking(&self) -> bool {
        self.live.as_ref().is_some_and(|live| !live.ready && live.chat.agent.resume.is_some())
    }

    /// Remembers the engine's ID for this chat.
    fn keep(&self, id: &str) {
        let Some(Live { chat, engine, .. }) = &self.live else { return };
        let Some(record) = chat.transcript.as_ref().filter(|_| chat.agent.keep) else { return };
        let Some(by) = engine.keeper() else { return };
        self.change_chats(|chats| chats.keep(record.name(), by, id));
    }

    /// Makes a chat the current one. None is a new one.
    fn go_to(&self, chat: Option<String>) {
        let mut context = None;
        self.change_chats(|chats| {
            chats.now = chat;
            context = chats.context();
        });
        self.agent.status.lock().unwrap().context = context;
    }

    fn save_context(&self) {
        let context = self.agent.status.lock().unwrap().context;
        self.change_chats(|chats| chats.set_context(context));
    }

    fn change_chats(&self, change: impl FnOnce(&mut Chats)) {
        let run = self.run_folder();
        let saved = Chats::load(&run).and_then(|before| {
            let mut chats = before.clone();
            change(&mut chats);
            if chats == before { Ok(()) } else { chats.save(&run) }
        });
        if let Err(error) = saved {
            self.agent.note(format!("couldn't save where this chat is: {error}"));
        }
    }

    async fn pick_up(&mut self, chat: String) {
        let there = self.agent.profile().and_then(|profile| {
            Ok(Chats::load(&self.run_folder())?.id(&chat, &profile.settings).is_some())
        });
        match there {
            Ok(true) => {
                self.fresh("another chat was picked up").await;
                self.go_to(Some(chat));
                self.agent.update(Update::PickedUp);
            }
            Ok(false) => self.agent.note("that chat can't be picked up".into()),
            Err(error) => self.agent.note(format!("couldn't pick up that chat: {error}")),
        }
    }

    /// Starts the next message if the agent is free, or the current one again if its engine
    /// couldn't take it.
    async fn start_next(&mut self) {
        loop {
            if self.current.is_some() && self.live.is_some() {
                return;
            }
            if self.current.is_none() {
                let Some(turn) = self.queue.pop_front() else { return };
                self.look_at_web().await;
                self.begin(turn);
            }
            if self.live.is_none() {
                match wake(self.agent.clone(), self.program.clone()).await {
                    Ok(live) => self.live = Some(live),
                    Err(error) => {
                        self.finish(Some(error.to_string()));
                        continue;
                    }
                }
            }
            let news = self.reload().await;
            self.prompt(&news);
        }
    }

    /// An engine's own tools are fixed when it starts. If the user changed them, this ends it, so
    /// it starts again in the same chat. A chat that isn't kept would be lost, so that one waits.
    async fn look_at_web(&mut self) {
        let Ok(profile) = self.agent.profile() else { return };
        let old = |live: &mut Live| {
            let agent = &live.chat.agent;
            agent.keep
                && live.ready
                && live.engine == profile.settings.engine
                && agent.web != profile.web()
        };
        if let Some(live) = self.live.take_if(old) {
            let news = web_news(&live.chat.agent.web, &profile.web());
            self.web_news = Some(self.agent.tell(&news));
            live.session.close().await;
        }
    }

    fn begin(&mut self, turn: Turn) {
        self.agent.update(Update::Started {
            id: turn.id.clone(),
            from: turn.from(),
            text: turn.text.clone(),
        });
        self.agent.status.lock().unwrap().state = State::Replying;
        self.show_replying(&turn, true);
        *self.agent.place.lock().unwrap() = Place::of(&turn.why);
        self.current = Some(Current {
            turn,
            joined: vec![],
            cuts: 0,
            shown: true,
            said: String::new(),
            sent: 0,
            stopping: None,
            refused: None,
            said_waiting: false,
            usage: Usage::default(),
        });
    }

    /// Lets the add-on it came from show that a reply is on its way.
    fn show_replying(&self, turn: &Turn, on: bool) {
        if let Why::Happened(woken) = &turn.why
            && let Some(to) = &woken.reply_to
        {
            self.connectors.replying(&woken.addon, on, to);
        }
    }

    /// Gets them any new tools and skills. Returns what to tell them about it.
    async fn reload(&mut self) -> String {
        let Some(live) = self.live.as_mut().filter(|live| live.ready) else {
            return String::new();
        };
        let now =
            self.agent.profile().and_then(|now| Ok((Known::now(&now, &self.agent.words())?, now)));
        let (now, profile) = match now {
            Ok(now) => now,
            Err(error) => {
                self.agent.note(format!("couldn't look for new tools and skills: {error}"));
                return String::new();
            }
        };
        if now == live.known && !std::mem::take(&mut self.again) {
            return String::new();
        }
        let again = live.session.asks_again();
        let news = reload::reload(&self.agent, &profile, &live.known, &now, again).await;
        live.known = now;
        news
    }

    fn reload_all(&mut self) {
        self.again = true;
        self.connectors.stop();
        if let Err(error) = self.look_at_addons() {
            self.problem(format!("the add-ons can't run: {error}"));
        }
        // On its own, because an add-on can take a while to start.
        let agent = self.agent.clone();
        tokio::spawn(async move {
            match reload::start_again(&agent).await {
                Ok(there) => agent.update(Update::Note { text: format!("Reloaded: {there}") }),
                Err(error) => agent.note(format!("couldn't reload: {error}")),
            }
        });
    }

    /// Adds what has just come in to the reply that's going, if it belongs there.
    fn join(&mut self) {
        loop {
            let (Some(live), Some(current)) = (&mut self.live, &mut self.current) else { return };
            if !live.ready || current.stopping.is_some() || !live.session.can_join() {
                return;
            }
            let belongs = |turn: &Turn| turn.belongs_with(&current.turn);
            let Some(turn) = self.queue.iter().position(belongs) else { return };
            let turn = self.queue.remove(turn).expect("it was just found");
            let cut = live.session.can_cut() && current.cuts < MOST_CUTS;
            let mut lost = String::new();
            if cut {
                current.cuts += 1;
                lost = current.said.split_off(current.sent);
            }
            current.joined.extend(turn.id.clone());
            current.turn.text.push_str(&format!("\n\n{}", turn.text));
            let name = live.name.clone();
            // The user has seen what was written so far. Anyone else never will.
            let unsent = cut && !matches!(turn.why, Why::User | Why::Project);
            if !unsent && !lost.trim().is_empty() {
                self.record(&name, lost.trim(), &[]);
            }
            self.agent.update(Update::Started {
                id: turn.id.clone(),
                from: turn.from(),
                text: turn.text.clone(),
            });
            let (mut message, names) = match self.message(&turn) {
                Ok(message) => message,
                Err(error) => {
                    self.agent.note(format!("couldn't give that file: {error}"));
                    continue;
                }
            };
            if unsent && let Some(note) = unsent_note(&lost) {
                message.text = format!("{note}\n\n{}", message.text);
            }
            if let Some(live) = &mut self.live {
                live.session.join(&message, cut);
            }
            self.record_turn(&turn, &names);
        }
    }

    /// A turn as the engine gets it, and the names of its files.
    fn message(&mut self, turn: &Turn) -> io::Result<(Message, Vec<String>)> {
        let mut message = Message { text: turn.text.clone(), images: vec![] };
        let mut names = vec![];
        if let Some(live) = &self.live {
            for file in &turn.files {
                let copy = live.chat.give(file)?;
                message.images.extend(Image::open(&copy)?);
                names.push(copy.file_name().unwrap_or_default().to_string_lossy().into_owned());
            }
        }
        for name in &names {
            message.text.push_str(&format!("\n\n[I gave you a file: {name}]"));
        }
        if turn.is_heartbeat() {
            message.text = format!("[heartbeat] {}", message.text);
        }
        if self.agent.profile().is_ok_and(|profile| profile.settings.tell_time) {
            message.text = format!("{}\n\n{}", message.text, instructions::sent_now());
        }
        Ok((message, names))
    }

    fn record_turn(&mut self, turn: &Turn, names: &[String]) {
        let from = match &turn.why {
            Why::User => self.live.as_ref().map(|live| live.user.clone()).unwrap_or_default(),
            Why::Heartbeat => "heartbeat".into(),
            // The text says what it was.
            Why::Happened(_) | Why::Helper | Why::Project => "event".into(),
        };
        self.record(&from, &turn.text, names);
    }

    /// What they missed, once. Not for a helper or anyone who hears of nothing.
    fn catch_up(&self) -> io::Result<Option<String>> {
        let unseen = Unseen::load(&self.run_folder())?;
        if unseen.is_empty() {
            return Ok(None);
        }
        Unseen::default().save(&self.run_folder())?;
        if self.agent.profile()?.settings.missed == Missed::Drop {
            return Ok(None);
        }
        let (text, count) = unseen.text();
        let things = if count == 1 { "1 thing".into() } else { format!("{count} things") };
        self.agent
            .update(Update::Note { text: format!("also shown {things} that came in earlier") });
        Ok(Some(text))
    }

    /// Sends the current message once the engine is ready for it. `news` comes first.
    fn prompt(&mut self, news: &str) {
        if self.current.is_none() || self.live.as_ref().is_none_or(|live| !live.ready) {
            return;
        }
        let missed = self.catch_up().unwrap_or_else(|error| {
            self.agent.note(format!("couldn't show what came in earlier: {error}"));
            None
        });
        let Some(turn) = self.current.as_ref().map(|current| current.turn.clone()) else { return };
        let (mut message, names) = match self.message(&turn) {
            Ok(message) => message,
            Err(error) => {
                return self.finish(Some(format!("couldn't give that file: {error}")));
            }
        };
        if let Some(news) = self.web_news.take() {
            message.text = format!("{news}\n\n{}", message.text);
        }
        let reviewed = std::mem::take(&mut self.review.changes);
        if !reviewed.is_empty() {
            let changes = reviewed.join("\n- ");
            message.text = format!(
                "[Background review changed your memory since you last spoke.]\n- {changes}\n\n{}",
                message.text
            );
        }
        match self.agent.edited() {
            Ok(Some(edits)) => message.text = format!("{edits}\n\n{}", message.text),
            Ok(None) => {}
            Err(error) => {
                self.agent.note(format!("couldn't look for edits to the memory: {error}"))
            }
        }
        if let Some(missed) = &missed {
            message.text = format!("{missed}\n{}", message.text);
        }
        message.text.insert_str(0, news);
        if let Some(live) = &mut self.live {
            live.session.prompt(&message);
        }
        let run = self.agent.home.run().join(&self.agent.id);
        if let Err(error) = self.agent.profile().and_then(|now| review::follow(&now, &run)) {
            self.agent.note(format!("Background review didn't work: {error}"));
        }
        if let Some(missed) = missed {
            self.record("event", &missed, &[]);
        }
        self.record_turn(&turn, &names);
    }

    fn finish(&mut self, problem: Option<String>) {
        let Some(mut current) = self.current.take() else { return };
        (self.review.due, self.review.quiet) = (true, Instant::now());
        let problem = match current.stopping {
            Some(_) => Some("stopped".to_owned()),
            None => problem.or(current.refused.clone()),
        };
        let name = self.live.as_ref().map(|live| live.name.clone()).unwrap_or_default();
        if !current.said.trim().is_empty() {
            self.record(&name, current.said.trim(), &[]);
        }
        if let Some(problem) = &problem {
            self.record("problem", problem, &[]);
        }
        self.count(current.usage);
        self.save_context();
        self.show_replying(&current.turn, false);
        let was_asked = current.stopping.is_some();
        if current.turn.is_heartbeat() {
            self.beat_ended(problem.clone());
        }
        if problem.is_none() {
            self.pass_on(&mut current);
            self.replied(&current.turn, current.said.trim());
        }
        self.excuse(&current, problem.is_some());
        let mut status = self.agent.status.lock().unwrap();
        status.state = if self.live.is_some() { State::Ready } else { State::Asleep };
        if !was_asked {
            status.problem = problem.clone();
        }
        drop(status);
        for id in current.joined {
            self.agent.update(Update::Finished { id: Some(id), problem: None });
        }
        self.agent.update(Update::Finished { id: current.turn.id, problem });
    }

    /// Tells whoever was waiting that a reply failed. Not the details, which can be private.
    fn excuse(&mut self, current: &Current, failed: bool) {
        let Why::Happened(woken) = &current.turn.why else { return };
        let Some(to) = &woken.reply_to else { return };
        let place = format!("{} {to}", woken.addon);
        if !failed {
            self.excused.remove(&place);
            return;
        }
        if self.excused.get(&place).is_some_and(|last| last.elapsed() < EXCUSE_EVERY) {
            return;
        }
        let note = match (current.stopping, &current.refused) {
            (Some(_), _) => "This reply was stopped.",
            (_, Some(_)) => "The model's safeguards stopped this reply.",
            _ => "Something went wrong, so this reply didn't finish.",
        };
        if self.connectors.note(&woken.addon, note, to) {
            self.excused.insert(place, Instant::now());
        }
    }

    /// Takes questions to where the user might be, if they aren't at the window.
    fn pass_questions(&mut self) {
        let theirs = self.current.as_ref().and_then(|current| Place::of(&current.turn.why));
        let who = self.agent.profile().map(|profile| profile.settings.name).unwrap_or_default();
        let asks = self.agent.asks.lock().unwrap();
        for (ask, Question { since, from, what, why, all, .. }) in &asks.waiting {
            if since.elapsed() < ANSWER_HERE || self.passed.contains_key(ask) {
                continue;
            }
            let (place, first) = match (from, &mut self.current) {
                // Only a reply keeps anyone else waiting.
                (Asker::Session(place), _) => (place, false),
                (Asker::Agent, Some(current)) if theirs.is_some() => {
                    (&theirs, !std::mem::replace(&mut current.said_waiting, true))
                }
                _ => continue,
            };
            let Some(Place { addon, to }) = place else { continue };
            let note = first.then(|| self.agent.tell("Waiting for my user to say yes or no."));
            let all = all.as_ref().map(|all| match from {
                Asker::Session(_) => all.clone(),
                Asker::Agent => format!("{all} in this chat"),
            });
            let question = json!({"ask": ask, "who": who, "what": what, "why": why, "all": all});
            if self.connectors.ask(addon, question, note.as_deref(), to) {
                self.passed.insert(*ask, addon.clone());
            }
        }
    }

    /// Gives a finished reply to the add-ons that want it.
    fn replied(&self, turn: &Turn, said: &str) {
        let from = match &turn.why {
            Why::User => self.live.as_ref().map(|live| live.user.clone()).unwrap_or_default(),
            _ => turn.from(),
        };
        let turn = json!({"from": from, "text": turn.text, "reply": said, "time": now()});
        let agent = self.agent.clone();
        tokio::spawn(async move {
            let Ok(profile) = agent.profile() else { return };
            for problem in addons::after(&agent.home, &profile, &turn).await {
                agent.note(problem);
            }
        });
    }

    fn model(&self, name: String) {
        let Some(live) = &self.live else { return };
        let model = Some(ExactModel { engine: live.engine.clone(), name });
        let mut status = self.agent.status.lock().unwrap();
        if status.model == model {
            return;
        }
        status.model = model.clone();
        drop(status);
        let run = self.agent.home.run().join(&self.agent.id);
        if let Some(Err(error)) = model.map(|model| model.save(&run)) {
            self.agent.warn(&format!("couldn't save which model this is: {error}"));
        }
    }

    /// Adds a turn to their lifetime total.
    fn count(&self, usage: Usage) {
        if usage == Usage::default() {
            return;
        }
        let counted = self.agent.profile().and_then(|profile| {
            let mut tokens = Tokens::load(&profile.folder, now())?;
            tokens.add(usage.input, usage.cached, usage.output);
            tokens.save(&profile.folder)?;
            Ok(tokens)
        });
        match counted {
            Ok(tokens) => self.agent.status.lock().unwrap().tokens = tokens,
            Err(error) => self.agent.warn(&format!("couldn't count these tokens: {error}")),
        }
    }

    fn stop(&mut self) {
        let Some(current) = &mut self.current else { return };
        if current.stopping.is_none() {
            current.stopping = Some(Instant::now());
            match &mut self.live {
                Some(live) if live.ready => live.session.stop(),
                // Nothing was sent yet.
                _ => {
                    self.end();
                    self.finish(None);
                }
            }
        }
    }

    /// Ends the engine once it's finished with the chat.
    async fn fresh(&mut self, why: &str) {
        self.finish(Some(why.into()));
        (self.review.due, self.review.now) = (true, true);
        if let Some(live) = self.live.take() {
            live.session.close().await;
        }
        // The next chat gets new ones, so a changed add-on counts.
        self.agent.servers.lock().await.clear();
        self.agent.status.lock().unwrap().state = State::Asleep;
    }

    /// Ends the engine without waiting for it.
    fn end(&mut self) {
        self.live = None;
        self.agent.status.lock().unwrap().state = State::Asleep;
    }

    fn tick(&mut self) {
        let (any, asking) = {
            let asks = self.agent.asks.lock().unwrap();
            let theirs = |one: &Question| matches!(one.from, Asker::Agent);
            (!asks.waiting.is_empty(), asks.waiting.values().any(theirs))
        };
        // While a question of theirs waits for the user, nothing's on its way.
        if let Some(current) = self.current.as_mut().filter(|current| current.shown == asking) {
            current.shown = !asking;
            let turn = current.turn.clone();
            self.show_replying(&turn, !asking);
        }
        if any {
            self.pass_questions();
        }
        let stopping = self.current.as_ref().and_then(|current| current.stopping);
        if stopping.is_some_and(|since| since.elapsed() > STOP_FOR) {
            self.agent.note("the engine wouldn't stop, so it was closed".into());
            // First, while the transcript is still open.
            self.finish(None);
            self.end();
        }
        if let Err(error) = self.wake_for() {
            self.problem(format!("can't check the wake rules: {error}"));
        }
        if self.looked.is_none_or(|looked| looked.elapsed() >= LOOK_AT_HEARTBEAT) {
            self.looked = Some(Instant::now());
            if let Err(error) = self.look_at_addons() {
                self.problem(format!("the add-ons can't run: {error}"));
            }
            self.look_at_review();
            if let Err(error) = self.look_at_heartbeat() {
                self.problem(format!("the heartbeat can't run: {error}"));
            }
        }
    }

    fn look_at_review(&mut self) {
        let Review { due, now, running, quiet, .. } = self.review;
        let busy = running || self.current.is_some() || !self.queue.is_empty();
        if !due || busy || (!now && quiet.elapsed() < REVIEW_AFTER) {
            return;
        }
        if !self.agent.profile().is_ok_and(|profile| profile.is_reviewed()) {
            return;
        }
        (self.review.due, self.review.running) = (false, true);
        let (agent, program) = (self.agent.clone(), self.program.clone());
        tokio::spawn(async move {
            let result = review::run(&agent, &program).await;
            agent.send(Command::ReviewEnded(result));
        });
    }

    fn review_ended(&mut self, result: io::Result<(bool, Usage)>) {
        self.review.running = false;
        // The rest straight away too.
        self.review.now &= matches!(result, Ok((true, _)));
        match result {
            Ok((read, usage)) => {
                // There can be more.
                self.review.due |= read;
                self.count(usage);
            }
            // It's tried again after they've next talked.
            Err(error) => self.agent.note(format!("Background review didn't work: {error}")),
        }
    }

    /// Shows a problem that's found again and again. Once is enough.
    fn problem(&self, problem: String) {
        let mut status = self.agent.status.lock().unwrap();
        if status.problem.as_ref() != Some(&problem) {
            self.agent.warn(&problem);
            status.problem = Some(problem);
        }
    }

    fn look_at_addons(&mut self) -> io::Result<()> {
        let profile = self.agent.profile()?;
        self.connectors.look(&self.agent, &profile, &profile.addons()?);
        Ok(())
    }

    fn happened(&mut self, addon: &str, event: Event) -> io::Result<()> {
        let profile = self.agent.profile()?;
        let mut lately = Lately::load(&self.run_folder())?;
        let taken = lately.add(&profile.settings.wake, addon, &event, now());
        if taken != Taken::Repeat {
            lately.save(&self.run_folder())?;
        }
        match taken {
            Taken::Held => self.waiting = true,
            Taken::Missed => self.missed(&profile, &[event])?,
            Taken::Repeat => {}
        }
        Ok(())
    }

    /// Keeps what didn't wake them for when they're up, if the user wants that.
    fn missed(&self, profile: &Profile, events: &[Event]) -> io::Result<()> {
        if profile.settings.missed == Missed::Drop || events.is_empty() {
            return Ok(());
        }
        let mut unseen = Unseen::load(&self.run_folder())?;
        for event in events {
            unseen.add(&profile.folder.join("missed"), event)?;
        }
        unseen.save(&self.run_folder())
    }

    /// Queues whatever it's time for. While they're busy, that's only more from where they're
    /// answering, if it can join. The rest arrives together afterwards.
    fn wake_for(&mut self) -> io::Result<()> {
        let within = match &self.current {
            Some(Current { turn: Turn { why: Why::Happened(woken), .. }, .. })
                if self.live.as_ref().is_some_and(|live| live.session.can_join()) =>
            {
                Some(woken.clone())
            }
            Some(_) => return Ok(()),
            None => None,
        };
        if !self.waiting || (within.is_none() && !self.queue.is_empty()) {
            return Ok(());
        }
        let profile = self.agent.profile()?;
        let mut lately = Lately::load(&self.run_folder())?;
        let orphans = lately.orphans(&profile.settings.wake);
        let (rules, now) = (&profile.settings.wake, Moment::now());
        let ready = match &within {
            Some(woken) => lately.ready_in(rules, now, woken),
            None => lately.ready(rules, now),
        };
        self.waiting = lately.is_waiting();
        if ready.is_empty() && orphans.is_empty() {
            return Ok(());
        }
        self.missed(&profile, &orphans)?;
        // Saved first, so a crash can't repeat them.
        lately.save(&self.run_folder())?;
        for woken in ready {
            let files = woken.events.iter().flat_map(|event| event.files.clone()).collect();
            let turn =
                Turn { id: None, text: woken.text(), files, why: Why::Happened(Box::new(woken)) };
            self.queue.push_back(turn);
        }
        Ok(())
    }

    fn run_folder(&self) -> PathBuf {
        self.agent.home.run().join(&self.agent.id)
    }

    /// Reads the profile every time, so a change to the heartbeat works straight away.
    fn look_at_heartbeat(&mut self) -> io::Result<()> {
        let profile = self.agent.profile()?;
        let Some(heartbeat) = profile.settings.heartbeat else {
            self.agent.status.lock().unwrap().heartbeat = None;
            return Ok(());
        };
        let run = self.agent.home.run().join(&self.agent.id);
        let mut beat = Beat::load(&run, now())?;
        let busy = self.queue.iter().any(Turn::is_heartbeat)
            || self.current.as_ref().is_some_and(|current| current.turn.is_heartbeat());
        if beat.is_due(heartbeat.every, now()) && !busy {
            // Saved first, so a crash can't make it fire over and over.
            beat = Beat { last: now(), chosen: None, problem: Some("it didn't finish".into()) };
            beat.save(&run)?;
            self.queue.push_back(Turn {
                id: None,
                text: heartbeat.message,
                files: vec![],
                why: Why::Heartbeat,
            });
        }
        self.agent.status.lock().unwrap().heartbeat = Some(HeartbeatStatus {
            every: heartbeat.every.into(),
            next: beat.next(heartbeat.every),
            last: beat.problem.is_some().then_some(beat.last),
            problem: beat.problem.filter(|problem| !problem.is_empty() && !busy),
        });
        Ok(())
    }

    fn beat_ended(&self, problem: Option<String>) {
        if let Some(problem) = &problem {
            self.agent.warn(&format!("a heartbeat failed: {problem}"));
        }
        let run = self.agent.home.run().join(&self.agent.id);
        let saved = Beat::load(&run, now()).and_then(|beat| {
            Beat { problem: Some(problem.unwrap_or_default()), ..beat }.save(&run)
        });
        if let Err(error) = saved {
            self.agent.warn(&format!("couldn't save the heartbeat: {error}"));
        }
    }

    fn record(&mut self, from: &str, text: &str, files: &[String]) {
        if let Some(Live { chat: Chat { transcript: Some(transcript), .. }, .. }) = &mut self.live
            && let Err(error) = transcript.add(from, text, files)
        {
            let text = format!("this wasn't saved to the transcript: {error}");
            self.agent.warn(&text);
            self.agent.update(Update::Note { text });
        }
    }
}

/// Starts the engine with the current chat, or a new one.
async fn wake(agent: Arc<Agent>, program: PathBuf) -> io::Result<Live> {
    let profile = agent.profile()?;
    let tools = ToolServer {
        program,
        args: vec!["tools".into(), agent.home.path().display().to_string(), agent.id.clone()],
        check: profile.settings.access.ask == Ask::Risky,
    };
    *agent.checked.lock().unwrap() = Checked::default();
    let known = Known::now(&profile, &agent.words())?;
    let told = addons::told(&agent.home, &profile, |_| true).await?;
    // On its own thread, because the system keyring blocks.
    let prepare = move || {
        let chat = profile.open_chat(&agent.home, tools, &told)?;
        let (mut launch, protocol) = chat.engine.prepare(&chat.agent)?;
        find_pi(&agent.home, &mut launch)?;
        Ok::<_, io::Error>((profile, chat, launch, protocol))
    };
    let prepared = tokio::task::spawn_blocking(prepare).await.map_err(io::Error::other)?;
    let (profile, chat, launch, protocol) = prepared?;
    let session = crate::start_engine(launch, protocol).await?;
    let user = chat.user.clone().unwrap_or_else(|| "you".into());
    let (name, engine) = (profile.settings.name, profile.settings.engine);
    Ok(Live { session, chat, name, user, engine, ready: false, known })
}

fn web_news(before: &[Web], now: &[Web]) -> String {
    let only = |these: &[Web], those: &[Web]| {
        let words = these.iter().filter(|web| !those.contains(web)).map(|web| match web {
            Web::Search => "search the web",
            Web::Open => "open web pages",
        });
        words.collect::<Vec<_>>().join(" or ")
    };
    let mut news = "[Your user changed your tools.".to_owned();
    for (what, start) in [(only(now, before), "can now"), (only(before, now), "can't any more")] {
        if !what.is_empty() {
            news.push_str(&format!(" You {start}: {what}."));
        }
    }
    news.push(']');
    news
}

/// Tells them that what they were writing is gone. It says which, so they can't take it for a
/// reply that was sent.
fn unsent_note(lost: &str) -> Option<String> {
    let lost = lost.trim();
    if "[silent]".starts_with(lost) {
        return None;
    }
    let start: String = lost.replace('\n', " ").chars().take(80).collect();
    Some(format!(
        "[This came in while you were writing the reply that starts \"{start}\". That one wasn't \
         sent, so put what still matters from it in your next reply. Your earlier replies aren't \
         affected.]"
    ))
}

/// Leaves out every `[silent]` that's a line of its own or the end of what they said. In the middle
/// of a line, they're talking about it.
fn without_silent(said: &str) -> String {
    let mut kept: Vec<&str> = vec![];
    let mut skipping = false;
    for line in said.trim().lines() {
        // The empty lines after it go too.
        skipping = before_silent(line) == Some("") || (skipping && line.trim().is_empty());
        if !skipping {
            kept.push(line);
        }
    }
    let kept = kept.join("\n");
    before_silent(&kept).unwrap_or(&kept).trim_end().to_owned()
}

/// What comes before a `[silent]` at the end, even one that isn't closed right.
fn before_silent(text: &str) -> Option<&str> {
    let (before, word) = text.trim().rsplit_once("[s").or(text.trim().rsplit_once("[S"))?;
    let word = word.trim_end_matches([']', '[', '.']);
    word.eq_ignore_ascii_case("ilent").then(|| before.trim_end())
}

async fn next(live: &mut Option<Live>) -> Heard {
    match live {
        Some(live) => live.session.next().await,
        None => std::future::pending().await,
    }
}

/// Prefers the pi in Chameleon's own folder.
pub fn find_pi(home: &Home, launch: &mut Launch) -> io::Result<()> {
    if launch.program == "pi" {
        match own_pi(home) {
            Some(own) => launch.program = own.display().to_string(),
            None if chameleon_engine::is_installed("pi") => {}
            None => return Err(invalid("this needs pi. Install it with: chameleon install pi")),
        }
    }
    Ok(())
}

pub fn own_pi(home: &Home) -> Option<PathBuf> {
    let name = if cfg!(windows) { "pi.exe" } else { "pi" };
    Some(home.path().join("engines/pi").join(name)).filter(|own| own.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_the_web_changed() {
        let news = web_news(&[Web::Open], &[Web::Search]);
        assert_eq!(
            news,
            "[Your user changed your tools. You can now: search the web. You can't any more: open web pages.]"
        );
    }

    #[test]
    fn silent_is_never_sent() {
        for nothing in ["[silent]", " [Silent]\n", "[silent]\n\n[silent]", "[silent[", ""] {
            assert_eq!(without_silent(nothing), "", "{nothing}");
        }
        assert_eq!(without_silent("yes, my love?\n\n[silent]"), "yes, my love?");
        assert_eq!(without_silent("on my way 🧡 [silent["), "on my way 🧡");
        assert_eq!(without_silent("one\n\n[silent]\n\ntwo\n\n\nthree"), "one\n\ntwo\n\n\nthree");
        for about_it in ["I put [silent] in there", "it's `[silent]`", "so [silently] done"] {
            assert_eq!(without_silent(about_it), about_it);
        }
    }

    #[test]
    fn says_which_reply_wasnt_sent_and_only_if_there_was_one() {
        assert_eq!(unsent_note("\n"), None);
        assert_eq!(unsent_note("[sil"), None);
        assert!(unsent_note("Here's\nthe recap").unwrap().contains("\"Here's the recap\""));
    }
}
