//! A session in a project: Claude Code or Codex in one of the user's folders. Much simpler than
//! an agent, because the engine has its own tools, memory and permissions.

use crate::now;
use crate::wire::{Do, State, Update, WorkStatus};
use chameleon_core::config::Config;
use chameleon_core::files::invalid;
use chameleon_core::profile::Home;
use chameleon_core::projects::How;
use chameleon_core::transcript::Transcript;
use chameleon_core::usage::Tokens;
use chameleon_engine::work::Work;
use chameleon_engine::{Event, Image, Message, Session, Usage};
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

/// How long an engine gets to stop politely.
const STOP_FOR: Duration = Duration::from_secs(10);
/// How long one runs with nothing to do. The next message picks the chat back up.
const REST_AFTER: Duration = Duration::from_secs(30 * 60);

enum Command {
    Do(Do),
    Shutdown,
}

/// The part of a session that connections can reach.
pub struct Worker {
    home: Home,
    project: String,
    session: String,
    commands: mpsc::UnboundedSender<Command>,
    updates: broadcast::Sender<Update>,
    status: Mutex<WorkStatus>,
    asks: Mutex<Asks>,
}

#[derive(Default)]
struct Asks {
    last: u64,
    /// The engine's ID for each, and what it wants.
    waiting: BTreeMap<u64, (String, String)>,
}

impl Worker {
    pub fn start(home: Home, project: String, session: String) -> io::Result<Arc<Worker>> {
        let tokens = Tokens::load(&home.session_folder(&project, &session)?, now())?;
        home.session(&project, &session)?;
        let (commands, receiver) = mpsc::unbounded_channel();
        let worker = Arc::new(Worker {
            status: Mutex::new(WorkStatus {
                project: project.clone(),
                session: session.clone(),
                tokens,
                ..WorkStatus::default()
            }),
            home,
            project,
            session,
            commands,
            updates: broadcast::channel(4096).0,
            asks: Mutex::default(),
        });
        let life = Life {
            worker: worker.clone(),
            commands: receiver,
            live: None,
            queue: VecDeque::new(),
            current: None,
            quiet: Instant::now(),
        };
        tokio::spawn(life.run());
        Ok(worker)
    }

    pub fn status(&self) -> WorkStatus {
        let mut status = self.status.lock().unwrap().clone();
        status.asks = self.asks.lock().unwrap().waiting.len();
        status
    }

    pub async fn finished(&self) {
        self.commands.closed().await;
    }

    pub fn shut_down(&self) {
        let _ = self.commands.send(Command::Shutdown);
    }

    pub fn take(&self, request: Do) {
        let _ = self.commands.send(Command::Do(request));
    }

    /// Updates from now on, and any questions that are already waiting.
    pub fn follow(&self) -> (broadcast::Receiver<Update>, Vec<Update>) {
        let asks = self.asks.lock().unwrap();
        let ask = |(ask, (_, what)): (&u64, &(String, String))| Update::Ask {
            ask: *ask,
            what: what.clone(),
            why: None,
        };
        (self.updates.subscribe(), asks.waiting.iter().map(ask).collect())
    }

    pub fn hello(&self) -> io::Result<Update> {
        let session = self.home.session(&self.project, &self.session)?;
        Ok(Update::Hello {
            name: session.how.engine.name().into(),
            version: env!("CARGO_PKG_VERSION").into(),
            // The window shows what was said, even if nothing's running.
            chatting: self.home.session_record(&self.project, &self.session)?.exists(),
            replying: self.status().state == State::Replying,
        })
    }

    fn update(&self, update: Update) {
        // Fails when nobody's watching, which is fine.
        let _ = self.updates.send(update);
    }

    fn note(&self, text: String) {
        eprintln!("warning: {}/{}: {text}", self.project, self.session);
        self.update(Update::Note { text });
    }
}

struct Life {
    worker: Arc<Worker>,
    commands: mpsc::UnboundedReceiver<Command>,
    live: Option<Live>,
    queue: VecDeque<Turn>,
    current: Option<Current>,
    /// When something last happened.
    quiet: Instant,
}

struct Turn {
    id: String,
    text: String,
    files: Vec<PathBuf>,
}

/// A running engine.
struct Live {
    session: Session,
    record: Transcript,
    /// How it was started, which the user can change while it runs.
    how: How,
    user: String,
    ready: bool,
    /// Whether it was given an earlier chat that it hasn't said it found.
    looking: bool,
}

struct Current {
    /// None if the engine started talking by itself, such as when something it left running ended.
    id: Option<String>,
    said: String,
    stopping: Option<Instant>,
    usage: Usage,
    /// Until the engine is ready for it.
    unsent: Option<Turn>,
}

impl Current {
    fn new(turn: Option<Turn>) -> Current {
        Current {
            id: turn.as_ref().map(|turn| turn.id.clone()),
            said: String::new(),
            stopping: None,
            usage: Usage::default(),
            unsent: turn,
        }
    }
}

impl Life {
    async fn run(mut self) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                command = self.commands.recv() => match command {
                    Some(Command::Do(Do::Say { id, text, files })) => {
                        self.queue.push_back(Turn { id, text, files });
                    }
                    Some(Command::Do(Do::Answer { ask, allow })) => self.answer(ask, allow),
                    Some(Command::Do(Do::Interrupt)) => self.stop(),
                    // A new session is a new chat.
                    Some(Command::Do(Do::Fresh)) => {}
                    Some(Command::Shutdown) | None => {
                        self.finish(Some("stopped".into()));
                        self.rest().await;
                        return;
                    }
                },
                event = next(&mut self.live) => {
                    self.quiet = Instant::now();
                    self.event(event);
                }
                _ = tick.tick() => self.tick().await,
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
            Event::Model(name) => self.worker.status.lock().unwrap().model = Some(name),
            Event::Chat(chat) => {
                if let Some(live) = &mut self.live {
                    live.looking = false;
                }
                self.remember(Some(chat));
            }
            Event::Text(text) => {
                self.busy().said.push_str(&text);
                self.worker.update(Update::Text { text });
            }
            Event::Tool(name) => self.using(name, String::new()),
            Event::Using { tool, on } => self.using(tool, on),
            Event::Ask { id, what } => {
                self.busy();
                let mut asks = self.worker.asks.lock().unwrap();
                asks.last += 1;
                let ask = asks.last;
                asks.waiting.insert(ask, (id, what.clone()));
                self.worker.update(Update::Ask { ask, what, why: None });
            }
            Event::Unask(id) => {
                let mut asks = self.worker.asks.lock().unwrap();
                let ask = asks.waiting.iter().find(|(_, (theirs, _))| *theirs == id);
                if let Some(ask) = ask.map(|(ask, _)| *ask) {
                    asks.waiting.remove(&ask);
                    self.worker.update(Update::Answered { ask, allowed: None });
                }
            }
            Event::Notice(text) => self.worker.update(Update::Note { text }),
            Event::Usage(usage @ Usage { input, cached, output }) => {
                if let Some(current) = &mut self.current {
                    current.usage = usage;
                }
                self.worker.update(Update::Usage { input, cached, output });
            }
            Event::Done => self.finish(None),
            Event::Failed(reason) => {
                self.finish(Some(reason));
                if self.live.as_ref().is_some_and(|live| !live.ready) {
                    self.end();
                }
            }
            Event::Exited(reason) => {
                let problem = format!("it stopped: {reason}");
                match self.current {
                    Some(_) => self.finish(Some(problem)),
                    None => self.worker.note(problem),
                }
                self.end();
            }
        }
    }

    /// The turn it's on. It can start one itself.
    fn busy(&mut self) -> &mut Current {
        self.worker.status.lock().unwrap().state = State::Replying;
        self.current.get_or_insert_with(|| {
            let (id, from, text) = (None, "engine".into(), String::new());
            self.worker.update(Update::Started { id, from, text });
            Current::new(None)
        })
    }

    fn using(&mut self, tool: String, on: String) {
        self.busy();
        self.write_down();
        let line = if on.is_empty() { tool.clone() } else { format!("{tool}: {on}") };
        self.record("tool", &line, &[]);
        self.worker.update(Update::Tool { name: tool, on });
    }

    /// Puts what it's said so far in the record, so tools land where they were used.
    fn write_down(&mut self) {
        let Some(current) = &mut self.current else { return };
        let said = std::mem::take(&mut current.said);
        if let (false, Some(live)) = (said.trim().is_empty(), &self.live) {
            let name = live.how.engine.name();
            self.record(name, said.trim(), &[]);
        }
    }

    fn record(&mut self, from: &str, text: &str, files: &[String]) {
        let Some(live) = &mut self.live else { return };
        if let Err(error) = live.record.add(from, text, files) {
            self.worker.note(format!("couldn't write that down: {error}"));
        }
    }

    /// Saves the engine's ID for this chat.
    fn remember(&self, chat: Option<String>) {
        let Worker { home, project, session, .. } = &*self.worker;
        let saved = home.session(project, session).and_then(|mut now| {
            if now.chat == chat {
                return Ok(());
            }
            now.chat = chat;
            home.save_session(project, &now)
        });
        if let Err(error) = saved {
            self.worker.note(format!("this chat can't be picked up again later: {error}"));
        }
    }

    async fn start_next(&mut self) {
        while self.current.is_none()
            && let Some(turn) = self.queue.pop_front()
        {
            self.quiet = Instant::now();
            let (id, from, text) = (Some(turn.id.clone()), "you".into(), turn.text.clone());
            self.worker.update(Update::Started { id, from, text });
            self.worker.status.lock().unwrap().state = State::Replying;
            self.current = Some(Current::new(Some(turn)));
            if let Err(error) = self.wake().await {
                self.finish(Some(error.to_string()));
                continue;
            }
            self.prompt();
        }
    }

    /// Starts the engine, or starts it again if the user changed how it runs.
    async fn wake(&mut self) -> io::Result<()> {
        let Worker { home, project, session, .. } = &*self.worker;
        let now = home.session(project, session)?;
        if self.live.as_ref().is_some_and(|live| live.how == now.how) {
            return Ok(());
        }
        if let Some(live) = self.live.take() {
            live.session.close().await;
        }
        let folder = home.project(project)?.folder;
        if !folder.is_dir() {
            return Err(invalid(format!("{} isn't there any more", folder.display())));
        }
        let user = Config::load(home)?.you.name.unwrap_or_else(|| "user".into());
        let record = Transcript::open(&home.session_record(project, session)?)?;
        let How { engine, model, freedom } = now.how.clone();
        let looking = now.chat.is_some();
        let (launch, protocol) = engine.prepare(Work { folder, model, freedom, resume: now.chat });
        let session = Session::start(launch, protocol).await?;
        self.live = Some(Live { session, record, how: now.how, user, ready: false, looking });
        Ok(())
    }

    /// Sends the current message once the engine is ready for it.
    fn prompt(&mut self) {
        let (Some(live), Some(current)) = (&mut self.live, &mut self.current) else { return };
        if !live.ready {
            return;
        }
        let Some(turn) = current.unsent.take() else { return };
        let mut message = Message { text: turn.text.clone(), images: vec![] };
        let mut names = vec![];
        for file in &turn.files {
            match Image::open(file) {
                Ok(image) => message.images.extend(image),
                Err(error) => {
                    return self.finish(Some(format!("couldn't open that file: {error}")));
                }
            }
            names.push(file.display().to_string());
            message.text.push_str(&format!("\n\n[Here's a file: {}]", file.display()));
        }
        live.session.prompt(&message);
        let user = live.user.clone();
        self.record(&user, &turn.text, &names);
    }

    fn finish(&mut self, problem: Option<String>) {
        self.write_down();
        let Some(current) = self.current.take() else { return };
        let was_asked = current.stopping.is_some();
        let problem = if was_asked { Some("stopped".to_owned()) } else { problem };
        if let Some(problem) = &problem {
            self.record("problem", problem, &[]);
        }
        let asks = std::mem::take(&mut self.worker.asks.lock().unwrap().waiting);
        for ask in asks.into_keys() {
            self.worker.update(Update::Answered { ask, allowed: None });
        }
        let counted = self.count(current.usage);
        let mut status = self.worker.status.lock().unwrap();
        status.state = if self.live.is_some() { State::Ready } else { State::Asleep };
        match counted {
            Ok(tokens) => status.tokens = tokens,
            Err(error) => eprintln!("warning: couldn't count these tokens: {error}"),
        }
        if !was_asked {
            status.problem = problem.clone();
        }
        drop(status);
        self.worker.update(Update::Finished { id: current.id, problem });
    }

    fn count(&self, usage: Usage) -> io::Result<Tokens> {
        let Worker { home, project, session, .. } = &*self.worker;
        let folder = home.session_folder(project, session)?;
        let mut tokens = Tokens::load(&folder, now())?;
        if usage != Usage::default() {
            tokens.add(usage.input, usage.cached, usage.output);
            tokens.save(&folder)?;
        }
        Ok(tokens)
    }

    fn answer(&mut self, ask: u64, allow: bool) {
        let waiting = self.worker.asks.lock().unwrap().waiting.remove(&ask);
        // Gone if someone else answered first.
        let (Some((id, _)), Some(live)) = (waiting, &mut self.live) else { return };
        live.session.answer(&id, allow);
        self.worker.update(Update::Answered { ask, allowed: Some(allow) });
    }

    fn stop(&mut self) {
        let Some(current) = &mut self.current else { return };
        if current.stopping.is_some() {
            return;
        }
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

    async fn tick(&mut self) {
        let stopping = self.current.as_ref().and_then(|current| current.stopping);
        if stopping.is_some_and(|since| since.elapsed() > STOP_FOR) {
            self.worker.note("it wouldn't stop, so it was closed".into());
            // First, while the record is still open.
            self.finish(None);
            self.end();
        }
        if self.current.is_none() && self.live.is_some() && self.quiet.elapsed() > REST_AFTER {
            self.rest().await;
        }
    }

    /// Ends the engine politely.
    async fn rest(&mut self) {
        if let Some(live) = self.live.take() {
            live.session.close().await;
        }
        self.worker.status.lock().unwrap().state = State::Asleep;
    }

    /// Ends the engine without waiting for it.
    fn end(&mut self) {
        if self.live.take().is_some_and(|live| live.looking) {
            self.remember(None);
            let text = "It couldn't find the earlier part of this chat. The next message starts \
                        without it.";
            self.worker.note(text.into());
        }
        self.worker.status.lock().unwrap().state = State::Asleep;
    }
}

/// The engine's next event, or never if there isn't one.
async fn next(live: &mut Option<Live>) -> Event {
    match live {
        Some(live) => live.session.next().await,
        None => std::future::pending().await,
    }
}
