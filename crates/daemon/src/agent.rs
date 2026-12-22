//! One agent's life: their messages, their engine and their heartbeat.

use crate::addons::{self, Connectors, Server};
use crate::check::Checked;
use crate::container::Container;
use crate::edits::Edits;
use crate::review;
use crate::wire::{AgentStatus, Do, HeartbeatStatus, State, Update};
use crate::{now, shell};
use chameleon_core::access::{Ask, Reach};
use chameleon_core::files::invalid;
use chameleon_core::heartbeat::{Beat, Every};
use chameleon_core::instructions;
use chameleon_core::missed::{Missed, Unseen};
use chameleon_core::profile::{Chat, EngineSettings, ExactModel, Home, Profile};
use chameleon_core::usage::Tokens;
use chameleon_core::wake::{Event, Lately, Moment, Taken, Woken};
use chameleon_engine::{Event as Heard, Image, Launch, Message, Session, ToolServer, Usage};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// How long a question waits for the user. Shorter than the engines' limit for a tool.
const ASK_FOR: Duration = Duration::from_secs(600);
/// How long an engine gets to stop politely.
const STOP_FOR: Duration = Duration::from_secs(10);
/// How long a chat has to be quiet before it's reviewed.
const REVIEW_AFTER: Duration = Duration::from_secs(600);
const LOOK_AT_HEARTBEAT: Duration = Duration::from_secs(5);

pub enum Command {
    Say(Turn),
    Stop,
    Fresh,
    /// Something happened, says an add-on, or nobody in particular.
    Event {
        addon: String,
        event: Event,
    },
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
}

impl Turn {
    fn is_heartbeat(&self) -> bool {
        matches!(self.why, Why::Heartbeat)
    }
}

/// The part of an agent that connections and tools can reach.
pub struct Agent {
    pub id: String,
    pub home: Home,
    commands: mpsc::UnboundedSender<Command>,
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
    /// The MCP servers of add-ons, by ID. Opened when they're first needed.
    pub servers: tokio::sync::Mutex<BTreeMap<String, Arc<Server>>>,
}

#[derive(Default)]
struct Asks {
    last: u64,
    waiting: BTreeMap<u64, (String, Option<String>, oneshot::Sender<bool>)>,
}

impl Agent {
    /// Starts an agent's task. `program` is Chameleon itself, which engines run for tools.
    pub fn start(home: Home, id: String, program: PathBuf) -> Arc<Agent> {
        let (commands, receiver) = mpsc::unbounded_channel();
        // A damaged count is reported when there's something to add to it.
        let tokens = home.open(&id).and_then(|profile| Tokens::load(&profile.folder, now()));
        let tokens = tokens.unwrap_or_default();
        let model = ExactModel::load(&home.run().join(&id));
        let status = AgentStatus { id: id.clone(), tokens, model, ..AgentStatus::default() };
        let agent = Arc::new(Agent {
            status: Mutex::new(status),
            id,
            home,
            commands,
            updates: broadcast::channel(4096).0,
            asks: Mutex::default(),
            stops: watch::channel(0).0,
            changing: tokio::sync::Mutex::new(()),
            judging: tokio::sync::Mutex::new(()),
            checked: Mutex::default(),
            edits: Mutex::default(),
            container: Container::default(),
            servers: Default::default(),
        });
        let life = Life {
            agent: agent.clone(),
            program,
            commands: receiver,
            live: None,
            queue: VecDeque::new(),
            current: None,
            looked: None,
            review: Review {
                due: true,
                now: false,
                running: false,
                quiet: Instant::now(),
                changes: vec![],
            },
            waiting: true,
            connectors: Connectors::default(),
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
        self.edits.lock().unwrap().tell(&memory, &self.home.run().join(&self.id))
    }

    pub fn received(&self) -> PathBuf {
        self.home.run().join(&self.id).join("received")
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub async fn finished(&self) {
        self.commands.closed().await;
    }

    pub fn status(&self) -> AgentStatus {
        let mut status = self.status.lock().unwrap().clone();
        status.asks = self.asks.lock().unwrap().waiting.len();
        status
    }

    /// Updates from now on, and any questions that are already waiting.
    pub fn follow(&self) -> (broadcast::Receiver<Update>, Vec<Update>) {
        // Locked throughout, so a new question lands in exactly one of the two.
        let asks = self.asks.lock().unwrap();
        let waiting = asks.waiting.iter();
        let waiting = waiting.map(|(ask, (what, why, _))| Update::Ask {
            ask: *ask,
            what: what.clone(),
            why: why.clone(),
        });
        (self.updates.subscribe(), waiting.collect())
    }

    pub fn hello(&self) -> io::Result<Update> {
        let state = self.status().state;
        Ok(Update::Hello {
            name: self.profile()?.settings.name,
            version: env!("CARGO_PKG_VERSION").into(),
            chatting: state != State::Asleep,
            replying: state == State::Replying,
        })
    }

    pub fn take(&self, request: Do) {
        match request {
            Do::Say { id, text, files } => {
                self.send(Command::Say(Turn { id: Some(id), text, files, why: Why::User }));
            }
            Do::Answer { ask, allow } => self.answer(ask, allow),
            Do::Interrupt => self.stop(),
            Do::Fresh => {
                self.stop();
                self.send(Command::Fresh);
            }
        }
    }

    /// Asks the user a yes or no question. No answer means no.
    pub async fn ask(&self, what: String, why: Option<String>) -> io::Result<()> {
        let (sender, answer) = oneshot::channel();
        let mut waiting = {
            let mut asks = self.asks.lock().unwrap();
            asks.last += 1;
            let ask = asks.last;
            asks.waiting.insert(ask, (what.clone(), why.clone(), sender));
            self.update(Update::Ask { ask, what, why });
            Waiting { agent: self, ask, allowed: None }
        };
        waiting.allowed = tokio::time::timeout(ASK_FOR, answer).await.ok().and_then(Result::ok);
        let refused = |why: &str| Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
        match waiting.allowed {
            Some(true) => Ok(()),
            Some(false) => refused("the user said no"),
            None => refused("nobody was there to say yes"),
        }
    }

    pub fn answer(&self, ask: u64, allow: bool) {
        // Gone if someone else answered first.
        if let Some((.., answer)) = self.asks.lock().unwrap().waiting.remove(&ask) {
            let _ = answer.send(allow);
        }
    }

    /// Stops the reply, says no to every question, and ends running commands.
    pub fn stop(&self) {
        let waiting = std::mem::take(&mut self.asks.lock().unwrap().waiting);
        for (.., answer) in waiting.into_values() {
            let _ = answer.send(false);
        }
        self.stops.send_modify(|count| *count += 1);
        self.send(Command::Stop);
    }

    /// Runs a command wherever their access says it belongs.
    pub async fn shell(&self, profile: &Profile, command: &str) -> io::Result<String> {
        let mut stops = self.stops.subscribe();
        let access = &profile.settings.access;
        if access.reach == Reach::Container {
            let received = self.received();
            return self.container.run(profile, &received, command, stops.changed()).await;
        }
        let folder = access.start().ok_or_else(|| invalid("there's no folder to run it in"))?;
        let mut shell = shell::command(command);
        shell.current_dir(folder);
        shell::run(shell, stops.changed()).await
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
        self.warn(&problem);
        status.addon_problems.insert(addon.into(), problem);
    }

    pub fn note(&self, text: String) {
        self.warn(&text);
        self.update(Update::Note { text });
    }

    fn update(&self, update: Update) {
        // Fails when nobody's watching, which is fine.
        let _ = self.updates.send(update);
    }

    fn warn(&self, text: &str) {
        eprintln!("warning: {}: {text}", self.id);
    }
}

/// Clears up a question however it ends, including if the engine goes away.
struct Waiting<'a> {
    agent: &'a Agent,
    ask: u64,
    allowed: Option<bool>,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.agent.asks.lock().unwrap().waiting.remove(&self.ask);
        self.agent.update(Update::Answered { ask: self.ask, allowed: self.allowed });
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
    review: Review,
    /// Whether anything might be waiting for its time to wake them.
    waiting: bool,
    connectors: Connectors,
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
}

struct Current {
    turn: Turn,
    said: String,
    stopping: Option<Instant>,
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
                    Some(Command::Fresh) => self.fresh("a new chat was started").await,
                    Some(Command::Event { addon, event }) => {
                        if let Err(error) = self.happened(&addon, event) {
                            self.agent.note(format!("couldn't take in something that happened: {error}"));
                        }
                    }
                    Some(Command::Did(what)) => {
                        self.agent.update(Update::Note { text: what.clone() });
                        self.record("tool", &what, &[]);
                    }
                    Some(Command::Reviewed(what)) => {
                        self.agent.update(Update::Note { text: format!("Background review {what}") });
                        self.review.changes.push(what);
                    }
                    Some(Command::ReviewEnded(result)) => self.review_ended(result),
                    Some(Command::Used(usage)) => self.count(usage),
                    Some(Command::Shutdown) | None => {
                        self.fresh("Chameleon is stopping").await;
                        return;
                    }
                },
                event = next(&mut self.live) => self.event(event),
                _ = tick.tick() => self.tick(),
            }
            self.start_next().await;
        }
    }

    fn event(&mut self, event: Heard) {
        match event {
            Heard::Ready => {
                if let Some(live) = &mut self.live {
                    live.ready = true;
                }
                self.prompt();
            }
            Heard::Model(name) => self.model(name),
            Heard::Text(text) => {
                if let Some(current) = &mut self.current {
                    current.said.push_str(&text);
                }
                self.agent.update(Update::Text { text });
            }
            Heard::Tool(name) => {
                // Otherwise the words before and after run together in the transcript.
                if let Some(Current { said, .. }) = &mut self.current
                    && !said.is_empty()
                    && !said.ends_with("\n\n")
                {
                    said.push_str("\n\n");
                }
                self.agent.update(Update::Tool { name, on: String::new() });
            }
            Heard::Notice(text) => self.agent.update(Update::Note { text }),
            // Only in projects.
            Heard::Using { .. } | Heard::Ask { .. } | Heard::Unask(_) | Heard::Chat(_) => {}
            Heard::Usage(usage @ Usage { input, cached, output }) => {
                if let Some(current) = &mut self.current {
                    current.usage = usage;
                }
                self.agent.update(Update::Usage { input, cached, output });
            }
            Heard::Done => self.finish(None),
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

    /// Starts the next message if the agent is free.
    async fn start_next(&mut self) {
        while self.current.is_none()
            && let Some(turn) = self.queue.pop_front()
        {
            self.agent.update(Update::Started {
                id: turn.id.clone(),
                from: match &turn.why {
                    Why::User => "you".into(),
                    Why::Heartbeat => "heartbeat".into(),
                    Why::Happened(woken) => woken.on().into(),
                },
                text: turn.text.clone(),
            });
            self.agent.status.lock().unwrap().state = State::Replying;
            self.current = Some(Current {
                turn,
                said: String::new(),
                stopping: None,
                usage: Usage::default(),
            });
            if self.live.is_none() {
                match wake(self.agent.clone(), self.program.clone()).await {
                    Ok(live) => self.live = Some(live),
                    Err(error) => {
                        self.finish(Some(error.to_string()));
                        continue;
                    }
                }
            }
            self.prompt();
        }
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

    /// Sends the current message once the engine is ready for it.
    fn prompt(&mut self) {
        if self.current.is_none() || self.live.as_ref().is_none_or(|live| !live.ready) {
            return;
        }
        let missed = self.catch_up().unwrap_or_else(|error| {
            self.agent.note(format!("couldn't show what came in earlier: {error}"));
            None
        });
        let (Some(live), Some(current)) = (&mut self.live, &self.current) else { return };
        let turn = &current.turn;
        let mut message = Message { text: turn.text.clone(), images: vec![] };
        let mut names = vec![];
        let given: io::Result<()> = turn.files.iter().try_for_each(|file| {
            let copy = live.chat.give(file)?;
            message.images.extend(Image::open(&copy)?);
            names.push(copy.file_name().unwrap_or_default().to_string_lossy().into_owned());
            Ok(())
        });
        if let Err(error) = given {
            return self.finish(Some(format!("couldn't give that file: {error}")));
        }
        for name in &names {
            message.text.push_str(&format!("\n\n[I gave you a file: {name}]"));
        }
        if turn.is_heartbeat() {
            message.text = format!("[heartbeat] {}", message.text);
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
        if self.agent.profile().is_ok_and(|profile| profile.settings.tell_time) {
            message.text = format!("{}\n\n{}", message.text, instructions::sent_now());
        }
        live.session.prompt(&message);
        let from = match &turn.why {
            Why::User => live.user.clone(),
            Why::Heartbeat => "heartbeat".into(),
            // The text says what it was.
            Why::Happened(_) => "event".into(),
        };
        let text = turn.text.clone();
        let run = self.agent.home.run().join(&self.agent.id);
        if let Err(error) = self.agent.profile().and_then(|now| review::follow(&now, &run)) {
            self.agent.note(format!("Background review didn't work: {error}"));
        }
        if let Some(missed) = missed {
            self.record("event", &missed, &[]);
        }
        self.record(&from, &text, &names);
    }

    fn finish(&mut self, problem: Option<String>) {
        let Some(current) = self.current.take() else { return };
        (self.review.due, self.review.quiet) = (true, Instant::now());
        let problem = match current.stopping {
            Some(_) => Some("stopped".to_owned()),
            None => problem,
        };
        let name = self.live.as_ref().map(|live| live.name.clone()).unwrap_or_default();
        if !current.said.trim().is_empty() {
            self.record(&name, current.said.trim(), &[]);
        }
        if let Some(problem) = &problem {
            self.record("problem", problem, &[]);
        }
        self.count(current.usage);
        let was_asked = current.stopping.is_some();
        if current.turn.is_heartbeat() {
            self.beat_ended(problem.clone());
        }
        if problem.is_none() {
            self.replied(&current.turn, current.said.trim());
        }
        let mut status = self.agent.status.lock().unwrap();
        status.state = if self.live.is_some() { State::Ready } else { State::Asleep };
        if !was_asked {
            status.problem = problem.clone();
        }
        drop(status);
        self.agent.update(Update::Finished { id: current.turn.id, problem });
    }

    /// Passes a finished reply on to whoever it's for, and to the add-ons.
    fn replied(&self, turn: &Turn, said: &str) {
        let mut from = "heartbeat".to_owned();
        match &turn.why {
            Why::User => from = self.live.as_ref().map(|l| l.user.clone()).unwrap_or_default(),
            Why::Heartbeat => {}
            Why::Happened(woken) => {
                from = woken.on().into();
                if let Some(to) = &woken.reply_to
                    && !said.is_empty()
                    && said != "[silent]"
                    && !self.connectors.reply(&woken.addon, said, to)
                {
                    let addon = &woken.addon;
                    self.agent.note(format!("that reply wasn't sent: {addon} isn't running"));
                }
            }
        }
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

    /// Ends the chat and the engine.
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
        let stopping = self.current.as_ref().and_then(|current| current.stopping);
        if stopping.is_some_and(|since| since.elapsed() > STOP_FOR) {
            let text =
                "the engine wouldn't stop, so it was closed. The next message starts a new chat";
            self.agent.warn(text);
            self.agent.update(Update::Note { text: text.into() });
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

    /// Queues whatever it's time for. Not while they're busy, so what comes in the meantime
    /// arrives together.
    fn wake_for(&mut self) -> io::Result<()> {
        if !self.waiting || self.current.is_some() || !self.queue.is_empty() {
            return Ok(());
        }
        let profile = self.agent.profile()?;
        let mut lately = Lately::load(&self.run_folder())?;
        let orphans = lately.orphans(&profile.settings.wake);
        let ready = lately.ready(&profile.settings.wake, Moment::now());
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

/// Starts the engine with a new chat.
async fn wake(agent: Arc<Agent>, program: PathBuf) -> io::Result<Live> {
    let profile = agent.profile()?;
    let tools = ToolServer {
        program,
        args: vec!["tools".into(), agent.home.path().display().to_string(), agent.id.clone()],
        check: profile.settings.access.ask == Ask::Risky,
    };
    *agent.checked.lock().unwrap() = Checked::default();
    let told = addons::told(&agent.home, &profile).await?;
    // On its own thread, because the system keyring blocks.
    let prepare = move || {
        let chat = profile.open_chat(&agent.home, tools, &told)?;
        let (mut launch, protocol) = chat.engine.prepare(&chat.agent)?;
        find_pi(&agent.home, &mut launch)?;
        Ok::<_, io::Error>((profile, chat, launch, protocol))
    };
    let prepared = tokio::task::spawn_blocking(prepare).await.map_err(io::Error::other)?;
    let (profile, chat, launch, protocol) = prepared?;
    let session = Session::start(launch, protocol).await?;
    let user = chat.user.clone().unwrap_or_else(|| "you".into());
    let (name, engine) = (profile.settings.name, profile.settings.engine);
    Ok(Live { session, chat, name, user, engine, ready: false })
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
