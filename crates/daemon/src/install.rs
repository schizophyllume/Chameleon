//! Getting what an agent needs onto this computer: engines, from the people who make them, and
//! a container program.

use crate::agent::own_pi;
use crate::container;
use crate::shell;
use chameleon_core::access::Access;
use chameleon_core::files::invalid;
use chameleon_core::profile::Home;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use std::{fs, io};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

const LONGEST: Duration = Duration::from_secs(20 * 60);
const PI: &str = "https://api.github.com/repos/earendil-works/pi/releases/latest";

/// Something that can be installed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Claude,
    Codex,
    Antigravity,
    /// Runs API keys and local models.
    Pi,
    /// Podman or Docker, and the image commands run in.
    Container,
}

impl Part {
    /// By its own name, or an engine's `kind` in `profile.toml`.
    pub fn named(name: &str) -> Option<Part> {
        Some(match name {
            "claude" => Part::Claude,
            "codex" => Part::Codex,
            "antigravity" => Part::Antigravity,
            "pi" | "provider" | "endpoint" => Part::Pi,
            "container" => Part::Container,
            _ => return None,
        })
    }
}

/// What's left to do before a part works.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Need {
    Install { from: String, to: String },
    SignIn,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Progress {
    Bytes {
        done: u64,
        total: u64,
    },
    /// The last thing the installer said.
    Said {
        text: String,
    },
}

pub type Tell = mpsc::UnboundedSender<Progress>;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Newer {
    pub installed: String,
    pub newest: String,
}

/// None if it's ready. Antigravity only signs in from its own screen in a terminal.
pub async fn need(home: &Home, part: Part) -> io::Result<Option<Need>> {
    let install =
        |from: &str, to: &str| Ok(Some(Need::Install { from: from.into(), to: to.into() }));
    let bin = if cfg!(windows) { "your user folder" } else { "~/.local/bin" };
    match part {
        Part::Claude if !installed("claude") => install("claude.ai", bin),
        Part::Codex if !installed("codex") => install("chatgpt.com", bin),
        Part::Antigravity if !installed("agy") => install("antigravity.google", bin),
        Part::Pi if own_pi(home).is_none() && !installed("pi") => {
            install("github.com/earendil-works/pi", &short(&home.path().join("engines")))
        }
        Part::Container => match container::runtime() {
            None => match package_manager() {
                Some((manager, _)) => install(manager, "your system. It asks for your password"),
                None => Err(invalid(NO_CONTAINERS)),
            },
            Some(program) if !container::has_image(program, &Access::default()).await => {
                install("docker.io (Debian)", program)
            }
            Some(_) => Ok(None),
        },
        Part::Claude if !succeeds("claude", &["auth", "status"]).await => Ok(Some(Need::SignIn)),
        Part::Codex if !succeeds("codex", &["login", "status"]).await => Ok(Some(Need::SignIn)),
        _ => Ok(None),
    }
}

/// With `~` for the user's folder.
fn short(path: &Path) -> String {
    let home = std::env::home_dir();
    match home.and_then(|home| Some(path.strip_prefix(home).ok()?.to_owned())) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

pub async fn install(home: &Home, part: Part, tell: Tell) -> io::Result<()> {
    match part {
        Part::Claude => script("https://claude.ai/install", "", &tell).await,
        Part::Codex => {
            script("https://chatgpt.com/codex/install", "CODEX_NON_INTERACTIVE=1", &tell).await
        }
        Part::Antigravity => script("https://antigravity.google/cli/install", "", &tell).await,
        Part::Pi => {
            let home = home.clone();
            let work = move || pi(&home, &tell);
            tokio::task::spawn_blocking(work).await.map_err(io::Error::other)?
        }
        Part::Container => {
            if container::runtime().is_none() {
                let (manager, args) = package_manager().ok_or_else(|| invalid(NO_CONTAINERS))?;
                let mut command = Command::new("pkexec");
                command.arg(manager).args(args).arg("podman");
                run(command, &tell).await?;
            }
            let program = container::runtime().ok_or_else(|| invalid("that didn't work"))?;
            let mut pull = Command::new(program);
            pull.args(["pull", Access::default().image()]);
            run(pull, &tell).await
        }
    }
}

/// Installs the vault, or takes it off with every key in it. The system asks for an admin's
/// password.
pub async fn vault(install: bool, tell: Tell) -> io::Result<()> {
    let own = std::env::current_exe()?;
    let program = own.with_file_name(chameleon_vault::PROGRAM);
    if !program.is_file() {
        return Err(invalid(format!("{} isn't there. Build Chameleon again", program.display())));
    }
    let step = if install { "install" } else { "remove" };
    let Some(pkexec) = chameleon_engine::find("pkexec") else {
        let program = program.display();
        return Err(invalid(format!("run this in a terminal: sudo '{program}' {step}")));
    };
    let mut command = Command::new(pkexec);
    command.arg(program).arg(step);
    run(command, &tell).await
}

/// Opens the program's own sign-in. Chameleon never sees the login.
pub async fn sign_in(part: Part, tell: Tell) -> io::Result<()> {
    let (name, args): (_, &[&str]) = match part {
        Part::Claude => ("claude", &["auth", "login"]),
        Part::Codex => ("codex", &["login"]),
        _ => return Err(invalid("there's no sign-in for that")),
    };
    let mut command = Command::new(find(name)?);
    command.args(args);
    run(command, &tell).await
}

/// The program, and where its makers say what the newest version is. Pi isn't checked.
fn released(part: Part) -> Option<(&'static str, String)> {
    let npm = |package: &str| format!("https://registry.npmjs.org/{package}/latest");
    Some(match part {
        Part::Claude => ("claude", npm("@anthropic-ai/claude-code")),
        Part::Codex => ("codex", npm("@openai/codex")),
        Part::Antigravity => {
            // From Google's own install script.
            let system = system();
            let kind = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
            let base = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app";
            ("agy", format!("{base}/manifests/{system}_{kind}.json"))
        }
        Part::Pi | Part::Container => return None,
    })
}

/// What the engines' makers call this system.
fn system() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// Whether the engine's makers have a newer one.
pub async fn newer(part: Part) -> io::Result<Option<Newer>> {
    let Some((name, address)) = released(part) else { return Ok(None) };
    let said = quiet(find(name)?).arg("--version").output().await?;
    let installed = version(&String::from_utf8_lossy(&said.stdout));
    let latest = tokio::task::spawn_blocking(move || get_json(&address));
    let latest = latest.await.map_err(io::Error::other)??;
    let newest = version(latest["version"].as_str().unwrap_or_default());
    Ok(match (installed, newest) {
        (Some(installed), Some(newest)) if installed < newest => {
            let say = |[a, b, c]: [u64; 3]| format!("{a}.{b}.{c}");
            Some(Newer { installed: say(installed), newest: say(newest) })
        }
        _ => None,
    })
}

/// Runs the engine's own updater.
pub async fn update(part: Part, tell: Tell) -> io::Result<()> {
    let (name, _) = released(part).ok_or_else(|| invalid("that can't be updated here"))?;
    let mut command = Command::new(find(name)?);
    command.arg("update");
    run(command, &tell).await
}

/// The first version number in some text.
fn version(text: &str) -> Option<[u64; 3]> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.').find_map(|word| {
        let numbers: Option<Vec<u64>> = word.split('.').map(|part| part.parse().ok()).collect();
        numbers?.try_into().ok()
    })
}

const NO_CONTAINERS: &str = if cfg!(target_os = "macos") {
    "install Docker or Podman, open it once, then come back"
} else {
    "install Podman or Docker, then come back"
};

fn installed(name: &str) -> bool {
    chameleon_engine::is_installed(name)
}

fn find(name: &str) -> io::Result<std::path::PathBuf> {
    chameleon_engine::find(name).ok_or_else(|| invalid(format!("{name} isn't installed")))
}

fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).env("PATH", chameleon_engine::path()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // No console window.
    command
}

async fn succeeds(name: &str, args: &[&str]) -> bool {
    let Ok(program) = find(name) else { return false };
    quiet(program).args(args).output().await.is_ok_and(|output| output.status.success())
}

/// Linux package managers that can add Podman, and how to do it without being asked anything.
fn package_manager() -> Option<(&'static str, &'static [&'static str])> {
    const KNOWN: [(&str, &[&str]); 4] = [
        ("pacman", &["-S", "--noconfirm", "--needed"]),
        ("apt-get", &["install", "-y"]),
        ("dnf", &["install", "-y"]),
        ("zypper", &["--non-interactive", "install"]),
    ];
    if !installed("pkexec") {
        return None;
    }
    KNOWN.into_iter().find(|(name, _)| installed(name))
}

/// Runs an official install script, the way its makers say to.
async fn script(address: &str, env: &str, tell: &Tell) -> io::Result<()> {
    let text = if cfg!(windows) {
        let env = env.split_once('=').map(|(name, value)| format!("$env:{name}='{value}'; "));
        format!("{}irm {address}.ps1 | iex", env.unwrap_or_default())
    } else {
        format!("set -o pipefail; curl -fsSL {address}.sh | {env} bash")
    };
    run(shell::command(&text), tell).await
}

/// Runs something to its end, passing on what it says.
async fn run(mut command: Command, tell: &Tell) -> io::Result<()> {
    // Open, because a program that signs someone in can give up when there's nobody to type.
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command.env("PATH", chameleon_engine::path()).kill_on_drop(true);
    let mut child = command.spawn()?;
    let _open = child.stdin.take();
    let mut readers = tokio::task::JoinSet::new();
    readers.spawn(pass_on(child.stdout.take().expect("stdout is piped"), tell.clone()));
    readers.spawn(pass_on(child.stderr.take().expect("stderr is piped"), tell.clone()));
    let status = tokio::time::timeout(LONGEST, child.wait())
        .await
        .map_err(|_| io::Error::other("it took too long"))??;
    let mut last = String::new();
    // Something it left running can keep these open.
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        while let Some(Ok(said)) = readers.join_next().await {
            last = said.or_else(|| Some(std::mem::take(&mut last))).unwrap_or_default();
        }
    })
    .await;
    match status.success() {
        true => Ok(()),
        false if last.is_empty() => Err(io::Error::other(status.to_string())),
        false => Err(io::Error::other(last)),
    }
}

/// Returns the last thing it said.
async fn pass_on(pipe: impl AsyncRead + Unpin, tell: Tell) -> Option<String> {
    let mut lines = BufReader::new(pipe).split(b'\n');
    let mut last = None;
    while let Ok(Some(line)) = lines.next_segment().await {
        let text = plain(&String::from_utf8_lossy(&line));
        if !text.is_empty() {
            let _ = tell.send(Progress::Said { text: text.clone() });
            last = Some(text);
        }
    }
    last
}

/// Without colours. Of a line that was drawn over, only the last version counts.
fn plain(line: &str) -> String {
    let line = line.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default();
    let mut text = String::new();
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '\u{1b}' => {
                if letters.next() == Some('[') {
                    letters.by_ref().find(|c| c.is_ascii_alphabetic());
                }
            }
            letter if letter.is_control() => {}
            letter => text.push(letter),
        }
    }
    text.trim().into()
}

fn agent() -> ureq::Agent {
    let connect = Some(Duration::from_secs(20));
    ureq::Agent::config_builder().timeout_connect(connect).user_agent("chameleon").build().into()
}

fn get_json(address: &str) -> io::Result<Value> {
    let answer = agent().get(address).call().and_then(|mut answer| answer.body_mut().read_json());
    answer.map_err(|error| io::Error::other(format!("{address}: {error}")))
}

/// pi's own build, which needs nothing else installed.
fn pi(home: &Home, tell: &Tell) -> io::Result<()> {
    let system = system();
    let kind = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let ending = if cfg!(windows) { "zip" } else { "tar.gz" };
    let name = format!("pi-{system}-{kind}.{ending}");
    let release = get_json(PI)?;
    let files = release["assets"].as_array().into_iter().flatten();
    let file = files.into_iter().find(|file| file["name"] == *name);
    let file = file.ok_or_else(|| invalid(format!("pi doesn't have a {name}")))?;
    let digest = file["digest"].as_str().and_then(|digest| digest.strip_prefix("sha256:"));
    let (Some(address), Some(digest)) = (file["browser_download_url"].as_str(), digest) else {
        return Err(invalid("pi's release list has changed"));
    };

    let engines = home.path().join("engines");
    let new = engines.join("pi.new");
    if new.exists() {
        fs::remove_dir_all(&new)?;
    }
    fs::create_dir_all(&new)?;
    let result = download(address, digest, &new.join(&name), tell).and_then(|()| {
        // Windows has this too, and there it also opens zip files.
        let mut tar = std::process::Command::new("tar");
        let unpacked = tar.arg("-xf").arg(&name).current_dir(&new).output()?;
        if !unpacked.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&unpacked.stderr).into_owned()));
        }
        let old = engines.join("pi");
        if old.exists() {
            fs::remove_dir_all(&old)?;
        }
        fs::rename(new.join("pi"), old)
    });
    let _ = fs::remove_dir_all(&new);
    result
}

fn download(address: &str, digest: &str, to: &Path, tell: &Tell) -> io::Result<()> {
    let explain = |error: ureq::Error| io::Error::other(format!("{address}: {error}"));
    let mut answer = agent().get(address).call().map_err(explain)?;
    let total = answer.body().content_length().unwrap_or(0);
    let mut from = answer.body_mut().as_reader();
    let mut file = fs::File::create(to)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 256 * 1024];
    let mut done = 0;
    loop {
        let count = from.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])?;
        hash.update(&buffer[..count]);
        done += count as u64;
        let _ = tell.send(Progress::Bytes { done, total });
    }
    let found: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    match found == digest {
        true => Ok(()),
        false => Err(io::Error::other("the download is damaged; try again")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_versions() {
        assert_eq!(version("2.1.322 (Claude Code)"), Some([2, 1, 322]));
        assert_eq!(version("codex-cli 0.162.1"), Some([0, 162, 1]));
        assert_eq!(version("unknown"), None);
        assert!(version("0.179.0") > version("0.99.9"));
    }

    #[test]
    fn shows_plain_words() {
        assert_eq!(plain("\u{1b}[32m✔\u{1b}[0m Done\r"), "✔ Done");
        assert_eq!(plain("10%\r55%\r100%"), "100%");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn passes_on_what_an_installer_says() {
        let (tell, mut told) = mpsc::unbounded_channel();
        run(shell::command("echo one; echo two"), &tell).await.unwrap();
        assert_eq!(told.recv().await, Some(Progress::Said { text: "one".into() }));
        let failed = run(shell::command("echo no space >&2; exit 1"), &tell).await;
        assert_eq!(failed.unwrap_err().to_string(), "no space");
    }

    #[tokio::test]
    #[ignore = "downloads pi"]
    async fn installs_pi() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path());
        let (tell, mut told) = mpsc::unbounded_channel();
        install(&home, Part::Pi, tell).await.unwrap();
        let mut last = None;
        while let Some(progress) = told.recv().await {
            last = Some(progress);
        }
        assert!(matches!(last, Some(Progress::Bytes { done, total }) if done == total));
        assert!(own_pi(&home).is_some());
        assert_eq!(need(&home, Part::Pi).await.unwrap(), None);
    }
}
