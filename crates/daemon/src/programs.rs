//! Turning the user's programs on and off, and seeing whether they're really running.
//!
//! Services belong to systemd, so they're only asked about. Anything else is started here, apart
//! from Chameleon, so it keeps running when Chameleon stops and is recognised when it's back.

use crate::shell;
use crate::wire::{ProgramState, ProgramStatus, Service};
use chameleon_core::files;
use chameleon_core::profile::Home;
use chameleon_core::programs::{self, Program};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{fs, io};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// How long something gets to close by itself before it's made to.
const CLOSE_FOR: Duration = Duration::from_secs(8);
/// How long a game or other slow starter gets to appear.
const APPEAR_FOR: Duration = Duration::from_secs(90);

/// A command that's done this quickly only opened something else, or did nothing.
const HANDS_OVER_IN: Duration = Duration::from_secs(5);

/// A process, in a way that can't be mistaken for a later one with the same number.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Started {
    id: u32,
    /// Seconds since 1970.
    began: u64,
}

/// What's happened to a program that isn't a service.
#[derive(Default)]
struct Memory {
    started: Option<Started>,
    /// When it was last turned on, until it's been seen running.
    turned_on: Option<Instant>,
    stopping: bool,
    problem: Option<String>,
}

#[derive(Clone)]
pub struct Programs {
    home: Home,
    /// By the program's ID.
    memories: Arc<Mutex<BTreeMap<String, Memory>>>,
}

impl Programs {
    pub fn new(home: Home) -> Programs {
        let saved: BTreeMap<String, Started> = files::read(&home.run().join("programs.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let memories = saved
            .into_iter()
            .map(|(id, started)| (id, Memory { started: Some(started), ..Memory::default() }));
        Programs { home, memories: Arc::new(Mutex::new(memories.collect())) }
    }

    pub async fn status(&self) -> io::Result<Vec<ProgramStatus>> {
        let programs = programs::load(&self.home)?;
        let names = programs.iter().filter_map(|program| program.service.as_deref());
        let units = units(&names.collect::<Vec<_>>()).await;
        // Looking through every process is slow, so only if something needs it.
        let processes = match programs.iter().any(|program| program.service.is_none()) {
            true => Some(processes_now()?),
            false => None,
        };
        Ok(programs
            .into_iter()
            .map(|program| {
                let (state, problem) = match (&program.service, &units) {
                    (Some(service), Ok(units)) => match units.get(&unit_name(service)) {
                        Some(unit) => unit.state(),
                        None => (ProgramState::Off, Some(format!("there's no {service}"))),
                    },
                    (Some(_), Err(error)) => (ProgramState::Off, Some(error.to_string())),
                    (None, _) => match &processes {
                        Some(processes) => self.look(&program, processes),
                        None => (ProgramState::Off, None),
                    },
                };
                ProgramStatus { program, state, problem }
            })
            .collect())
    }

    /// Whether a program that isn't a service is running.
    fn look(&self, program: &Program, processes: &System) -> (ProgramState, Option<String>) {
        let mut memories = self.memories.lock().unwrap();
        let memory = memories.entry(files::slug(&program.name)).or_default();
        let running = memory.started.is_some_and(|started| is_running(started, processes));
        let appeared = match &program.process {
            Some(name) => !named(name, processes).is_empty(),
            None => running,
        };
        let state = match memory.turned_on {
            _ if memory.stopping && (running || appeared) => ProgramState::Stopping,
            _ if appeared => {
                memory.turned_on = None;
                memory.problem = None;
                ProgramState::On
            }
            Some(since) if since.elapsed() < APPEAR_FOR && memory.problem.is_none() => {
                ProgramState::Starting
            }
            Some(_) => {
                memory.turned_on = None;
                let name = program.process.as_deref().unwrap_or(&program.name);
                memory
                    .problem
                    .get_or_insert_with(|| format!("it started, but {name} never appeared"));
                ProgramState::Off
            }
            None => ProgramState::Off,
        };
        (state, memory.problem.clone())
    }

    pub async fn switch(&self, name: &str, on: bool) -> io::Result<()> {
        let id = files::slug(name);
        let programs = programs::load(&self.home)?;
        let program = programs.into_iter().find(|program| files::slug(&program.name) == id);
        let program = program.ok_or_else(|| io::Error::other(format!("there's no {name}")))?;
        if let Some(service) = &program.service {
            let what = if on { "start" } else { "stop" };
            // Doesn't wait, because some take minutes. The status says how it's going.
            return systemctl(&["--no-block", what, "--", &unit_name(service)]).await.map(drop);
        }
        let processes = processes_now()?;
        match (self.look(&program, &processes).0, on) {
            (ProgramState::Off, true) => self.start(id, &program),
            (ProgramState::On | ProgramState::Starting, false) => {
                self.stop(id, program, processes);
                Ok(())
            }
            (ProgramState::Stopping, true) => {
                Err(io::Error::other(format!("{name} is still closing")))
            }
            _ => Ok(()),
        }
    }

    fn start(&self, id: String, program: &Program) -> io::Result<()> {
        let folder = match &program.folder {
            Some(folder) => folder.clone(),
            None => std::env::home_dir().unwrap_or_else(|| self.home.path().into()),
        };
        if !folder.is_dir() {
            return Err(io::Error::other(format!("there's no folder at {}", folder.display())));
        }
        let logs = self.home.run().join("programs");
        fs::create_dir_all(&logs)?;
        let path = logs.join(format!("{id}.log"));
        let log = fs::File::create(&path)?;
        let mut command = shell::command(program.start.as_deref().unwrap_or_default());
        command.current_dir(folder).stdin(Stdio::null());
        command.stdout(log.try_clone()?).stderr(log);
        let mut child = command.spawn()?;
        let began = processes_now()?;
        let started = child.id().and_then(|id| {
            Some(Started { id, began: began.process(Pid::from_u32(id))?.start_time() })
        });
        let turned_on = Instant::now();
        let memory = Memory { started, turned_on: Some(turned_on), ..Memory::default() };
        self.memories.lock().unwrap().insert(id.clone(), memory);
        self.save()?;

        let memories = self.memories.clone();
        let hands_over = program.process.is_some();
        tokio::spawn(async move {
            let ended = child.wait().await;
            let mut memories = memories.lock().unwrap();
            let Some(memory) = memories.get_mut(&id) else { return };
            // Closing because it was turned off, or an older one than what's running now.
            if memory.stopping || memory.started != started {
                return;
            }
            let Ok(status) = ended else { return };
            let left_something = started.is_some_and(|started| shell::family_exists(started.id));
            if !status.success() {
                memory.problem =
                    Some(format!("it stopped by itself ({status}). {}", last_line(&path)));
            } else if !hands_over && !left_something && turned_on.elapsed() < HANDS_OVER_IN {
                memory.problem = Some(
                    "its command finished straight away. If it opens something else, add that \
                     program's process name"
                        .into(),
                );
            }
        });
        Ok(())
    }

    /// Asks it to close, and makes it if it doesn't.
    fn stop(&self, id: String, program: Program, processes: System) {
        let started = {
            let mut memories = self.memories.lock().unwrap();
            let memory = memories.entry(id.clone()).or_default();
            memory.stopping = true;
            memory.turned_on = None;
            memory.started
        };
        let programs = self.clone();
        tokio::spawn(async move {
            // Checked each time, so nothing else can be closed by mistake.
            let close = |processes: &System, force: bool| {
                let started = started.filter(|started| is_running(*started, processes));
                let ids: Vec<_> =
                    program.process.iter().flat_map(|n| named(n, processes)).collect();
                if let Some(started) = started {
                    shell::close_family(started.id, force);
                }
                for id in &ids {
                    shell::close(*id, force);
                }
                started.is_some() || !ids.is_empty()
            };
            let asked = Instant::now();
            close(&processes, false);
            let mut forced = false;
            let problem = loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let force = asked.elapsed() > CLOSE_FOR;
                let processes = match processes_now() {
                    Ok(processes) => processes,
                    Err(error) => break Some(format!("couldn't see if it closed: {error}")),
                };
                let left = if force && !forced {
                    forced = true;
                    close(&processes, true)
                } else {
                    started.is_some_and(|started| is_running(started, &processes))
                        || program
                            .process
                            .as_ref()
                            .is_some_and(|n| !named(n, &processes).is_empty())
                };
                match left {
                    false => break None,
                    true if asked.elapsed() > CLOSE_FOR * 2 => {
                        break Some("it wouldn't close".into());
                    }
                    true => {}
                }
            };
            let memory = Memory {
                started: started.filter(|_| problem.is_some()),
                problem,
                ..Memory::default()
            };
            programs.memories.lock().unwrap().insert(id, memory);
            if let Err(error) = programs.save() {
                eprintln!("warning: couldn't save which programs are running: {error}");
            }
        });
    }

    fn save(&self) -> io::Result<()> {
        let memories = self.memories.lock().unwrap();
        let started: BTreeMap<_, _> =
            memories.iter().filter_map(|(id, memory)| Some((id, memory.started?))).collect();
        files::write(&self.home.run().join("programs.json"), &serde_json::to_string(&started)?)
    }
}

fn processes_now() -> io::Result<System> {
    let mut system = System::new().map_err(io::Error::other)?;
    let what = ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::Always)
        .with_user(UpdateKind::Always)
        .without_tasks();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, what);
    Ok(system)
}

/// Whether it, or anything it started, is still there.
fn is_running(started: Started, processes: &System) -> bool {
    match processes.process(Pid::from_u32(started.id)) {
        Some(process) => process.start_time() == started.began && !is_over(process),
        // What it started can outlive it.
        None => shell::family_exists(started.id),
    }
}

fn is_over(process: &sysinfo::Process) -> bool {
    matches!(process.status(), sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead)
}

/// The user's own processes with this exact name.
fn named(name: &str, processes: &System) -> Vec<u32> {
    let me = sysinfo::get_current_pid().ok().and_then(|id| processes.process(id)?.user_id());
    let same =
        |text: &str| text.rsplit(['/', '\\']).next().unwrap_or(text).eq_ignore_ascii_case(name);
    let found = processes.processes().values().filter(|process| {
        // Its first word matters for Windows games on Linux, which have the system's own name cut short.
        let first = process.cmd().first().map(|word| word.to_string_lossy());
        process.user_id() == me
            && !is_over(process)
            && (same(&process.name().to_string_lossy()) || first.is_some_and(|word| same(&word)))
    });
    found.map(|process| process.pid().as_u32()).collect()
}

/// The names of what the user is running, to choose a `process` from.
pub fn running() -> io::Result<Vec<String>> {
    let processes = processes_now()?;
    let me = sysinfo::get_current_pid().ok().and_then(|id| processes.process(id)?.user_id());
    let theirs = processes.processes().values().filter(|process| process.user_id() == me);
    let names = theirs.map(|process| {
        let first = process.cmd().first().map(|word| word.to_string_lossy().into_owned());
        let first = first.unwrap_or_default();
        match first.rsplit(['/', '\\']).next() {
            Some(game) if game.to_lowercase().ends_with(".exe") => game.to_owned(),
            _ => process.name().to_string_lossy().into_owned(),
        }
    });
    Ok(names.collect::<std::collections::BTreeSet<_>>().into_iter().collect())
}

fn last_line(log: &PathBuf) -> String {
    let text = String::from_utf8_lossy(&fs::read(log).unwrap_or_default()).into_owned();
    let line = text.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or_default();
    line.trim().chars().take(300).collect()
}

// Services

#[derive(Default)]
struct Unit(BTreeMap<String, String>);

impl Unit {
    fn get(&self, name: &str) -> &str {
        self.0.get(name).map_or("", String::as_str)
    }

    fn state(&self) -> (ProgramState, Option<String>) {
        if self.get("LoadState") != "loaded" {
            return (ProgramState::Off, Some(format!("systemd can't find {}", self.get("Id"))));
        }
        match self.get("ActiveState") {
            "active" | "reloading" => (ProgramState::On, None),
            "activating" => (ProgramState::Starting, None),
            "deactivating" => (ProgramState::Stopping, None),
            "failed" => {
                let why = format!(
                    "it failed ({}). To see why: journalctl --user -u {}",
                    self.get("Result"),
                    self.get("Id")
                );
                (ProgramState::Off, Some(why))
            }
            _ => (ProgramState::Off, None),
        }
    }
}

/// `radio` and `radio.service` are the same one.
fn unit_name(service: &str) -> String {
    match service.contains('.') {
        true => service.into(),
        false => format!("{service}.service"),
    }
}

async fn systemctl(args: &[&str]) -> io::Result<String> {
    let mut command = tokio::process::Command::new("systemctl");
    command.arg("--user").args(args).stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(10), command.output()).await;
    let output = output.map_err(|_| io::Error::other("systemd didn't answer"))?;
    let output =
        output.map_err(|error| io::Error::other(format!("couldn't ask systemd: {error}")))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_owned()))
}

async fn units(names: &[&str]) -> io::Result<BTreeMap<String, Unit>> {
    if names.is_empty() {
        return Ok(BTreeMap::new());
    }
    let names: Vec<_> = names.iter().map(|name| unit_name(name)).collect();
    let mut args =
        vec!["show", "-p", "Id,Description,FragmentPath,LoadState,ActiveState,Result", "--"];
    args.extend(names.iter().map(String::as_str));
    let text = systemctl(&args).await?;
    let units = text.split("\n\n").map(|unit| {
        let lines = unit.lines().filter_map(|line| line.split_once('='));
        Unit(lines.map(|(name, value)| (name.into(), value.into())).collect())
    });
    // One that goes by two names answers to its real one, so these are kept in order instead.
    Ok(names.iter().cloned().zip(units).collect())
}

/// Services to choose from: the user's own first, then their system's. Empty without systemd.
pub async fn services() -> io::Result<Vec<Service>> {
    if !cfg!(target_os = "linux") || !std::path::Path::new("/run/systemd/system").exists() {
        return Ok(vec![]);
    }
    let list = systemctl(&["list-unit-files", "--type=service", "--no-legend", "--plain"]).await?;
    let names = list.lines().filter_map(|line| line.split_whitespace().next());
    // A template needs a name filled in, and turning off Chameleon would turn off its own switch.
    let names: Vec<_> =
        names.filter(|name| !name.contains("@.") && *name != "chameleon.service").collect();
    let ours = std::env::home_dir().unwrap_or_default().display().to_string();
    let mut services: Vec<_> = units(&names)
        .await?
        .into_values()
        .filter(|unit| unit.get("LoadState") == "loaded")
        .map(|unit| Service {
            id: unit.get("Id").into(),
            about: unit.get("Description").into(),
            own: !ours.is_empty() && unit.get("FragmentPath").starts_with(&ours),
        })
        .collect();
    services.sort_by_key(|service| !service.own);
    services.dedup_by(|a, b| a.id == b.id);
    Ok(services)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn with(program: Program) -> (tempfile::TempDir, Programs) {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("home"));
        programs::save(&home, vec![program]).unwrap();
        (folder, Programs::new(home))
    }

    async fn until(programs: &Programs, wanted: ProgramState) -> Option<String> {
        for _ in 0..100 {
            let now = programs.status().await.unwrap().remove(0);
            if now.state == wanted {
                return now.problem;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it never became {wanted:?}");
    }

    fn command(name: &str, start: &str) -> Program {
        Program { name: name.into(), start: Some(start.into()), ..Program::default() }
    }

    #[tokio::test]
    async fn turns_on_and_off_and_is_recognised_later() {
        let (_folder, programs) = with(command("Nap", "sleep 61 & sleep 62; true"));
        assert_eq!(until(&programs, ProgramState::Off).await, None);
        programs.switch("nap", true).await.unwrap();
        until(&programs, ProgramState::On).await;
        let first = programs.memories.lock().unwrap()["nap"].started;
        programs.switch("nap", true).await.unwrap();
        assert_eq!(programs.memories.lock().unwrap()["nap"].started, first, "only one of them");

        let later = Programs::new(programs.home.clone());
        until(&later, ProgramState::On).await;
        later.switch("nap", false).await.unwrap();
        assert_eq!(until(&later, ProgramState::Off).await, None);
        assert!(!shell::family_exists(first.unwrap().id), "everything it started is gone too");
    }

    #[tokio::test]
    async fn says_why_it_stopped() {
        let (_folder, programs) = with(command("Bad", "echo no map found; exit 3"));
        programs.switch("Bad", true).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let problem = until(&programs, ProgramState::Off).await.unwrap();
        assert!(
            problem.contains("exit status: 3") && problem.contains("no map found"),
            "{problem}"
        );

        let (_folder, programs) = with(command("Quick", "true"));
        programs.switch("Quick", true).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let problem = until(&programs, ProgramState::Off).await.unwrap();
        assert!(problem.contains("process name"), "{problem}");
    }

    #[tokio::test]
    async fn finds_a_program_that_a_command_hands_over_to() {
        let folder = tempfile::tempdir().unwrap();
        let game = folder.path().join("chameleon-game");
        let start = if cfg!(target_os = "macos") {
            // Macs can refuse to run copies of their own programs, and have no setsid.
            std::os::unix::fs::symlink("/bin/sleep", &game).unwrap();
            format!("set -m; {} 63 &", game.display())
        } else {
            fs::copy("/usr/bin/sleep", &game).unwrap();
            format!("setsid -f {} 63", game.display())
        };
        let program = Program { process: Some("Chameleon-Game".into()), ..command("Game", &start) };
        let (_folder, programs) = with(program);
        programs.switch("Game", true).await.unwrap();
        until(&programs, ProgramState::On).await;
        programs.switch("Game", false).await.unwrap();
        assert_eq!(until(&programs, ProgramState::Off).await, None);
        assert!(named("chameleon-game", &processes_now().unwrap()).is_empty());
    }

    #[test]
    fn reads_what_systemd_says() {
        let unit = |active: &str| {
            let lines = [("Id", "radio.service"), ("LoadState", "loaded"), ("ActiveState", active)];
            Unit(lines.map(|(name, value)| (name.into(), value.into())).into())
        };
        assert_eq!(unit("active").state(), (ProgramState::On, None));
        assert_eq!(unit("inactive").state(), (ProgramState::Off, None));
        assert!(unit("failed").state().1.unwrap().contains("journalctl --user -u radio.service"));
        assert!(Unit::default().state().1.is_some());
        assert_eq!(unit_name("radio"), "radio.service");
    }
}
