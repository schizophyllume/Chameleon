//! Starting Chameleon when the user logs in, with whatever their system uses for that.
//!
//! It always runs as the user, never as a system service: it needs their keyring and the
//! logins of their engines.

use crate::Result;
use chameleon_core::profile::Home;
use std::fs;
use std::process::{Command, Stdio};

/// Runs a command, showing nothing unless it fails.
fn run(command: &[&str]) -> Result<()> {
    let output = Command::new(command[0]).args(&command[1..]).stdin(Stdio::null()).output();
    let output = output.map_err(|error| format!("couldn't run {}: {error}", command[0]))?;
    if output.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(format!("{} failed: {why}", command.join(" ")).into())
}

/// Starts Chameleon through the service if there is one, or on its own.
pub fn start(home: &Home) -> Result<()> {
    match platform::installed(home) {
        Some(manager) => manager.start(home),
        None => launch(home),
    }
}

pub fn installed(home: &Home) -> bool {
    platform::installed(home).is_some()
}

/// Starts Chameleon in the background, apart from this terminal.
fn launch(home: &Home) -> Result<()> {
    let path = home.run().join("daemon.log");
    // Kept across restarts, because the reason for one is often at the end.
    if fs::metadata(&path).is_ok_and(|log| log.len() > 1_000_000) {
        fs::remove_file(&path)?;
    }
    let log = fs::File::options().create(true).append(true).open(path)?;
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("daemon").arg(home.path());
    command.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    {
        const NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut command, NO_WINDOW);
    }
    command.spawn()?;
    Ok(())
}

/// False if there's no service, so Chameleon has to be asked directly.
pub fn stop(home: &Home) -> Result<bool> {
    platform::installed(home).map_or(Ok(false), |manager| manager.stop())
}

pub fn install(home: &Home) -> Result<()> {
    home.prepare()?;
    let manager = platform::detect()?;
    manager.install(home)?;
    println!("Chameleon will start when you log in, using {}.", manager.name());
    Ok(())
}

pub fn remove() -> Result<()> {
    let home = Home::find()?;
    let Some(manager) = platform::installed(&home) else {
        println!("Chameleon isn't set to start when you log in.");
        return Ok(());
    };
    manager.remove(&home)?;
    println!("Chameleon won't start when you log in any more.");
    Ok(())
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Manager {
        Systemd,
        OpenRc,
        Dinit,
        /// Runit has no user services of its own. Turnstile adds them.
        Runit,
        /// Works with any init system, but only starts Chameleon: it won't restart it.
        Desktop,
    }

    const ALL: [Manager; 5] =
        [Manager::Systemd, Manager::OpenRc, Manager::Dinit, Manager::Runit, Manager::Desktop];

    fn config() -> Result<PathBuf> {
        if let Some(folder) =
            std::env::var_os("XDG_CONFIG_HOME").filter(|folder| !folder.is_empty())
        {
            return Ok(folder.into());
        }
        Ok(std::env::home_dir().ok_or("can't find your home folder")?.join(".config"))
    }

    /// The first one that's running for this user.
    pub fn detect() -> Result<Manager> {
        let desktop = std::env::var_os("XDG_CURRENT_DESKTOP").is_some();
        for manager in ALL {
            let found = match manager {
                Manager::Systemd => run(&["systemctl", "--user", "show-environment"]).is_ok(),
                Manager::OpenRc => run(&["rc-status", "--user"]).is_ok(),
                Manager::Dinit => run(&["dinitctl", "--user", "list"]).is_ok(),
                Manager::Runit => which::which("sv").is_ok() && config()?.join("service").is_dir(),
                Manager::Desktop => desktop,
            };
            if found {
                return Ok(manager);
            }
        }
        Err("couldn't find a way to start things when you log in. Have your system run \
             \"chameleon daemon\" as your user"
            .into())
    }

    /// The one that was installed for this home folder.
    pub fn installed(home: &Home) -> Option<Manager> {
        let ours = script(home).display().to_string();
        ALL.into_iter().find(|manager| {
            let file = manager.file().and_then(|file| Ok(fs::read_to_string(file)?));
            file.is_ok_and(|contents| contents.contains(&ours))
        })
    }

    /// Every manager runs this same script, so only one place deals with the environment.
    fn script(home: &Home) -> PathBuf {
        home.path().join("start.sh")
    }

    fn quote(text: &str) -> String {
        format!("'{}'", text.replace('\'', r"'\''"))
    }

    fn write_executable(path: &PathBuf, contents: &str) -> Result<()> {
        fs::write(path, contents)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    impl Manager {
        pub fn name(self) -> &'static str {
            match self {
                Manager::Systemd => "systemd",
                Manager::OpenRc => "OpenRC",
                Manager::Dinit => "dinit",
                Manager::Runit => "runit",
                Manager::Desktop => "your desktop's autostart",
            }
        }

        fn file(self) -> Result<PathBuf> {
            Ok(config()?.join(match self {
                Manager::Systemd => "systemd/user/chameleon.service",
                Manager::OpenRc => "rc/init.d/chameleon",
                Manager::Dinit => "dinit.d/chameleon",
                Manager::Runit => "service/chameleon/run",
                Manager::Desktop => "autostart/chameleon.desktop",
            }))
        }

        pub(super) fn contents(self, script: &str) -> Result<String> {
            Ok(match self {
                Manager::Systemd => format!(
                    "[Unit]\nDescription=Chameleon agents\n\n\
                     [Service]\nExecStart=/bin/sh \"{script}\"\nRestart=on-failure\nRestartSec=5\n\
                     # Leaves the programs you turned on alone. Chameleon closes its own.\n\
                     KillMode=process\n\n\
                     [Install]\nWantedBy=default.target\n"
                ),
                Manager::OpenRc => {
                    let runner = which::which("openrc-run")
                        .or_else(|_| which::which("/sbin/openrc-run"))
                        .unwrap_or_else(|_| "/sbin/openrc-run".into());
                    format!(
                        "#!{}\n\nname=\"Chameleon\"\ndescription=\"Chameleon agents\"\n\
                         supervisor=\"supervise-daemon\"\ncommand=\"/bin/sh\"\n\
                         command_args=\"{script}\"\nrespawn_delay=5\n",
                        runner.display()
                    )
                }
                Manager::Dinit => format!(
                    "type = process\ncommand = /bin/sh \"{script}\"\nrestart = on-failure\n\
                     restart-delay = 5\n"
                ),
                Manager::Runit => format!("#!/bin/sh\nexec 2>&1\nexec /bin/sh \"{script}\"\n"),
                Manager::Desktop => format!(
                    "[Desktop Entry]\nType=Application\nName=Chameleon\n\
                     Comment=Keeps your agents running\nExec=/bin/sh \"{script}\"\n\
                     Terminal=false\nNoDisplay=true\n"
                ),
            })
        }

        pub fn install(self, home: &Home) -> Result<()> {
            let script = script(home);
            let text = script.display().to_string();
            // Each manager has its own idea of quoting. None of them mind these.
            let plain = |c: char| c.is_alphanumeric() || "/._-".contains(c);
            let allowed = |c: char| plain(c) || (c == ' ' && self != Manager::OpenRc);
            if !text.chars().all(allowed) {
                return Err(format!("{} can't use a folder called {text}", self.name()).into());
            }
            // Login services often miss folders like ~/.local/bin, where engines live.
            let path = std::env::var("PATH").unwrap_or_default();
            write_executable(
                &script,
                &format!(
                    "#!/bin/sh\n# Made by: chameleon service install\nexport PATH={}\n\
                     exec {} daemon {}\n",
                    quote(&path),
                    quote(&std::env::current_exe()?.display().to_string()),
                    quote(&home.path().display().to_string())
                ),
            )?;
            // One that was started by hand would be in the way.
            let _ = Command::new(std::env::current_exe()?)
                .arg("stop")
                .env("CHAMELEON_HOME", home.path())
                .output();

            let file = self.file()?;
            fs::create_dir_all(file.parent().ok_or("that folder doesn't work")?)?;
            write_executable(&file, &self.contents(&text)?)?;
            match self {
                Manager::Systemd => {
                    // Nothing here should be executable, and systemd says so.
                    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
                    run(&["systemctl", "--user", "daemon-reload"])?;
                    run(&["systemctl", "--user", "enable", "chameleon.service"])?;
                }
                Manager::OpenRc => run(&["rc-update", "--user", "add", "chameleon", "default"])?,
                Manager::Dinit => run(&["dinitctl", "--user", "enable", "chameleon"])?,
                Manager::Runit | Manager::Desktop => {}
            }
            self.start(home)
        }

        pub fn start(self, home: &Home) -> Result<()> {
            match self {
                Manager::Systemd => run(&["systemctl", "--user", "start", "chameleon.service"]),
                Manager::OpenRc => run(&["rc-service", "--user", "chameleon", "start"]),
                Manager::Dinit => run(&["dinitctl", "--user", "start", "chameleon"]),
                Manager::Runit => {
                    let folder = config()?.join("service/chameleon");
                    // A new one is picked up within a few seconds, and starts by itself.
                    match folder.join("supervise").exists() {
                        true => run(&["sv", "up", &folder.display().to_string()]),
                        false => Ok(()),
                    }
                }
                Manager::Desktop => launch(home),
            }
        }

        pub fn stop(self) -> Result<bool> {
            match self {
                Manager::Systemd => run(&["systemctl", "--user", "stop", "chameleon.service"])?,
                Manager::OpenRc => run(&["rc-service", "--user", "chameleon", "stop"])?,
                Manager::Dinit => run(&["dinitctl", "--user", "stop", "chameleon"])?,
                Manager::Runit => {
                    let folder = config()?.join("service/chameleon");
                    run(&["sv", "down", &folder.display().to_string()])?;
                }
                Manager::Desktop => return Ok(false),
            }
            Ok(true)
        }

        pub fn remove(self, home: &Home) -> Result<()> {
            // It may already be stopped.
            let _ = Command::new(std::env::current_exe()?)
                .arg("stop")
                .env("CHAMELEON_HOME", home.path())
                .output();
            match self {
                Manager::Systemd => run(&["systemctl", "--user", "disable", "chameleon.service"])?,
                Manager::OpenRc => run(&["rc-update", "--user", "del", "chameleon", "default"])?,
                Manager::Dinit => run(&["dinitctl", "--user", "disable", "chameleon"])?,
                Manager::Runit | Manager::Desktop => {}
            }
            let file = self.file()?;
            match self {
                // Runit keeps its own files next to the script.
                Manager::Runit => fs::remove_dir_all(file.parent().ok_or("no folder")?)?,
                _ => fs::remove_file(file)?,
            }
            if self == Manager::Systemd {
                run(&["systemctl", "--user", "daemon-reload"])?;
            }
            fs::remove_file(script(home))?;
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn every_file_names_the_script() {
            for manager in ALL {
                let contents = manager.contents("/home/a/chameleon/start.sh").unwrap();
                assert!(contents.contains("/home/a/chameleon/start.sh"), "{manager:?}");
            }
        }

        #[test]
        fn quotes_for_the_shell() {
            assert_eq!(quote("/a b/it's"), r"'/a b/it'\''s'");
        }
    }
}

/// Windows services run apart from the user's login, where the keyring and the engines'
/// logins don't work. So this is a plain startup entry, which also needs no admin rights.
#[cfg(windows)]
mod platform {
    use super::*;

    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    pub struct Manager;

    pub fn detect() -> Result<Manager> {
        Ok(Manager)
    }

    pub fn installed(home: &Home) -> Option<Manager> {
        let output = Command::new("reg").args(["query", KEY, "/v", "Chameleon"]).output().ok()?;
        let ours = home.path().display().to_string();
        String::from_utf8_lossy(&output.stdout).contains(&ours).then_some(Manager)
    }

    impl Manager {
        pub fn name(&self) -> &'static str {
            "a Windows startup entry"
        }

        pub fn install(&self, home: &Home) -> Result<()> {
            let program = std::env::current_exe()?;
            let command = format!("\"{}\" start \"{}\"", program.display(), home.path().display());
            run(&["reg", "add", KEY, "/v", "Chameleon", "/t", "REG_SZ", "/d", &command, "/f"])?;
            self.start(home)
        }

        pub fn start(&self, home: &Home) -> Result<()> {
            launch(home)
        }

        pub fn stop(&self) -> Result<bool> {
            Ok(false)
        }

        pub fn remove(&self, _home: &Home) -> Result<()> {
            run(&["reg", "delete", KEY, "/v", "Chameleon", "/f"])
        }
    }
}
