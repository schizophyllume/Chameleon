//! Running a command for an agent.

use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};

const LONGEST: Duration = Duration::from_secs(600);
/// The end of the output matters most, so that's the part that's kept.
const MOST_OUTPUT: usize = 30_000;

/// A command in the system's own shell. It and whatever it starts are a family of their own.
pub fn command(text: &str) -> Command {
    #[cfg(unix)]
    {
        let mut shell = Command::new("bash");
        shell.args(["-c", text]).process_group(0);
        shell
    }
    #[cfg(windows)]
    {
        const NO_WINDOW: u32 = 0x0800_0000;
        let mut shell = Command::new("powershell");
        shell.args(["-NoProfile", "-NonInteractive", "-Command", text]).creation_flags(NO_WINDOW);
        shell
    }
}

/// Runs a command and returns what it printed. `stop` ends it early, and says why.
/// Anything it started is stopped too, so nothing is left running.
pub async fn run(mut shell: Command, stop: impl Future<Output = String>) -> io::Result<String> {
    shell.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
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
        why = stop => format!("({why})"),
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
pub(crate) struct Family(Option<u32>);

impl Family {
    pub(crate) fn of(child: &Child) -> Family {
        Family(child.id())
    }
}

impl Drop for Family {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            close_family(id, true);
        }
    }
}

pub use platform::{close, close_family, family_exists};

/// Closing things fails if they've already finished, which is fine.
#[cfg(unix)]
mod platform {
    use rustix::process::{Pid, Signal};
    use rustix::process::{kill_process, kill_process_group, test_kill_process_group};

    fn signal(force: bool) -> Signal {
        if force { Signal::KILL } else { Signal::TERM }
    }

    pub fn close(id: u32, force: bool) {
        if let Some(id) = Pid::from_raw(id as i32) {
            let _ = kill_process(id, signal(force));
        }
    }

    pub fn close_family(id: u32, force: bool) {
        if let Some(id) = Pid::from_raw(id as i32) {
            let _ = kill_process_group(id, signal(force));
        }
    }

    pub fn family_exists(id: u32) -> bool {
        Pid::from_raw(id as i32).is_some_and(|id| test_kill_process_group(id).is_ok())
    }
}

#[cfg(windows)]
mod platform {
    use std::process::{Command, Stdio};

    fn taskkill(id: u32, more: &[&str], force: bool) {
        let mut command = Command::new("taskkill");
        command.args(["/PID", &id.to_string()]).args(more);
        if force {
            command.arg("/F");
        }
        let _ = command.stdout(Stdio::null()).stderr(Stdio::null()).status();
    }

    pub fn close(id: u32, force: bool) {
        taskkill(id, &[], force);
    }

    pub fn close_family(id: u32, force: bool) {
        taskkill(id, &["/T"], force);
    }

    /// Windows doesn't keep track of what a finished program started.
    pub fn family_exists(_id: u32) -> bool {
        false
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::future::{pending, ready};
    use std::path::Path;

    async fn run(
        text: &str,
        folder: &Path,
        stop: impl Future<Output = String>,
    ) -> io::Result<String> {
        let mut shell = command(text);
        shell.current_dir(folder);
        super::run(shell, stop).await
    }

    #[tokio::test]
    async fn shows_output_and_failure() {
        // On a Mac it's a link to somewhere else.
        let here = &Path::new("/tmp").canonicalize().unwrap();
        assert_eq!(run("pwd", here, pending()).await.unwrap(), format!("{}\n", here.display()));
        let failed = run("echo no >&2; exit 3", here, pending()).await.unwrap();
        assert_eq!(failed, "no\n(exit status: 3)");
        let long = run("yes | head -c 200000", here, pending()).await.unwrap();
        assert!(long.starts_with("(the first 170000 bytes") && long.len() < 31_000);
    }

    #[tokio::test]
    async fn leaves_nothing_running() {
        let marker = format!("30.{}", std::process::id());
        let command = format!("sleep {marker} & echo started");
        assert_eq!(run(&command, Path::new("/tmp"), pending()).await.unwrap(), "started\n");
        let stopped = run(
            &format!("sleep {marker}"),
            Path::new("/tmp"),
            ready("the user stopped this".into()),
        )
        .await
        .unwrap();
        assert_eq!(stopped, "(the user stopped this)");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let left = std::process::Command::new("pgrep").args(["-f", &marker]).output().unwrap();
        assert!(left.stdout.is_empty(), "still running: {left:?}");
    }
}
