//! The daemon: finds agents, starts them, and lets clients in.

use crate::agent::{Agent, Command, Turn};
use crate::socket::{Connection, Listener};
use crate::wire::{Do, Open, State, Status, Update};
use crate::{models, tools};
use chameleon_core::profile::Home;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{fs, io};
use tokio::sync::{Notify, broadcast::error::RecvError};

const LOOK_FOR_AGENTS: Duration = Duration::from_secs(5);

struct Daemon {
    home: Home,
    program: std::path::PathBuf,
    agents: Mutex<BTreeMap<String, Arc<Agent>>>,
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
        home,
        agents: Mutex::default(),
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
    /// Starts new agents, and lets go of ones whose folder is gone.
    fn find_agents(&self) -> io::Result<()> {
        let found = self.home.agents()?;
        let mut agents = self.agents.lock().unwrap();
        agents.retain(|id, agent| {
            let stays = found.contains(id);
            if !stays {
                agent.stop();
                agent.send(Command::Shutdown);
            }
            stays
        });
        for id in found {
            agents
                .entry(id.clone())
                .or_insert_with(|| Agent::start(self.home.clone(), id, self.program.clone()));
        }
        Ok(())
    }

    fn agent(&self, name: &str) -> io::Result<Arc<Agent>> {
        let id = self.home.open(name)?.id();
        self.find_agents()?;
        let agents = self.agents.lock().unwrap();
        agents.get(&id).cloned().ok_or_else(|| io::Error::other("Chameleon is stopping"))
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
            Open::Tools { agent } => {
                tools::serve(self.agent(&agent)?, connection.reader, connection.writer).await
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
            Open::Stop => {
                self.stop.notify_one();
                Ok(())
            }
        }
    }
}

async fn chat(agent: &Agent, mut connection: Connection) -> io::Result<()> {
    let (mut updates, waiting) = agent.follow();
    let hello = Update::Hello {
        name: agent.profile()?.settings.name,
        version: env!("CARGO_PKG_VERSION").into(),
        chatting: agent.status().state != State::Asleep,
    };
    connection.send(&hello).await?;
    for ask in waiting {
        connection.send(&ask).await?;
    }
    loop {
        tokio::select! {
            request = connection.next() => match request? {
                None => return Ok(()),
                Some(Do::Say { id, text, files }) => {
                    let turn = Turn { id: Some(id), text, files, heartbeat: false };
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
