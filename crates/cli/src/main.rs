mod chat;
mod service;
mod setup;

use chameleon_core::config::{Config, Words};
use chameleon_core::profile::Home;
use chameleon_daemon::wire::{AgentStatus, Open, State};
use chameleon_daemon::{Connection, connect};
use std::error::Error;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

const HELP: &str = "\
Chameleon: a small home for your agents.

  chameleon new              set up a new agent
  chameleon chat NAME        talk to one
      --say TEXT             send one message, print the reply and quit (repeatable)
  chameleon status           see your agents and what they're doing
  chameleon start            start Chameleon in the background (chat does this too)
  chameleon stop             stop it, and every agent
  chameleon service install  start Chameleon whenever you log in
  chameleon service remove   undo that

Agents live in ~/chameleon, or the folder in CHAMELEON_HOME.
";

fn main() -> ExitCode {
    let result = tokio::runtime::Runtime::new().map_err(Into::into).and_then(|runtime| {
        let result = runtime.block_on(run());
        // Reading the keyboard blocks a thread, and waiting for that would need one more Enter.
        runtime.shutdown_background();
        result
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let words = Home::find().map(|home| words(&home)).unwrap_or_default();
            eprintln!("error: {}", words.apply(&error.to_string()));
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        // The keyring and the questions block, so they get their own thread.
        ["new"] => {
            let home = Home::find()?;
            let setup = move || setup::run(&home).map_err(|error| error.to_string());
            Ok(tokio::task::spawn_blocking(setup).await??)
        }
        ["chat", name, rest @ ..] => {
            let mut say = vec![];
            for pair in rest.chunks(2) {
                match pair {
                    ["--say", text] => say.push(text.to_string()),
                    _ => return Err(format!("didn't understand {}\n\n{HELP}", pair[0]).into()),
                }
            }
            chat::run(&Home::find()?, name, say).await
        }
        ["status"] => status(&Home::find()?).await,
        ["start"] => {
            let home = Home::find()?;
            ensure_running(&home).await?;
            println!("Chameleon is running.");
            Ok(())
        }
        ["stop"] => stop(&Home::find()?).await,
        ["service", "install"] => service::install(&Home::find()?),
        ["service", "remove"] => service::remove(),
        // For the window.
        ["service", "status"] => {
            println!("{}", if service::installed(&Home::find()?) { "on" } else { "off" });
            Ok(())
        }
        // The rest are for Chameleon itself.
        ["daemon"] => Ok(chameleon_daemon::run(Home::find()?).await?),
        ["daemon", home] => Ok(chameleon_daemon::run(Home::at(home)).await?),
        ["start", home] => ensure_running(&Home::at(home)).await.map(drop),
        ["tools", home, agent] => tools(&Home::at(home), agent).await,
        [] | ["help" | "--help" | "-h"] => {
            print!("{}", words(&Home::find()?).apply(HELP));
            Ok(())
        }
        _ => Err(format!("didn't understand that\n\n{HELP}").into()),
    }
}

/// Engines run this. It passes everything between the engine and the daemon.
async fn tools(home: &Home, agent: &str) -> Result<()> {
    let Connection { mut reader, mut writer, .. } =
        connect(home, &Open::Tools { agent: agent.into() }).await?;
    let (mut input, mut output) = (tokio::io::stdin(), tokio::io::stdout());
    tokio::select! {
        result = tokio::io::copy(&mut input, &mut writer) => result?,
        result = tokio::io::copy_buf(&mut reader, &mut output) => result?,
    };
    Ok(())
}

/// What the user calls agents. A mistake in the file is reported by the window, and isn't worth
/// stopping for here.
pub fn words(home: &Home) -> Words {
    Config::load(home).unwrap_or_default().words
}

/// Starts the daemon if it isn't running.
pub async fn ensure_running(home: &Home) -> Result<()> {
    if let Some(status) = chameleon_daemon::status(home).await? {
        if status.version != env!("CARGO_PKG_VERSION") {
            println!("[an older Chameleon is still running; to update it: chameleon stop]");
        }
        return Ok(());
    }
    home.prepare()?;
    service::start(home)?;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if matches!(chameleon_daemon::status(home).await, Ok(Some(_))) {
            return Ok(());
        }
    }
    let log = home.run().join("daemon.log");
    Err(format!("Chameleon didn't start. {} may say why", log.display()).into())
}

async fn stop(home: &Home) -> Result<()> {
    // An answer this version can't read still means it's running.
    let stopped = async || matches!(chameleon_daemon::status(home).await, Ok(None));
    if !service::stop(home)? {
        if stopped().await {
            println!("Chameleon isn't running.");
            return Ok(());
        }
        connect(home, &Open::Stop).await?;
    }
    for _ in 0..120 {
        if stopped().await {
            println!("Chameleon has stopped.");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("Chameleon is still running".into())
}

async fn status(home: &Home) -> Result<()> {
    let status = chameleon_daemon::status(home).await?;
    if status.is_none() {
        println!(
            "Chameleon isn't running, so heartbeats are off. Start it with: chameleon start\n"
        );
    }
    let running = status.map(|status| status.agents).unwrap_or_default();
    let ids = home.agents()?;
    if ids.is_empty() {
        println!("{}", words(home).apply("No agents yet. Make one with: chameleon new"));
    }
    for id in ids {
        let name = match home.open(&id) {
            Ok(profile) => profile.settings.name,
            Err(error) => {
                println!("{id}: can't be opened: {error}");
                continue;
            }
        };
        match running.iter().find(|agent| agent.id == id) {
            Some(agent) => describe(&name, agent),
            None => println!("{name}"),
        }
    }
    Ok(())
}

fn describe(name: &str, agent: &AgentStatus) {
    let state = match agent.state {
        State::Asleep => "asleep",
        State::Ready => "ready",
        State::Replying if agent.asks > 0 => "waiting for your answer",
        State::Replying => "replying",
    };
    println!("{name}: {state}");
    if let Some(problem) = &agent.problem {
        println!("  problem: {problem}");
    }
    if let Some(heartbeat) = &agent.heartbeat {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let last = match (heartbeat.last, &heartbeat.problem) {
            (None, _) => "hasn't happened yet".into(),
            (Some(last), None) => format!("last one {} ago", length(now.saturating_sub(last))),
            (Some(last), Some(problem)) => {
                format!("last one {} ago FAILED: {problem}", length(now.saturating_sub(last)))
            }
        };
        let next = length(heartbeat.next.saturating_sub(now));
        println!("  heartbeat: every {}, {last}, next in {next}", heartbeat.every);
    }
}

fn length(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
        _ => format!("{}d {}h", seconds / 86400, seconds % 86400 / 3600),
    }
}
