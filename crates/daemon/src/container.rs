//! Running an agent's commands in a Podman or Docker container.
//!
//! The container only runs while a command does, so nothing is ever left going. It's kept, so
//! what they install stays, until their folders or image change.

use crate::shell;
use chameleon_core::access::Access;
use chameleon_core::files::invalid;
use chameleon_core::instructions::HOME;
use chameleon_core::profile::Profile;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::process::Stdio;
use std::{fs, io};
use tokio::process::Command;
use tokio::sync::Mutex;

/// Which program makes containers here. Podman first, because it doesn't need root.
pub fn runtime() -> Option<&'static str> {
    ["podman", "docker"].into_iter().find(|program| chameleon_engine::is_installed(program))
}

/// How many of an agent's commands are running.
#[derive(Default)]
pub struct Container(Mutex<usize>);

impl Container {
    pub async fn run(
        &self,
        profile: &Profile,
        received: &Path,
        command: &str,
        keys: &[(String, String)],
        stop: impl Future<Output = String>,
    ) -> io::Result<String> {
        let program = runtime()
            .ok_or_else(|| invalid("commands run in a container, which needs Podman or Docker"))?;
        let access = &profile.settings.access;
        let setup = Setup::new(program, profile, received).await?;
        {
            let mut running = self.0.lock().await;
            if *running == 0 {
                setup.start().await?;
            }
            *running += 1;
        }
        let mut exec = quiet(program);
        #[cfg(unix)]
        exec.process_group(0);
        let folder = access.all().next().map_or(HOME.into(), |folder| inside(folder));
        exec.args(["exec", "--workdir", &folder]);
        for (name, key) in keys {
            // Only by name, because anyone can see what a program was started with.
            exec.env(name, key).args(["--env", name]);
        }
        exec.args([&setup.name, "bash", "-c", command]);
        let result = shell::run(exec, stop).await;
        let mut running = self.0.lock().await;
        *running -= 1;
        if *running == 0 {
            // Stopping the command here wouldn't stop it in there.
            ask(program, &["kill", &setup.name]).await?;
        }
        result
    }
}

struct Setup {
    program: &'static str,
    name: String,
    /// Everything for `create`, after the name.
    args: Vec<String>,
    /// Changes when `args` do.
    version: String,
}

impl Setup {
    async fn new(program: &'static str, profile: &Profile, received: &Path) -> io::Result<Setup> {
        let home = profile.folder.join("home");
        fs::create_dir_all(&home)?;
        let mut args: Vec<String> = [
            "--init",
            "--security-opt=no-new-privileges",
            // Otherwise SELinux keeps the user's folders out.
            "--security-opt=label=disable",
            &format!("--env=HOME={HOME}"),
        ]
        .map(String::from)
        .to_vec();
        if let Some(user) = user(program).await? {
            args.push(format!("--user={user}"));
        }
        args.push(mount(&home, HOME, false));
        args.push(mount(received, "/received", true));
        for folder in profile.settings.access.all() {
            args.push(mount(folder, &inside(folder), false));
        }
        args.push(profile.settings.access.image().into());
        args.extend(["sleep", "infinity"].map(String::from));
        let mut hasher = DefaultHasher::new();
        args.hash(&mut hasher);
        let version = format!("{:016x}", hasher.finish());
        Ok(Setup { program, name: name(profile), args, version })
    }

    async fn start(&self) -> io::Result<()> {
        let label = "{{index .Config.Labels \"chameleon\"}}";
        let inspect = ["container", "inspect", "--format", label, &self.name];
        if ask(self.program, &inspect).await.ok().as_ref() != Some(&self.version) {
            ask(self.program, &["rm", "--force", &self.name]).await?;
            let label = format!("--label=chameleon={}", self.version);
            let mut create = vec!["create", "--name", &self.name, &label];
            create.extend(self.args.iter().map(String::as_str));
            ask(self.program, &create).await?;
        }
        ask(self.program, &["start", &self.name]).await.map(drop)
    }
}

/// Removes an agent's container, if they ever had one.
pub(crate) async fn remove(profile: &Profile) -> io::Result<()> {
    match runtime() {
        Some(program) if profile.folder.join("home").exists() => {
            ask(program, &["rm", "--force", &name(profile)]).await.map(drop)
        }
        _ => Ok(()),
    }
}

/// Has the whole path in it, so two Chameleon folders with a Fern each don't share one.
pub(crate) fn name(profile: &Profile) -> String {
    let mut hasher = DefaultHasher::new();
    profile.folder.hash(&mut hasher);
    format!("chameleon-{}-{:08x}", profile.id(), hasher.finish() as u32)
}

/// Who to be in the container. With Podman, its root is the user outside, so files stay theirs.
/// Docker's root is the real one, unless Docker is rootless or in a virtual machine.
async fn user(program: &str) -> io::Result<Option<String>> {
    #[cfg(target_os = "linux")]
    if program == "docker" {
        let options = ask(program, &["info", "--format", "{{.SecurityOptions}}"]).await?;
        if !options.contains("rootless") {
            use rustix::process::{getgid, getuid};
            return Ok(Some(format!("{}:{}", getuid().as_raw(), getgid().as_raw())));
        }
    }
    let _ = program;
    Ok(None)
}

/// Where a folder is in the container: the same place, or `/c/a` for `C:\a`.
fn inside(folder: &Path) -> String {
    let path = folder.display().to_string();
    match path.split_once(':') {
        Some((drive, rest)) if cfg!(windows) && drive.len() == 1 => {
            format!("/{}{}", drive.to_lowercase(), rest.replace('\\', "/"))
        }
        _ => path,
    }
}

fn mount(from: &Path, to: &str, read_only: bool) -> String {
    // It's read as a line of CSV.
    let part = |name: &str, value: &str| match value.contains([',', '"']) {
        true => format!("\"{name}={}\"", value.replace('"', "\"\"")),
        false => format!("{name}={value}"),
    };
    let from = part("source", &from.display().to_string());
    let more = if read_only { ",readonly" } else { "" };
    format!("--mount=type=bind,{from},{}{more}", part("target", to))
}

fn quiet(program: &str) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // No console window.
    command
}

/// What it printed, or an error with what it said was wrong.
async fn ask(program: &str, args: &[&str]) -> io::Result<String> {
    let output = quiet(program).args(args).output().await?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().into());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(format!("{program}: {}", error.trim())))
}

pub(crate) async fn has_image(program: &str, access: &Access) -> bool {
    ask(program, &["image", "inspect", access.image()]).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounts_odd_names() {
        let plain = mount(Path::new("/a b"), "/a b", true);
        assert_eq!(plain, "--mount=type=bind,source=/a b,target=/a b,readonly");
        let odd = mount(Path::new("/a,\"b"), "/x", false);
        assert_eq!(odd, "--mount=type=bind,\"source=/a,\"\"b\",target=/x");
    }
}
