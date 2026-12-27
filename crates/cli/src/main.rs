mod addon;
mod chat;
mod keys;
mod service;
mod setup;

use chameleon_core::addons::{Added, Addon, official};
use chameleon_core::config::{Config, Words};
use chameleon_core::profile::{Home, Setting};
use chameleon_core::wake::Event;
use chameleon_daemon::addons::{self, Whose};
use chameleon_daemon::install::{self, Part, Progress};
use chameleon_daemon::wire::{AgentStatus, Open, ProgramState, ProgramStatus, Programs, State};
use chameleon_daemon::{Connection, ask, connect};
use std::error::Error;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

const HELP: &str = "\
Chameleon: a small home for your agents.

  chameleon new              set up a new agent
  chameleon chat NAME        talk to one
      --say TEXT             send one message, print the reply and quit (repeatable)
  chameleon sleep NAME       keep one without running them, until you wake them
  chameleon wake NAME
  chameleon delete NAME      delete one for good
  chameleon status           see your agents and what they're doing
  chameleon start            start Chameleon in the background (chat does this too)
  chameleon stop             stop it, and every agent
  chameleon programs         see the programs you can turn on and off
  chameleon programs on NAME (or off)
  chameleon wake NAME WHAT   tell one something happened, such as door.rang
      TEXT --from WHO --id ID  (all optional)
  chameleon addon on NAME ADDON  turn one on, such as discord, x or network
  chameleon addon add FOLDER add an add-on or skills from a folder
  chameleon addon try FOLDER run every part of an add-on once
  chameleon keys             see your keys, and who can use them
  chameleon key add NAME AGENT  add one, or let someone else use it
  chameleon key remove NAME
  chameleon vault install    keep keys where agents can use them but not read them (or remove)
  chameleon install PART     claude, codex, antigravity, pi or container
  chameleon update PART      claude, codex or antigravity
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
        ["delete", name] => delete(&Home::find()?, name).await,
        ["status"] => status(&Home::find()?).await,
        ["start"] => {
            let home = Home::find()?;
            ensure_running(&home).await?;
            println!("Chameleon is running.");
            Ok(())
        }
        ["stop"] => stop(&Home::find()?).await,
        ["programs"] => programs(&Home::find()?).await,
        ["programs", switch @ ("on" | "off"), name] => {
            let home = Home::find()?;
            let open = Open::Switch { program: (*name).into(), on: *switch == "on" };
            ensure_running(&home).await?;
            ask::<std::result::Result<(), String>>(&home, &open).await??;
            programs(&home).await
        }
        ["sleep", name] => sleep(&Home::find()?, name, true),
        ["wake", name] => sleep(&Home::find()?, name, false),
        ["wake", agent, on, rest @ ..] => wake(&Home::find()?, agent, on, rest).await,
        ["addon", "on", agent, id] => addon::turn_on(&Home::find()?, agent, id).await,
        ["addon", "add", folder] => {
            for added in Home::find()?.add(&setup::file_path(folder))? {
                let (Added::Addon { id } | Added::Skill { id }) = added;
                println!(
                    "Added {id}. Turn it on for someone in the window, or with: chameleon addon on NAME {id}"
                );
            }
            Ok(())
        }
        ["addon", "try", folder] => {
            let home = Home::find()?;
            let addon = match official(folder) {
                true => home.addon(folder)?,
                false => Addon::load(std::path::absolute(setup::file_path(folder))?)?,
            };
            println!("{}", addons::try_out(&Whose::nobody(&home), &addon).await);
            Ok(())
        }
        ["keys"] => {
            let home = Home::find()?;
            tokio::task::block_in_place(|| keys::list(&home))
        }
        ["key", "add", name, agent] => {
            let home = Home::find()?;
            tokio::task::block_in_place(|| keys::add(&home, name, agent))
        }
        ["key", "remove", name] => {
            let home = Home::find()?;
            tokio::task::block_in_place(|| keys::remove(&home, name))
        }
        ["vault", step @ ("install" | "remove")] => {
            let home = Home::find()?;
            tokio::task::block_in_place(|| keys::vault(&home, step))
        }
        [step @ ("install" | "update"), part] => {
            let part = Part::named(part).ok_or_else(|| format!("there's no part called {part}"))?;
            install(&Home::find()?, step, part).await
        }
        ["service", "install"] => service::install(&Home::find()?),
        ["service", "remove"] => service::remove(),
        // For the window.
        ["service", "status"] => {
            println!("{}", if service::installed(&Home::find()?) { "on" } else { "off" });
            Ok(())
        }
        // The rest are for Chameleon itself, and the add-ons that come with it.
        ["addon", "run", "network"] => {
            Ok(tokio::task::spawn_blocking(chameleon_network::run).await??)
        }
        ["addon", "run", "discord", part] => {
            let part = part.to_string();
            Ok(tokio::task::spawn_blocking(move || chameleon_discord::run(&part)).await??)
        }
        ["addon", "run", "x", part] => {
            let part = part.to_string();
            Ok(tokio::task::spawn_blocking(move || chameleon_x::run(&part)).await??)
        }
        ["daemon"] => Ok(chameleon_daemon::run(Home::find()?).await?),
        ["daemon", home] => Ok(chameleon_daemon::run(Home::at(home)).await?),
        ["start", home] => ensure_running(&Home::at(home)).await.map(drop),
        ["tools", home, agent, rest @ ..] => {
            tools(&Home::at(home), agent, rest == ["review"]).await
        }
        [] | ["help" | "--help" | "-h"] => {
            print!("{}", words(&Home::find()?).apply(HELP));
            Ok(())
        }
        _ => Err(format!("didn't understand that\n\n{HELP}").into()),
    }
}

fn sleep(home: &Home, name: &str, asleep: bool) -> Result<()> {
    let mut agent = home.open(name)?;
    agent.change(Setting::Asleep(asleep))?;
    println!("{} is {}.", agent.settings.name, if asleep { "asleep" } else { "awake" });
    Ok(())
}

async fn delete(home: &Home, name: &str) -> Result<()> {
    let agent = home.open(name)?;
    println!("This is permanent. Their memory, keepsakes, past chats and own folder go too.");
    if !home.helpers_of(&agent.id())?.is_empty() {
        println!("So do their helpers.");
    }
    if setup::yes_or_no(&format!("Delete {}?", agent.settings.name), false)? {
        ensure_running(home).await?;
        ask::<std::result::Result<(), String>>(home, &Open::Delete { agent: agent.id() }).await??;
        println!("{} is gone.", agent.settings.name);
    }
    Ok(())
}

async fn wake(home: &Home, agent: &str, on: &str, rest: &[&str]) -> Result<()> {
    let mut event = Event { on: on.into(), ..Event::default() };
    let mut rest = rest.iter();
    while let Some(part) = rest.next() {
        let mut value = || rest.next().map(|value| value.to_string());
        match *part {
            "--from" => event.from = value(),
            "--id" => event.id = value(),
            text => event.text = text.into(),
        }
    }
    let open = Open::Wake { agent: agent.into(), event };
    ensure_running(home).await?;
    ask::<std::result::Result<(), String>>(home, &open).await??;
    Ok(())
}

/// Installs or updates a part, or signs in to it, and shows how it's going.
pub async fn install(home: &Home, step: &str, part: Part) -> Result<()> {
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let show = async {
        let mut shown = 0;
        while let Some(progress) = told.recv().await {
            match progress {
                Progress::Said { text } => println!("  {text}"),
                Progress::Bytes { done, total } if total > 0 && done * 10 / total > shown => {
                    shown = done * 10 / total;
                    println!("  {}%", shown * 10);
                }
                Progress::Bytes { .. } => {}
            }
        }
    };
    let work = async {
        match step {
            "install" => install::install(home, part, tell).await,
            "update" => install::update(part, tell).await,
            _ => install::sign_in(part, tell).await,
        }
    };
    let (result, ()) = tokio::join!(work, show);
    Ok(result?)
}

/// Engines run this. It passes everything between the engine and the daemon.
async fn tools(home: &Home, agent: &str, review: bool) -> Result<()> {
    let Connection { mut reader, mut writer, .. } =
        connect(home, &Open::Tools { agent: agent.into(), review }).await?;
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
        let (name, asleep) = match home.open(&id) {
            Ok(profile) => (profile.settings.name, profile.settings.asleep),
            Err(error) => {
                println!("{id}: can't be opened: {error}");
                continue;
            }
        };
        match running.iter().find(|agent| agent.id == id) {
            Some(agent) => describe(&name, agent),
            None if asleep => println!("{name}: asleep"),
            None => println!("{name}"),
        }
    }
    Ok(())
}

async fn programs(home: &Home) -> Result<()> {
    ensure_running(home).await?;
    let programs = ask::<Programs>(home, &Open::Programs).await??;
    if programs.is_empty() {
        println!("No programs yet. Add one in the window's settings, or in programs.toml.");
    }
    for ProgramStatus { program, state, problem } in programs {
        let state = match state {
            ProgramState::Off => "off",
            ProgramState::Starting => "starting",
            ProgramState::On => "on",
            ProgramState::Stopping => "closing",
        };
        println!("{}: {state}", program.name);
        if let Some(problem) = problem {
            println!("  problem: {problem}");
        }
    }
    Ok(())
}

fn describe(name: &str, agent: &AgentStatus) {
    let state = match agent.state {
        State::Asleep => "resting",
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
