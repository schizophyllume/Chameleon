use crate::{Event, Launch, Message, Protocol, Step};
use serde_json::Value;
use std::collections::VecDeque;
use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

const STDERR_LINES_KEPT: usize = 20;

/// A running engine.
pub struct Session {
    child: Child,
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
    lines: mpsc::Receiver<Vec<u8>>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    protocol: Box<dyn Protocol>,
    pending: VecDeque<Event>,
}

impl Session {
    pub async fn start(launch: Launch, mut protocol: Box<dyn Protocol>) -> io::Result<Self> {
        // `which` also finds the .cmd files npm makes on Windows.
        let program = crate::find(&launch.program).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("{} isn't installed", launch.program))
        })?;
        let mut command = Command::new(program);
        command
            .args(&launch.args)
            .env("PATH", crate::path())
            .envs(launch.env)
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for name in &launch.env_remove {
            command.env_remove(name);
        }
        let mut child = command.spawn()?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr_pipe = child.stderr.take().expect("stderr is piped");

        let (sender, lines) = mpsc::channel(256);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                match reader.read_until(b'\n', &mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if sender.send(line).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let kept = stderr.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr_pipe);
            let mut line = Vec::new();
            while matches!(reader.read_until(b'\n', &mut line).await, Ok(n) if n > 0) {
                let mut kept = kept.lock().unwrap();
                if kept.len() == STDERR_LINES_KEPT {
                    kept.pop_front();
                }
                kept.push_back(String::from_utf8_lossy(&line).trim_end().to_owned());
                line.clear();
            }
        });

        // Its own task, so dropping `next` early can't leave half a message.
        let (outgoing, mut messages) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(message) = messages.recv().await {
                // If the engine died, `next` says why once its output ends.
                if stdin.write_all(&message).await.is_err() {
                    break;
                }
            }
        });

        let first = protocol.start();
        let mut session =
            Session { child, outgoing, lines, stderr, protocol, pending: VecDeque::new() };
        session.apply(first);
        Ok(session)
    }

    pub fn prompt(&mut self, message: &Message) {
        let step = self.protocol.prompt(message);
        self.apply(step);
    }

    pub fn can_join(&self) -> bool {
        self.protocol.can_join()
    }

    pub fn can_cut(&self) -> bool {
        self.protocol.can_cut()
    }

    pub fn asks_again(&self) -> bool {
        self.protocol.asks_again()
    }

    /// See [`Protocol::join`].
    pub fn join(&mut self, message: &Message, cut: bool) {
        let step = self.protocol.join(message, cut);
        self.apply(step);
    }

    pub fn stop(&mut self) {
        let step = self.protocol.stop();
        self.apply(step);
    }

    pub fn answer(&mut self, id: &str, allow: bool) {
        let step = self.protocol.answer(id, allow);
        self.apply(step);
    }

    /// Waits for the next event. After [`Event::Exited`], it only returns that again.
    /// Dropping the future early never loses a message.
    pub async fn next(&mut self) -> Event {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return event;
            }
            let Some(line) = self.lines.recv().await else {
                return self.exit_reason().await;
            };
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            match serde_json::from_slice::<Value>(&line) {
                Ok(message) => {
                    let step = self.protocol.receive(&message);
                    self.apply(step);
                }
                Err(_) => {
                    let line = String::from_utf8_lossy(&line);
                    return Event::Notice(format!("unexpected output: {}", line.trim_end()));
                }
            }
        }
    }

    /// Asks the engine to finish, then stops it if it doesn't.
    pub async fn close(self) {
        let Session { mut child, outgoing, lines, .. } = self;
        drop(outgoing);
        drop(lines);
        if tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    }

    fn apply(&mut self, step: Step) {
        self.pending.extend(step.events);
        for message in step.send {
            let _ = self.outgoing.send(format!("{message}\n").into_bytes());
        }
    }

    async fn exit_reason(&mut self) -> Event {
        let status = match tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await {
            Ok(Ok(status)) => status.to_string(),
            Ok(Err(error)) => error.to_string(),
            Err(_) => "it closed its output but is still running".to_owned(),
        };
        let stderr = self.stderr.lock().unwrap();
        let details = stderr.iter().cloned().collect::<Vec<_>>().join("\n");
        Event::Exited(if details.is_empty() { status } else { format!("{status}\n{details}") })
    }
}
