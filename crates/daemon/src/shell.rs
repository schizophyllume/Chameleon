//! Running a command for an agent.

use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};

const LONGEST: Duration = Duration::from_secs(600);
/// The end of the output matters most, so that's the part that's kept.
const MOST_OUTPUT: usize = 30_000;

/// Runs a command and returns what it printed. `stop` ends it early.
/// Anything it started is stopped too, so nothing is left running.
pub async fn run(command: &str, folder: &Path, stop: impl Future) -> io::Result<String> {
    let mut shell = if cfg!(windows) {
        let mut shell = Command::new("powershell");
        shell.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        shell
    } else {
        let mut shell = Command::new("bash");
        shell.args(["-c", command]);
        shell
    };
    shell
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    shell.process_group(0);
    let mut child = shell.spawn()?;
    let family = Family::of(&child);

    let output = Arc::new(Mutex::new(Output::default()));
    let mut readers = tokio::task::JoinSet::new();
    readers.spawn(collect(child.stdout.take().expect("stdout is piped"), output.clone()));
    readers.spawn(collect(child.stderr.take().expect("stderr is piped"), output.clone()));

    let ending = tokio::select! {
        status = child.wait() => {
            let status = status?;
            if status.success() { String::new() } else { format!("({status})") }
        }
        _ = tokio::time::sleep(LONGEST) => {
            format!("(stopped after {} minutes)", LONGEST.as_secs() / 60)
        }
        _ = stop => "(the user stopped this)".into(),
    };
    drop(family);
    // The last of the output may still be on its way.
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        while readers.join_next().await.is_some() {}
    })
    .await;

    let mut text = output.lock().unwrap().text();
    if !ending.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&ending);
    }
    Ok(if text.is_empty() { "(it worked, and printed nothing)".into() } else { text })
}

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    dropped: usize,
}

impl Output {
    fn add(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
        // Only trims now and then, so long output isn't slow.
        if self.bytes.len() > MOST_OUTPUT * 2 {
            self.trim();
        }
    }

    fn trim(&mut self) {
        let extra = self.bytes.len().saturating_sub(MOST_OUTPUT);
        self.bytes.drain(..extra);
        self.dropped += extra;
    }

    fn text(&mut self) -> String {
        self.trim();
        let text = String::from_utf8_lossy(&self.bytes);
        match self.dropped {
            0 => text.into_owned(),
            dropped => format!("(the first {dropped} bytes are left out)\n{text}"),
        }
    }
}

async fn collect(mut pipe: impl AsyncRead + Unpin, output: Arc<Mutex<Output>>) {
    let mut buffer = [0; 8192];
    while let Ok(count @ 1..) = pipe.read(&mut buffer).await {
        output.lock().unwrap().add(&buffer[..count]);
    }
}

/// A command and everything it started. Dropping this stops them all.
struct Family(Option<u32>);

impl Family {
    fn of(child: &Child) -> Family {
        Family(child.id())
    }
}

impl Drop for Family {
    #[cfg(unix)]
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, kill_process_group};
        if let Some(group) = self.0.and_then(|id| Pid::from_raw(id as i32)) {
            // Fails if they've all finished, which is fine.
            let _ = kill_process_group(group, Signal::KILL);
        }
    }

    #[cfg(windows)]
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            let _ = std::process::Command::new("taskkill")
                .args(["/T", "/F", "/PID", &id.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::future::{pending, ready};

    #[tokio::test]
    async fn shows_output_and_failure() {
        let here = Path::new("/tmp");
        assert_eq!(run("pwd", here, pending::<()>()).await.unwrap(), "/tmp\n");
        let failed = run("echo no >&2; exit 3", here, pending::<()>()).await.unwrap();
        assert_eq!(failed, "no\n(exit status: 3)");
        let long = run("yes | head -c 200000", here, pending::<()>()).await.unwrap();
        assert!(long.starts_with("(the first 170000 bytes") && long.len() < 31_000);
    }

    #[tokio::test]
    async fn leaves_nothing_running() {
        let marker = format!("30.{}", std::process::id());
        let command = format!("sleep {marker} & echo started");
        assert_eq!(run(&command, Path::new("/tmp"), pending::<()>()).await.unwrap(), "started\n");
        let stopped = run(&format!("sleep {marker}"), Path::new("/tmp"), ready(())).await.unwrap();
        assert_eq!(stopped, "(the user stopped this)");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let left = std::process::Command::new("pgrep").args(["-f", &marker]).output().unwrap();
        assert!(left.stdout.is_empty(), "still running: {left:?}");
    }
}
