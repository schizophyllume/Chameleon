//! The daemon: finds agents, starts them, and lets clients in.

use crate::agent::{Agent, Command, Turn, Why};
use crate::programs::Programs;
use crate::socket::{Connection, Listener};
use crate::wire::{Do, Open, State, Status, Update};
use crate::{container, models, tools};
use chameleon_core::profile::{Home, Profile};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{fs, io};
use tokio::sync::{Notify, broadcast::error::RecvError};

const LOOK_FOR_AGENTS: Duration = Duration::from_secs(5);

struct Daemon {
    home: Home,
    program: std::path::PathBuf,
    agents: Mutex<BTreeMap<String, Arc<Agent>>>,
    /// Being deleted, so they don't start again.
    leaving: Mutex<BTreeSet<String>>,
    programs: Programs,
    stop: Notify,
}

/// Runs until it's told to stop.
pub async fn run(home: Home) -> io::Result<()> {
    home.prepare()?;
    let lock = fs::File::create(home.run().join("daemon.lock"))?;
    lock.try_lock().map_err(|_| io::Error::other("Chameleon is already running"))?;
    let mut listener = Listener::bind(&home)?;
    let daemon = Arc::new(Daemon {
        // Found now, because an update can replace it while this is running.
        program: std::env::current_exe()?,
        programs: Programs::new(home.clone()),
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
    let all = async {
        for agent in agents.values() {
            agent.finished().await;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(8), all).await;
    Ok(())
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
            agents
                .entry(id.clone())
                .or_insert_with(|| Agent::start(self.home.clone(), id, self.program.clone()));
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
                Ok(agent) => chat(&agent, connection).await,
                Err(error) => connection.send(&Update::Error { text: error.to_string() }).await,
            },
            Open::Tools { agent, review } => {
                tools::serve(self.agent(&agent)?, review, connection.reader, connection.writer)
                    .await
            }
            Open::Models { engine, key } => {
                let found = models::list(&self.home, engine, key).await;
                connection.send(&found.map_err(|error| error.to_string())).await
            }
            Open::Status => {
                self.find_agents()?;
                let agents: Vec<_> =
                    self.agents.lock().unwrap().values().map(|agent| agent.status()).collect();
                let version = env!("CARGO_PKG_VERSION").into();
                connection.send(&Status { version, agents }).await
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

async fn chat(agent: &Agent, mut connection: Connection) -> io::Result<()> {
    let (mut updates, waiting) = agent.follow();
    let state = agent.status().state;
    let hello = Update::Hello {
        name: agent.profile()?.settings.name,
        version: env!("CARGO_PKG_VERSION").into(),
        chatting: state != State::Asleep,
        replying: state == State::Replying,
    };
    connection.send(&hello).await?;
    for ask in waiting {
        connection.send(&ask).await?;
    }
    let finished = agent.finished();
    tokio::pin!(finished);
    loop {
        tokio::select! {
            () = &mut finished => return connection.send(&Update::Ended).await,
            request = connection.next() => match request? {
                None => return Ok(()),
                Some(Do::Say { id, text, files }) => {
                    let turn = Turn { id: Some(id), text, files, why: Why::User };
                    agent.send(Command::Say(turn));
                }
                Some(Do::Answer { ask, allow }) => agent.answer(ask, allow),
                Some(Do::Interrupt) => agent.stop(),
                Some(Do::Fresh) => {
                    agent.stop();
                    agent.send(Command::Fresh);
                }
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
