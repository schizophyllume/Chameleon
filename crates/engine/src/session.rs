use crate::{Event, Launch, Protocol, Step};
use serde_json::Value;
use std::collections::VecDeque;
use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

const STDERR_LINES_KEPT: usize = 20;

/// A running engine.
pub struct Session {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<Vec<u8>>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    protocol: Box<dyn Protocol>,
    pending: VecDeque<Event>,
}

impl Session {
    pub async fn start(launch: Launch, mut protocol: Box<dyn Protocol>) -> io::Result<Self> {
        // `which` also finds the .cmd files npm makes on Windows.
        let program = which::which(&launch.program).map_err(|_| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} isn't installed", launch.program),
            )
        })?;
        let mut command = Command::new(program);
        command
            .args(&launch.args)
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
        let stdin = child.stdin.take().expect("stdin is piped");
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

        let first = protocol.start();
        let mut session = Session {
            child,
            stdin,
            lines,
            stderr,
            protocol,
            pending: VecDeque::new(),
        };
        session.apply(first).await;
        Ok(session)
    }

    pub async fn prompt(&mut self, text: &str) {
        let step = self.protocol.prompt(text);
        self.apply(step).await;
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
                    self.apply(step).await;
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
        let Session {
            mut child,
            stdin,
            lines,
            ..
        } = self;
        drop(stdin);
        drop(lines);
        if tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }

    async fn apply(&mut self, step: Step) {
        // Events first, so a failed write can't hide them.
        self.pending.extend(step.events);
        for message in step.send {
            let mut line = message.to_string().into_bytes();
            line.push(b'\n');
            if let Err(error) = self.stdin.write_all(&line).await {
                // If the engine died, `next` reports why once its output ends.
                self.pending
                    .push_back(Event::Notice(format!("couldn't send a message: {error}")));
                return;
            }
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
        Event::Exited(if details.is_empty() {
            status
        } else {
            format!("{status}\n{details}")
        })
    }
}
