//! A small chat for testing engines: `cargo run --example chat -- --help`

use chameleon_engine::{Event, Protocol, Session, acp, claude, codex, pi};
use std::error::Error;
use std::io::{Write, stdout};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader, stdin};

const HELP: &str = "\
Chat with an agent through one of Chameleon's engines.

  chat claude       your own Claude Code
  chat codex        your own Codex
  chat antigravity  your own Antigravity
  chat pi           an API provider, reseller or local model

Options:
  --model NAME      which model (needed for pi)
  --provider NAME   pi: a provider such as openrouter, with its key in the environment
  --url URL         pi: a local server or reseller, such as http://localhost:11434/v1
                    Put its key, if it has one, in CHAMELEON_KEY
  --program PATH    use this program instead of the installed one
  --say TEXT        send one message, print the reply and quit (repeatable)
";
const SYSTEM_PROMPT: &str = "You are a friendly agent in a small test chat. Keep replies short.";
const PATIENCE: Duration = Duration::from_secs(120);

#[derive(Default)]
struct Options {
    engine: String,
    model: Option<String>,
    provider: Option<String>,
    url: Option<String>,
    program: Option<String>,
    say: Vec<String>,
}

fn options() -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--model" => options.model = Some(value()?),
            "--provider" => options.provider = Some(value()?),
            "--url" => options.url = Some(value()?),
            "--program" => options.program = Some(value()?),
            "--say" => options.say.push(value()?),
            engine if options.engine.is_empty() && !engine.starts_with('-') => {
                options.engine = engine.into()
            }
            _ => return Err(HELP.into()),
        }
    }
    Ok(options)
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let options = match options() {
        Ok(options) => options,
        Err(message) => {
            println!("{message}");
            return Ok(());
        }
    };
    let home = std::env::current_dir()?.join(".chameleon-test");
    let cwd = home.join("work");
    std::fs::create_dir_all(&cwd)?;

    let model = options.model;
    let (mut launch, protocol): (_, Box<dyn Protocol>) = match options.engine.as_str() {
        "claude" => (
            claude::launch(cwd, model.as_deref(), SYSTEM_PROMPT),
            Box::new(claude::Claude),
        ),
        "codex" => (
            codex::launch(cwd.clone()),
            Box::new(codex::Codex::new(cwd, model, SYSTEM_PROMPT.into())),
        ),
        "antigravity" => (acp::antigravity(cwd.clone()), Box::new(acp::Acp::new(cwd))),
        "pi" => {
            let source = match (options.provider, options.url) {
                (Some(provider), None) => pi::Source::Provider(provider),
                (None, Some(url)) => pi::Source::Endpoint {
                    url,
                    key: std::env::var("CHAMELEON_KEY").ok(),
                },
                _ => return Err("pi needs either --provider or --url".into()),
            };
            let mut launch = pi::launch(&pi::Config {
                agent_dir: home.join("pi"),
                cwd,
                source,
                model: model.ok_or("pi needs --model")?,
                system_prompt: SYSTEM_PROMPT.into(),
            })?;
            let local = PathBuf::from(".engines/node_modules/.bin/pi");
            if local.exists() {
                launch.program = std::path::absolute(local)?.display().to_string();
            }
            (launch, Box::new(pi::Pi::default()))
        }
        _ => {
            println!("{HELP}");
            return Ok(());
        }
    };
    if let Some(program) = options.program {
        launch.program = program;
    }

    let mut session = Session::start(launch, protocol).await?;
    println!("[starting {}]", options.engine);
    if !reply(&mut session, Event::Ready).await {
        session.close().await;
        return Err("the engine didn't start".into());
    }

    let mut ok = true;
    if options.say.is_empty() {
        println!("Type a message, or /quit.");
        let mut lines = BufReader::new(stdin()).lines();
        loop {
            print!("\nyou: ");
            stdout().flush()?;
            match lines.next_line().await? {
                None => break,
                Some(line) if line.trim() == "/quit" => break,
                Some(line) if line.trim().is_empty() => continue,
                Some(line) => {
                    session.prompt(&line).await;
                    reply(&mut session, Event::Done).await;
                }
            }
        }
    } else {
        for text in options.say {
            println!("\nyou: {text}");
            session.prompt(&text).await;
            ok &= reply(&mut session, Event::Done).await;
        }
    }
    session.close().await;
    if ok {
        Ok(())
    } else {
        Err("a reply failed".into())
    }
}

/// Prints events until the one we're waiting for. False if it failed.
async fn reply(session: &mut Session, wanted: Event) -> bool {
    let mut usage = None;
    if wanted == Event::Done {
        print!("agent: ");
    }
    loop {
        let _ = stdout().flush();
        let Ok(event) = tokio::time::timeout(PATIENCE, session.next()).await else {
            println!("\n[nothing for {} seconds, giving up]", PATIENCE.as_secs());
            std::process::exit(1);
        };
        match event {
            event if event == wanted => {
                println!();
                if let Some(chameleon_engine::Usage {
                    input,
                    cached,
                    output,
                }) = usage
                {
                    println!("[{input} tokens in, {cached} of them cached, {output} out]");
                }
                return true;
            }
            Event::Text(text) => print!("{text}"),
            Event::Tool(name) => println!("\n[using {name}]"),
            Event::Notice(notice) => println!("\n[{notice}]"),
            Event::Usage(latest) => usage = Some(latest),
            Event::Failed(reason) => {
                println!("\n[failed: {reason}]");
                return false;
            }
            Event::Exited(reason) => {
                println!("\n[the engine stopped: {reason}]");
                std::process::exit(1);
            }
            Event::Ready | Event::Done => {}
        }
    }
}
