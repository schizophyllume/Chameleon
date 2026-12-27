//! The daemon: finds agents, starts them, and lets clients in.

use crate::agent::{Agent, Command, Turn, Why};
use crate::programs::Programs;
use crate::socket::{Connection, Listener};
use crate::wire::{Do, Open, State, Status, Update};
use crate::work::Workers;
use crate::{container, models, tools};
use chameleon_core::chats::Chats;
use chameleon_core::profile::{Home, Profile};
use chameleon_engine::forget;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use std::{fs, io};
use tokio::sync::{Notify, broadcast, broadcast::error::RecvError};

const LOOK_FOR_AGENTS: Duration = Duration::from_secs(5);

struct Daemon {
    home: Home,
    program: std::path::PathBuf,
    /// When that was written, to notice an update.
    built: Option<SystemTime>,
    agents: Mutex<BTreeMap<String, Arc<Agent>>>,
    /// Being deleted, so they don't start again.
    leaving: Mutex<BTreeSet<String>>,
    /// Sessions in projects.
    work: Arc<Workers>,
    programs: Programs,
    stop: Notify,
}

/// Runs until it's told to stop.
pub async fn run(home: Home) -> io::Result<()> {
    home.prepare()?;
    let lock = fs::File::create(home.run().join("daemon.lock"))?;
    lock.try_lock().map_err(|_| io::Error::other("Chameleon is already running"))?;
    let mut listener = Listener::bind(&home)?;
    // Found now, because an update can replace it while this is running.
    let program = match cfg!(test) {
        // That would be the tests.
        true => "chameleon".into(),
        false => std::env::current_exe()?,
    };
    if let Err(error) = home.refresh_helpers() {
        eprintln!("warning: couldn't tell the helpers what's new: {error}");
    }
    let daemon = Arc::new(Daemon {
        built: written(&program),
        program,
        programs: Programs::new(home.clone()),
        work: Workers::new(home.clone()),
        home,
        agents: Mutex::default(),
        leaving: Mutex::default(),
        stop: Notify::new(),
    });
    eprintln!("Chameleon is running, with its agents in {}", daemon.home.path().display());

    let mut look = tokio::time::interval(LOOK_FOR_AGENTS);
    let interrupted = interrupted();
    tokio::pin!(interrupted);
    loop {
        tokio::select! {
            connection = listener.accept() => match connection {
                Ok(connection) => {
                    let daemon = daemon.clone();
                    tokio::spawn(async move {
                        // A client leaving isn't a problem.
                        let _ = daemon.serve(connection).await;
                    });
                }
                Err(error) => {
                    eprintln!("warning: couldn't let a client in: {error}");
                    // Something like too many open files won't clear up at once.
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            },
            _ = look.tick() => {
                if let Err(error) = daemon.find_agents() {
                    eprintln!("warning: couldn't look for agents: {error}");
                }
            }
            _ = daemon.stop.notified() => break,
            _ = &mut interrupted => break,
        }
    }

    eprintln!("Chameleon is stopping");
    let agents = std::mem::take(&mut *daemon.agents.lock().unwrap());
    for agent in agents.values() {
        agent.stop();
        agent.send(Command::Shutdown);
    }
    let work = daemon.work.rest();
    let all = async {
        for agent in agents.values() {
            agent.finished().await;
        }
        for worker in &work {
            worker.finished().await;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(8), all).await;
    Ok(())
}

fn written(program: &Path) -> Option<SystemTime> {
    program.metadata().and_then(|file| file.modified()).ok()
}

/// Waits for Ctrl+C, or for the system to ask.
async fn interrupted() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

impl Daemon {
    /// Starts new agents, and lets go of ones that are asleep or whose folder is gone.
    fn find_agents(&self) -> io::Result<()> {
        let mut agents = self.agents.lock().unwrap();
        let mut found = self.home.agents()?;
        found.retain(|id| !self.leaving.lock().unwrap().contains(id));
        agents.retain(|id, agent| {
            // They get to finish what they're saying.
            let stays = found.contains(id)
                && (!self.is_asleep(id) || agent.status().state == State::Replying);
            if !stays {
                agent.stop();
                agent.send(Command::Shutdown);
            }
            stays
        });
        for id in found.into_iter().filter(|id| !self.is_asleep(id)) {
            agents.entry(id.clone()).or_insert_with(|| {
                let (home, work) = (self.home.clone(), self.work.clone());
                Agent::start(home, id, self.program.clone(), work)
            });
        }
        Ok(())
    }

    fn is_asleep(&self, id: &str) -> bool {
        self.home.open(id).is_ok_and(|agent| agent.settings.asleep)
    }

    fn agent(&self, name: &str) -> io::Result<Arc<Agent>> {
        let profile = self.home.open(name)?;
        self.find_agents()?;
        let agents = self.agents.lock().unwrap();
        agents.get(&profile.id()).cloned().ok_or_else(|| match profile.settings.asleep {
            true => {
                let name = &profile.settings.name;
                io::Error::other(format!(
                    "{name} is asleep. To wake them: chameleon wake \"{name}\""
                ))
            }
            false => io::Error::other("Chameleon is stopping"),
        })
    }

    async fn delete(&self, name: &str) -> io::Result<()> {
        let agent = self.home.open(name)?;
        let mut all = self.home.helpers_of(&agent.id())?;
        all.push(agent);
        for profile in all {
            let id = profile.id();
            if !self.leaving.lock().unwrap().insert(id.clone()) {
                return Err(io::Error::other("they're already being deleted"));
            }
            let deleted = self.stop_and_delete(&profile).await;
            self.leaving.lock().unwrap().remove(&id);
            deleted?;
        }
        Ok(())
    }

    async fn stop_and_delete(&self, profile: &Profile) -> io::Result<()> {
        let agent = self.agents.lock().unwrap().remove(&profile.id());
        if let Some(agent) = agent {
            agent.stop();
            agent.send(Command::Shutdown);
            let _ = tokio::time::timeout(Duration::from_secs(8), agent.finished()).await;
        }
        if let Err(error) = container::remove(profile).await {
            eprintln!("warning: {}'s container wasn't removed: {error}", profile.id());
        }
        if let Err(error) = forget_chats(&self.home, profile).await {
            eprintln!("warning: the engine still has {}'s chats: {error}", profile.id());
        }
        self.home.delete(profile)
    }

    async fn serve(&self, mut connection: Connection) -> io::Result<()> {
        let open = match connection.next().await {
            Ok(Some(open)) => open,
            Ok(None) => return Ok(()),
            Err(error) => {
                let text = format!("didn't understand that: {error}");
                return connection.send(&Update::Error { text }).await;
            }
        };
        match open {
            Open::Chat { agent } => match self.agent(&agent) {
                Ok(agent) => {
                    let ((updates, waiting), hello) = (agent.follow(), agent.hello()?);
                    let take = |request| agent.take(request);
                    chat(hello, waiting, updates, agent.finished(), take, connection).await
                }
                Err(error) => connection.send(&Update::Error { text: error.to_string() }).await,
            },
            Open::Work { project, session } => match self.work.get(&project, &session) {
                Ok(worker) => {
                    let ((updates, waiting), hello) = (worker.follow(), worker.hello()?);
                    let take = |request| worker.take(request);
                    chat(hello, waiting, updates, worker.finished(), take, connection).await
                }
                Err(error) => connection.send(&Update::Error { text: error.to_string() }).await,
            },
            Open::RestWork => {
                self.work.rest();
                connection.send(&Ok::<(), String>(())).await
            }
            Open::DropWork { project, session } => {
                let dropped = self.work.drop_work(&project, session.as_deref()).await;
                connection.send(&dropped.map_err(|error| error.to_string())).await
            }
            Open::Tools { agent, review } => {
                tools::serve(self.agent(&agent)?, review, connection.reader, connection.writer)
                    .await
            }
            Open::Models { engine, key } => {
                let found = models::list(&self.home, engine, key).await;
                connection.send(&found.map_err(|error| error.to_string())).await
            }
            Open::Limits { engine } => {
                let found = models::limits(&self.home, engine).await;
                connection.send(&found.map_err(|error| error.to_string())).await
            }
            Open::Status => {
                self.find_agents()?;
                let agents: Vec<_> =
                    self.agents.lock().unwrap().values().map(|agent| agent.status()).collect();
                let version = env!("CARGO_PKG_VERSION").into();
                let work = self.work.status();
                // Gone means it's being replaced right now.
                let now = written(&self.program);
                let outdated = Some(now.is_some() && now != self.built);
                connection.send(&Status { version, outdated, agents, work }).await
            }
            Open::Programs => {
                let found = self.programs.status().await;
                connection.send(&found.map_err(|error| error.to_string())).await
            }
            Open::Switch { program, on } => {
                let done = self.programs.switch(&program, on).await;
                connection.send(&done.map_err(|error| error.to_string())).await
            }
            Open::Wake { agent, event } => {
                let woken = self.agent(&agent).and_then(|agent| agent.happened(event));
                connection.send(&woken.map_err(|error| error.to_string())).await
            }
            Open::Tell { agent, from, text } => {
                let told = self.agent(&agent).map(|agent| {
                    let text = format!("From {from}:\n\n{text}");
                    agent.send(Command::Say(Turn {
                        id: None,
                        text,
                        files: vec![],
                        why: Why::Helper,
                    }));
                });
                connection.send(&told.map_err(|error| error.to_string())).await
            }
            Open::Delete { agent } => {
                let deleted = self.delete(&agent).await;
                connection.send(&deleted.map_err(|error| error.to_string())).await
            }
            Open::Stop => {
                self.stop.notify_one();
                Ok(())
            }
        }
    }
}

/// Passes everything between one client and whoever it's talking to.
async fn chat(
    hello: Update,
    waiting: Vec<Update>,
    mut updates: broadcast::Receiver<Update>,
    finished: impl Future<Output = ()>,
    take: impl Fn(Do),
    mut connection: Connection,
) -> io::Result<()> {
    connection.send(&hello).await?;
    for ask in waiting {
        connection.send(&ask).await?;
    }
    tokio::pin!(finished);
    loop {
        tokio::select! {
            () = &mut finished => return connection.send(&Update::Ended).await,
            request = connection.next() => match request? {
                None => return Ok(()),
                Some(request) => take(request),
            },
            update = updates.recv() => match update {
                Ok(update) => connection.send(&update).await?,
                Err(RecvError::Lagged(missed)) => {
                    let text = format!("this window fell behind and missed {missed} updates");
                    connection.send(&Update::Note { text }).await?;
                }
                Err(RecvError::Closed) => return Ok(()),
            },
        }
    }
}

/// Deletes what the engines saved of someone's chats. pi's are in the agent's run folder.
async fn forget_chats(home: &Home, profile: &Profile) -> io::Result<()> {
    let run = home.run().join(profile.id());
    let chats = Chats::load(&run)?;
    forget::claude(&chats.kept_by("claude"))?;
    match chats.kept_by("codex") {
        ids if ids.is_empty() => Ok(()),
        ids => forget::codex(ids, &run).await,
    }
}
