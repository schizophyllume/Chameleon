//! One agent's life: their messages, their engine and their heartbeat.

use crate::wire::{AgentStatus, HeartbeatStatus, State, Update};
use crate::{now, shell};
use chameleon_core::heartbeat::Beat;
use chameleon_core::profile::{Chat, EngineSettings, ExactModel, Home, Profile};
use chameleon_core::usage::Tokens;
use chameleon_engine::{Event, Image, Launch, Message, Session, ToolServer, Usage};
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// How long a question waits for the user. Shorter than the engines' limit for a tool.
const ASK_FOR: Duration = Duration::from_secs(600);
/// How long an engine gets to stop politely.
const STOP_FOR: Duration = Duration::from_secs(10);
const LOOK_AT_HEARTBEAT: Duration = Duration::from_secs(5);

pub enum Command {
    Say(Turn),
    Stop,
    Fresh,
    /// Something a tool did, for the user and the transcript.
    Did(String),
    Shutdown,
}

/// One message to the agent, and later its reply.
#[derive(Debug, Clone)]
pub struct Turn {
    pub id: Option<String>,
    pub text: String,
    pub files: Vec<PathBuf>,
    pub heartbeat: bool,
}

/// The part of an agent that connections and tools can reach.
pub struct Agent {
    pub id: String,
    pub home: Home,
    commands: mpsc::UnboundedSender<Command>,
    updates: broadcast::Sender<Update>,
    status: Mutex<AgentStatus>,
    asks: Mutex<Asks>,
    stops: watch::Sender<u64>,
    /// Held while changing files, because tools can be called at the same time.
    pub changing: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Asks {
    last: u64,
    waiting: BTreeMap<u64, (String, oneshot::Sender<bool>)>,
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
        });
        let life = Life {
            agent: agent.clone(),
            program,
            commands: receiver,
            live: None,
            queue: VecDeque::new(),
            current: None,
            looked: None,
        };
        tokio::spawn(life.run());
        agent
    }

    pub fn profile(&self) -> io::Result<Profile> {
        self.home.open(&self.id)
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
        let waiting = waiting.map(|(ask, (what, _))| Update::Ask { ask: *ask, what: what.clone() });
        (self.updates.subscribe(), waiting.collect())
    }

    /// Asks the user a yes or no question. No answer means no.
    pub async fn ask(&self, what: String) -> io::Result<()> {
        let (sender, answer) = oneshot::channel();
        let mut waiting = {
            let mut asks = self.asks.lock().unwrap();
            asks.last += 1;
            let ask = asks.last;
            asks.waiting.insert(ask, (what.clone(), sender));
            self.update(Update::Ask { ask, what });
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
        if let Some((_, answer)) = self.asks.lock().unwrap().waiting.remove(&ask) {
            let _ = answer.send(allow);
        }
    }

    /// Stops the reply, says no to every question, and ends running commands.
    pub fn stop(&self) {
        let waiting = std::mem::take(&mut self.asks.lock().unwrap().waiting);
        for (_, answer) in waiting.into_values() {
            let _ = answer.send(false);
        }
        self.stops.send_modify(|count| *count += 1);
        self.send(Command::Stop);
    }

    pub async fn shell(&self, command: &str, folder: &Path) -> io::Result<String> {
        let mut stops = self.stops.subscribe();
        shell::run(command, folder, stops.changed()).await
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
                    Some(Command::Did(what)) => {
                        self.agent.update(Update::Note { text: what.clone() });
                        self.record("tool", &what, &[]);
                    }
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

    fn event(&mut self, event: Event) {
        match event {
            Event::Ready => {
                if let Some(live) = &mut self.live {
                    live.ready = true;
                }
                self.prompt();
            }
            Event::Model(name) => self.model(name),
            Event::Text(text) => {
                if let Some(current) = &mut self.current {
                    current.said.push_str(&text);
                }
                self.agent.update(Update::Text { text });
            }
            Event::Tool(name) => {
                // Otherwise the words before and after run together in the transcript.
                if let Some(Current { said, .. }) = &mut self.current
                    && !said.is_empty()
                    && !said.ends_with("\n\n")
                {
                    said.push_str("\n\n");
                }
                self.agent.update(Update::Tool { name });
            }
            Event::Notice(text) => self.agent.update(Update::Note { text }),
            Event::Usage(usage @ Usage { input, cached, output }) => {
                if let Some(current) = &mut self.current {
                    current.usage = usage;
                }
                self.agent.update(Update::Usage { input, cached, output });
            }
            Event::Done => self.finish(None),
            Event::Failed(reason) => {
                self.finish(Some(reason));
                // An engine that failed before it was ready never will be.
                if self.live.as_ref().is_some_and(|live| !live.ready) {
                    self.end();
                }
            }
            Event::Exited(reason) => {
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
                from: if turn.heartbeat { "heartbeat" } else { "you" }.into(),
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

    /// Sends the current message once the engine is ready for it.
    fn prompt(&mut self) {
        let (Some(live), Some(current)) = (&mut self.live, &self.current) else { return };
        if !live.ready {
            return;
        }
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
            return self.finish(Some(format!("couldn't give them that file: {error}")));
        }
        for name in &names {
            message.text.push_str(&format!("\n\n[I gave you a file: {name}]"));
        }
        if turn.heartbeat {
            message.text = format!("[heartbeat] {}", message.text);
        }
        live.session.prompt(&message);
        let from = if turn.heartbeat { "heartbeat".into() } else { live.user.clone() };
        let text = turn.text.clone();
        self.record(&from, &text, &names);
    }

    fn finish(&mut self, problem: Option<String>) {
        let Some(current) = self.current.take() else { return };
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
        if current.turn.heartbeat {
            self.beat_ended(problem.clone());
        }
        let mut status = self.agent.status.lock().unwrap();
        status.state = if self.live.is_some() { State::Ready } else { State::Asleep };
        if !was_asked {
            status.problem = problem.clone();
        }
        drop(status);
        self.agent.update(Update::Finished { id: current.turn.id, problem });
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
        if let Some(live) = self.live.take() {
            live.session.close().await;
        }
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
        if self.looked.is_none_or(|looked| looked.elapsed() >= LOOK_AT_HEARTBEAT) {
            self.looked = Some(Instant::now());
            if let Err(error) = self.look_at_heartbeat() {
                let problem = format!("the heartbeat can't run: {error}");
                let mut status = self.agent.status.lock().unwrap();
                // Once is enough.
                if status.problem.as_ref() != Some(&problem) {
                    self.agent.warn(&problem);
                    status.problem = Some(problem);
                }
            }
        }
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
        let busy = self.queue.iter().any(|turn| turn.heartbeat)
            || self.current.as_ref().is_some_and(|current| current.turn.heartbeat);
        if beat.is_due(heartbeat.every, now()) && !busy {
            // Saved first, so a crash can't make it fire over and over.
            beat = Beat { last: now(), problem: Some("it didn't finish".into()) };
            beat.save(&run)?;
            self.queue.push_back(Turn {
                id: None,
                text: heartbeat.message,
                files: vec![],
                heartbeat: true,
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
    let tools = ToolServer {
        program,
        args: vec!["tools".into(), agent.home.path().display().to_string(), agent.id.clone()],
    };
    // On its own thread, because the system keyring blocks.
    let prepare = move || {
        let profile = agent.profile()?;
        let chat = profile.open_chat(&agent.home, tools)?;
        let (mut launch, protocol) = chat.engine.prepare(&chat.agent)?;
        find_pi(&agent.home, &mut launch)?;
        Ok::<_, io::Error>((profile, chat, launch, protocol))
    };
    let prepared = tokio::task::spawn_blocking(prepare).await.map_err(io::Error::other)?;
    let (profile, chat, launch, protocol) = prepared?;
    let session = Session::start(launch, protocol).await?;
    let user = profile.settings.user.unwrap_or_else(|| "you".into());
    let (name, engine) = (profile.settings.name, profile.settings.engine);
    Ok(Live { session, chat, name, user, engine, ready: false })
}

async fn next(live: &mut Option<Live>) -> Event {
    match live {
        Some(live) => live.session.next().await,
        None => std::future::pending().await,
    }
}

/// Prefers the pi in Chameleon's own folder.
pub fn find_pi(home: &Home, launch: &mut Launch) -> io::Result<()> {
    if launch.program != "pi" {
        return Ok(());
    }
    let engines = home.path().join("engines");
    let name = if cfg!(windows) { "pi.cmd" } else { "pi" };
    let own = engines.join("node_modules").join(".bin").join(name);
    if own.exists() {
        launch.program = own.display().to_string();
    } else if !chameleon_engine::is_installed("pi") {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "this agent needs pi. With Node 22.19 or newer, install it with:\n  \
                 npm install --prefix \"{}\" --ignore-scripts @earendil-works/pi-coding-agent",
                engines.display()
            ),
        ));
    }
    Ok(())
}
