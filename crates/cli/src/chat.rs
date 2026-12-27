//! Talking to an agent in the terminal.

use crate::setup::file_path;
use crate::{Result, ensure_running};
use chameleon_core::profile::Home;
use chameleon_daemon::wire::{Do, Open, Update};
use chameleon_daemon::{Connection, connect};
use std::collections::VecDeque;
use std::io::{IsTerminal, Write, stdout};
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, BufReader, stdin};

const COMMANDS: &str = "\
/give FILE  give them a file
/stop       stop what they're doing
/new        start a new chat
/reload     start their add-ons again and look for new tools and skills
/ask        ask about each thing again
/quit       leave (they keep running)";

pub async fn run(home: &Home, name: &str, say: Vec<String>) -> Result<()> {
    // Before starting anything, so a typo is a quick answer.
    home.open(name)?;
    ensure_running(home).await?;
    let mut connection = connect(home, &Open::Chat { agent: name.into() }).await?;
    let (name, chatting) = match connection.next().await? {
        Some(Update::Hello { name, chatting, .. }) => (name, chatting),
        Some(Update::Error { text }) => return Err(text.into()),
        _ => return Err("Chameleon didn't answer".into()),
    };
    let talk = Talk {
        name,
        connection,
        sent: 0,
        waiting: VecDeque::new(),
        asks: VecDeque::new(),
        usage: None,
        failed: false,
        interactive: say.is_empty(),
    };
    if say.is_empty() { talk.interactive(chatting).await } else { talk.say(say).await }
}

struct Talk {
    name: String,
    connection: Connection,
    sent: u64,
    /// IDs of messages that haven't been answered yet.
    waiting: VecDeque<String>,
    /// Questions from the agent that need a yes or no.
    asks: VecDeque<u64>,
    usage: Option<String>,
    failed: bool,
    interactive: bool,
}

impl Talk {
    async fn say(mut self, messages: Vec<String>) -> Result<()> {
        for text in messages {
            println!("\nyou: {text}");
            self.send(text, vec![]).await?;
            while !self.waiting.is_empty() {
                self.update().await?;
                // There's nobody to ask.
                while let Some(ask) = self.asks.pop_front() {
                    println!("[no: --say can't answer questions]");
                    self.connection.send(&Do::Answer { ask, allow: false, all: false }).await?;
                }
            }
        }
        if self.failed { Err("a reply failed".into()) } else { Ok(()) }
    }

    async fn interactive(mut self, chatting: bool) -> Result<()> {
        let more = if chatting { "You're back in the same chat. " } else { "" };
        println!("Talking to {}. {more}Commands:\n{COMMANDS}", self.name);
        let live = std::io::stdin().is_terminal();
        let mut lines = BufReader::new(stdin()).lines();
        let mut giving: Option<PathBuf> = None;
        self.prompt()?;
        loop {
            // Someone typing can interrupt. A script's next line waits for the reply.
            let listen = live || self.waiting.is_empty() || !self.asks.is_empty();
            tokio::select! {
                line = lines.next_line(), if listen => {
                    let Some(line) = line? else { return Ok(()) };
                    let line = line.trim();
                    if let Some(file) = giving.take() {
                        self.send(line.into(), vec![file]).await?;
                        continue;
                    }
                    if let Some(ask) = self.asks.front().copied()
                        && !line.starts_with('/')
                    {
                        let (allow, all) = match line.to_lowercase().as_str() {
                            "y" | "yes" => (true, false),
                            "all" => (true, true),
                            "n" | "no" => (false, false),
                            _ => {
                                print!("yes or no? ");
                                stdout().flush()?;
                                continue;
                            }
                        };
                        self.asks.pop_front();
                        self.connection.send(&Do::Answer { ask, allow, all }).await?;
                        continue;
                    }
                    match line {
                        "" => self.prompt()?,
                        "/quit" => return Ok(()),
                        "/stop" => self.connection.send(&Do::Interrupt).await?,
                        "/new" => {
                            self.connection.send(&Do::Fresh).await?;
                            println!("[the next message starts a new chat]");
                            self.prompt()?;
                        }
                        "/reload" => self.connection.send(&Do::Reload).await?,
                        "/ask" => {
                            self.connection.send(&Do::AskAgain).await?;
                            self.prompt()?;
                        }
                        _ if line.starts_with("/give ") => {
                            let file = file_path(&line["/give ".len()..]);
                            if file.is_file() {
                                giving = Some(std::path::absolute(file)?);
                                print!("say something with it: ");
                            } else {
                                print!("[there's no file at {}]\n\nyou: ", file.display());
                            }
                            stdout().flush()?;
                        }
                        _ if line.starts_with('/') => {
                            println!("{COMMANDS}");
                            self.prompt()?;
                        }
                        _ => self.send(line.into(), vec![]).await?,
                    }
                }
                update = self.connection.next() => {
                    self.show(update?)?;
                }
            }
        }
    }

    fn prompt(&self) -> Result<()> {
        print!("\nyou: ");
        Ok(stdout().flush()?)
    }

    async fn send(&mut self, text: String, files: Vec<PathBuf>) -> Result<()> {
        self.sent += 1;
        // Other windows could be talking to the same agent.
        let id = format!("{}-{}", std::process::id(), self.sent);
        self.waiting.push_back(id.clone());
        Ok(self.connection.send(&Do::Say { id, text, files }).await?)
    }

    async fn update(&mut self) -> Result<()> {
        let update = self.connection.next().await?;
        self.show(update)
    }

    fn show(&mut self, update: Option<Update>) -> Result<()> {
        match update.ok_or("Chameleon stopped")? {
            Update::Started { id, from, text } => {
                if !id.is_some_and(|id| self.waiting.contains(&id)) {
                    let from = if from == "you" { "another window" } else { &from };
                    println!("\n[{from}] {text}");
                }
                print!("{}: ", self.name);
            }
            Update::Text { text } => print!("{text}"),
            Update::Tool { name, on } if on.is_empty() => {
                println!("\n[using {}]", name.trim_start_matches("mcp__chameleon__"));
            }
            Update::Tool { on, .. } => println!("[on {on}]"),
            Update::Note { text } => println!("\n[{text}]"),
            Update::PickedUp => println!("\n[you're in an earlier chat now]"),
            Update::Usage { input, cached, output } => {
                let usage = format!("[{input} tokens in, {cached} of them cached, {output} out]");
                self.usage = Some(usage);
            }
            Update::Ask { ask, what, why, all } => {
                self.asks.push_back(ask);
                let why = why.map(|why| format!("\nRisky: {why}")).unwrap_or_default();
                let all = all
                    .map(|all| format!(", or all for all {all} in this chat"))
                    .unwrap_or_default();
                print!("\n{} wants to {}{why}\nyes or no{all}? ", self.name, what.trim_end());
            }
            Update::Answered { ask, allowed } => {
                // Still here if it was answered somewhere else, or not at all.
                self.asks.retain(|waiting| *waiting != ask);
                println!(
                    "[{}]",
                    match allowed {
                        Some(true) => "yes",
                        Some(false) => "no",
                        None => "no answer, so no",
                    }
                );
            }
            Update::Finished { id, problem } => {
                println!();
                if let Some(usage) = self.usage.take() {
                    println!("{usage}");
                }
                if let Some(problem) = problem {
                    println!("[failed: {problem}]");
                    self.failed = true;
                }
                self.waiting.retain(|waiting| Some(waiting) != id.as_ref());
                if self.interactive && self.waiting.is_empty() {
                    self.prompt()?;
                }
            }
            Update::Hello { .. } => {}
            Update::Ended => return Err(format!("{} isn't running any more", self.name).into()),
            Update::Error { text } => return Err(text.into()),
        }
        Ok(stdout().flush()?)
    }
}
