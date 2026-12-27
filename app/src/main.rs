//! The window. Like the terminal, it's only a client: agents live in the daemon, and closing
//! this doesn't stop them.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod addons;
mod keys;
#[cfg(target_os = "linux")]
mod launcher;
mod projects;
mod theme;

use base64::{Engine, engine::general_purpose::STANDARD};
use chameleon_core::access::Access;
use chameleon_core::added;
use chameleon_core::answers::{self, Answers};
use chameleon_core::chats::Chats;
use chameleon_core::config::{Config, TERMS, Words, You};
use chameleon_core::files::slug;
use chameleon_core::heartbeat::Heartbeat;
use chameleon_core::helpers::{Helps, Job};
use chameleon_core::instructions::{self, By, Changes, Part as Told, Tool};
use chameleon_core::missed::Missed;
use chameleon_core::profile::{
    Cache, EngineSettings, ExactModel, Home, MemoryStyle, NewAgent, Own, Profile, Setting,
    Settings, picture_type,
};
use chameleon_core::programs::{self, Program};
use chameleon_core::secrets;
use chameleon_core::transcript::Records;
use chameleon_core::wake::Rule;
use chameleon_daemon::install::{self, Need, Newer, Part, Progress};
use chameleon_daemon::wire::{
    AgentStatus, Do, Limits, Models, Open, ProgramState, ProgramStatus, Programs, Service,
    State as Doing, Update,
};
use chameleon_daemon::{ask, connect, container};
use chameleon_engine::{Web, limits::Limit, models::Model};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use std::{fs, io};
use tauri::{State, ipc::Channel};
use theme::Theme;
use tokio::sync::{OnceCell, mpsc};

/// The page shows these, so they're plain words.
type Result<T> = std::result::Result<T, String>;

fn words(error: impl ToString) -> String {
    error.to_string()
}

struct App {
    home: Home,
    /// One open chat for each agent and session the user has looked at.
    chats: Mutex<HashMap<Who, mpsc::UnboundedSender<Do>>>,
    /// What's being installed or signed in to.
    setting_up: Mutex<Option<tokio::task::AbortHandle>>,
    forms: addons::Forms,
    /// This window's program, and when it was written, to notice an update.
    program: PathBuf,
    built: Option<SystemTime>,
}

/// Whose chat it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(untagged)]
enum Who {
    Agent { agent: String },
    Work { project: String, session: String },
}

#[derive(Serialize)]
struct Card {
    id: String,
    /// Their engine's `kind` in `profile.toml`.
    kind: &'static str,
    name: String,
    pronouns: Option<String>,
    asleep: bool,
    up_to_them: Vec<Own>,
    tell_time: bool,
    engine: &'static str,
    model: Option<String>,
    can_choose_model: bool,
    effort: Option<String>,
    can_choose_effort: bool,
    /// What their engine says it's really running.
    exact_model: Option<String>,
    /// None if their engine decides.
    cache: Option<Cache>,
    heartbeat: Option<Heartbeat>,
    access: Access,
    memory: Option<MemoryStyle>,
    transcripts: bool,
    private_transcripts: bool,
    keepsakes: bool,
    background_review: bool,
    can_edit_self: bool,
    addons: Vec<String>,
    /// What the user answered each add-on. For a secret, only which keyring entry it's in.
    addon_settings: BTreeMap<String, Answers>,
    /// Their add-ons' names, or IDs for any that can't be read.
    addon_names: Vec<String>,
    /// The add-on that takes the place of the built-in memory.
    memory_addon: Option<String>,
    skills: Vec<String>,
    /// The names of the ones they can use.
    keys: Vec<String>,
    tools_off: Vec<String>,
    web: Vec<Web>,
    wake: Vec<Rule>,
    missed: Missed,
    helps: Option<Helps>,
    /// None while Chameleon isn't running.
    status: Option<AgentStatus>,
    /// Why their profile can't be read.
    broken: Option<String>,
}

#[derive(Serialize)]
struct Overview {
    running: bool,
    /// Whether Chameleon was updated since this window or the background part started.
    updated: bool,
    /// Whether the questions that are only asked once have been.
    set_up: bool,
    agents: Vec<Card>,
    /// Or why there's no list.
    programs: Programs,
    /// None if they're off, or why there's no list.
    projects: Option<Result<Vec<projects::Card>>>,
}

fn engine(settings: EngineSettings) -> (&'static str, Option<String>) {
    match settings {
        EngineSettings::Claude { model } => ("Claude Code", model),
        EngineSettings::Codex { model } => ("Codex", model),
        EngineSettings::Antigravity {} => ("Antigravity", None),
        EngineSettings::Provider { model, .. } => ("API provider", Some(model)),
        EngineSettings::Endpoint { model, .. } => ("Local or reseller", Some(model)),
    }
}

#[tauri::command]
async fn overview(app: State<'_, App>) -> Result<Overview> {
    let status = chameleon_daemon::status(&app.home).await.map_err(words)?;
    let running = status.is_some();
    // One from before it could tell is an old one.
    let updated = status.as_ref().is_some_and(|status| status.outdated != Some(false))
        || written(&app.program).is_some_and(|now| app.built != Some(now));
    let (theirs, work) = status.map(|status| (status.agents, status.work)).unwrap_or_default();
    let projects = projects::overview(&app.home, work);
    let mut statuses: HashMap<_, _> =
        theirs.into_iter().map(|agent| (agent.id.clone(), agent)).collect();
    let ids = match app.home.agents() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => vec![],
        ids => ids.map_err(words)?,
    };
    let agents = ids.into_iter().map(|id| {
        let status = statuses.remove(&id);
        match app.home.open(&id) {
            Ok(profile) => {
                let addons = profile.addons().unwrap_or_default();
                let named = |id: &String| match addons.iter().find(|addon| addon.id == *id) {
                    Some(addon) => addon.about.name.clone(),
                    None => id.clone(),
                };
                // One that can't be read is reported on the page about them.
                let keys = profile.keys().unwrap_or_default().into_iter().map(|key| key.name);
                let keys = keys.collect();
                let settings = profile.settings.in_effect();
                let addon_names = settings.addons.iter().map(named).collect();
                let memory_addon = addons.into_iter().find(|addon| addon.about.replaces_memory);
                let can_choose_model = settings.engine.has_model_setting();
                let can_choose_effort = settings.engine.has_effort_setting();
                let cache = settings.engine.has_cache_setting().then_some(settings.cache);
                // Saved too, so it's known while Chameleon isn't running.
                let exact_model = status
                    .as_ref()
                    .and_then(|status| status.model.clone())
                    .or_else(|| ExactModel::load(&app.home.run().join(&id)))
                    .filter(|exact| exact.engine == settings.engine)
                    .map(|exact| exact.name);
                let kind = settings.engine.kind();
                let (engine, model) = engine(settings.engine);
                Card {
                    id,
                    kind,
                    name: settings.name,
                    pronouns: settings.pronouns,
                    asleep: settings.asleep,
                    up_to_them: settings.up_to_them,
                    tell_time: settings.tell_time,
                    background_review: settings.background_review,
                    can_edit_self: settings.can_edit_self,
                    engine,
                    model,
                    can_choose_model,
                    effort: settings.effort,
                    can_choose_effort,
                    exact_model,
                    cache,
                    heartbeat: settings.heartbeat,
                    access: settings.access,
                    memory: Some(settings.memory),
                    transcripts: settings.transcripts,
                    private_transcripts: settings.private_transcripts,
                    keepsakes: settings.keepsakes,
                    addons: settings.addons,
                    addon_settings: settings.addon_settings,
                    addon_names,
                    memory_addon: memory_addon.map(|addon| addon.about.name),
                    skills: settings.skills,
                    keys,
                    tools_off: settings.tools_off,
                    web: settings.web,
                    wake: settings.wake,
                    missed: settings.missed,
                    helps: settings.helps,
                    status,
                    broken: None,
                }
            }
            Err(error) => Card {
                name: id.clone(),
                id,
                kind: "",
                engine: "",
                model: None,
                can_choose_model: false,
                effort: None,
                can_choose_effort: false,
                exact_model: None,
                cache: None,
                heartbeat: None,
                access: Access::default(),
                memory: None,
                transcripts: false,
                private_transcripts: false,
                keepsakes: false,
                background_review: false,
                can_edit_self: false,
                pronouns: None,
                asleep: false,
                up_to_them: vec![],
                tell_time: false,
                addons: vec![],
                addon_settings: BTreeMap::new(),
                addon_names: vec![],
                memory_addon: None,
                skills: vec![],
                keys: vec![],
                tools_off: vec![],
                web: vec![],
                wake: vec![],
                missed: Missed::Keep,
                helps: None,
                status,
                broken: Some(error.to_string()),
            },
        }
    });
    let programs = program_states(&app.home, running).await;
    let (set_up, agents) = (app.home.is_set_up(), agents.collect());
    Ok(Overview { running, updated, set_up, agents, programs, projects })
}

/// The programs the user can turn on and off, and whether they're running.
async fn program_states(home: &Home, running: bool) -> Programs {
    let programs = programs::load(home).map_err(words)?;
    if running && !programs.is_empty() {
        return ask(home, &Open::Programs).await.map_err(words)?;
    }
    // Without Chameleon there's nothing to turn them on with.
    let off = |program| ProgramStatus { program, state: ProgramState::Off, problem: None };
    Ok(programs.into_iter().map(off).collect())
}

#[tauri::command]
async fn switch_program(app: State<'_, App>, program: String, on: bool) -> Result<()> {
    ask(&app.home, &Open::Switch { program, on }).await.map_err(words)?
}

#[tauri::command]
async fn save_programs(app: State<'_, App>, programs: Vec<Program>) -> Result<()> {
    programs::save(&app.home, programs).map_err(words)
}

/// Services the user could add as a program.
#[tauri::command]
async fn services() -> Result<Vec<Service>> {
    chameleon_daemon::services().await.map_err(words)
}

/// What the user has running, to choose a program's process from.
#[tauri::command]
async fn running() -> Result<Vec<String>> {
    chameleon_daemon::running().map_err(words)
}

/// An agent's picture as a `data:` address, if they have one.
#[tauri::command]
async fn picture(app: State<'_, App>, agent: String) -> Result<Option<String>> {
    let picture = app.home.open(&agent).and_then(|profile| profile.picture()).map_err(words)?;
    picture.map(|file| read_picture(&file)).transpose()
}

/// Gives them this picture, or takes theirs away.
#[tauri::command]
async fn change_picture(app: State<'_, App>, agent: String, file: Option<PathBuf>) -> Result<()> {
    let profile = app.home.open(&agent).map_err(words)?;
    profile.change_picture(file.as_deref()).map_err(words)
}

/// A picture the user just chose, to show before anything is saved.
#[tauri::command]
async fn chosen_picture(file: PathBuf) -> Result<String> {
    read_picture(&file)
}

/// Keeps a picture the user pasted, so it can be given like any other file. `data` is its address
/// in the page.
#[tauri::command]
async fn keep_pasted(app: State<'_, App>, data: String) -> Result<PathBuf> {
    save_pasted(&app.home.run().join("pasted"), &data)
}

fn save_pasted(folder: &Path, data: &str) -> Result<PathBuf> {
    let (kind, data) = data
        .strip_prefix("data:image/")
        .and_then(|rest| rest.split_once(";base64,"))
        .filter(|(kind, _)| ["png", "jpeg", "gif", "webp"].contains(kind))
        .ok_or("only PNG, JPEG, GIF and WebP pictures can be pasted")?;
    let data = STANDARD.decode(data).map_err(words)?;
    // By now the ones from yesterday were given, or never will be.
    let now = SystemTime::now();
    let day = Duration::from_secs(24 * 60 * 60);
    for old in fs::read_dir(folder).into_iter().flatten().flatten() {
        let written = old.metadata().and_then(|old| old.modified()).unwrap_or(now);
        if now.duration_since(written).is_ok_and(|age| age > day) {
            fs::remove_file(old.path()).map_err(words)?;
        }
    }
    fs::create_dir_all(folder).map_err(words)?;
    let at = now.duration_since(SystemTime::UNIX_EPOCH).map_err(words)?.as_millis();
    let file = folder.join(format!("pasted-{at}.{kind}"));
    fs::write(&file, data).map_err(words)?;
    Ok(file)
}

fn read_picture(file: &Path) -> Result<String> {
    let kind = picture_type(file).map_err(words)?;
    let picture = fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    Ok(format!("data:image/{kind};base64,{}", STANDARD.encode(picture)))
}

/// Where the user's terminal looks for programs. An app opened from a menu often doesn't know
/// about folders like `~/.local/bin`, where engines tend to be.
async fn terminal_path() -> Option<std::ffi::OsString> {
    let mark = "chameleon-path:";
    // Windows gives every app the same list.
    if cfg!(windows) {
        return None;
    }
    let mut shell = tokio::process::Command::new(std::env::var_os("SHELL")?);
    shell.arg("-ilc").arg(format!("printf '\n{mark}%s\n' \"$PATH\""));
    shell.stdin(std::process::Stdio::null()).kill_on_drop(true);
    // Someone's shell settings could wait for them to type something.
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), shell.output());
    let output = output.await.ok()?.ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let theirs = text.lines().find_map(|line| line.strip_prefix(mark))?;
    let ours = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<_> = std::env::split_paths(&ours).collect();
    for folder in std::env::split_paths(theirs) {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    std::env::join_paths(folders).ok()
}

/// Runs the `chameleon` command, so there's one way to start things. Returns what it printed.
async fn chameleon(app: &App, args: &[&str]) -> Result<String> {
    let name = format!("chameleon{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe().map_err(words)?.with_file_name(&name);
    let program = if beside.is_file() {
        beside
    } else {
        which::which(&name).map_err(|_| "can't find the chameleon command".to_string())?
    };
    let mut command = tokio::process::Command::new(program);
    command.args(args).env("CHAMELEON_HOME", app.home.path());
    if let Some(path) = terminal_path().await {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // No console window.
    let output = command.output().await.map_err(words)?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().into());
    }
    Err(String::from_utf8_lossy(&output.stderr).trim().trim_start_matches("error: ").into())
}

#[tauri::command]
async fn start(app: State<'_, App>) -> Result<()> {
    match chameleon_daemon::status(&app.home).await.map_err(words)? {
        Some(_) => Ok(()),
        None => chameleon(&app, &["start"]).await.map(drop),
    }
}

/// Starts the background part and this window again, for an update.
#[tauri::command]
async fn restart(app: State<'_, App>, window: tauri::AppHandle) -> Result<()> {
    chameleon(&app, &["stop"]).await?;
    chameleon(&app, &["start"]).await?;
    window.restart()
}

fn written(program: &Path) -> Option<SystemTime> {
    program.metadata().and_then(|file| file.modified()).ok()
}

#[tauri::command]
async fn starts_at_login(app: State<'_, App>) -> Result<bool> {
    Ok(chameleon(&app, &["service", "status"]).await? == "on")
}

#[tauri::command]
async fn set_start_at_login(app: State<'_, App>, on: bool) -> Result<()> {
    chameleon(&app, &["service", if on { "install" } else { "remove" }]).await.map(drop)
}

#[tauri::command]
async fn soul(app: State<'_, App>, agent: String) -> Result<String> {
    app.home.open(&agent).and_then(|profile| profile.soul()).map_err(words)
}

/// Everything an agent is told at the start of a chat, in the order they read it.
#[tauri::command]
async fn told(app: State<'_, App>, agent: String) -> Result<Vec<Told>> {
    let profile = app.home.open(&agent).map_err(words)?;
    let soul = profile.soul().map_err(words)?;
    let changes = profile.prompt_changes().map_err(words)?;
    tell(&app.home, &profile, &soul, &changes).map_err(words)
}

/// The same, for someone the wizard hasn't made yet.
#[tauri::command]
async fn would_be_told(
    app: State<'_, App>,
    settings: serde_json::Value,
    soul: String,
    prompt: Changes,
) -> Result<Vec<Told>> {
    let settings: Settings = serde_json::from_value(settings).map_err(words)?;
    // Nobody can have this name, so there's nothing in the folder.
    let folder = app.home.path().join("profiles").join(".new");
    tell(&app.home, &Profile { folder, settings }, &soul, &prompt).map_err(words)
}

fn tell(home: &Home, profile: &Profile, soul: &str, changes: &Changes) -> io::Result<Vec<Told>> {
    let addons = profile.addons()?;
    let told: Vec<_> = addons
        .iter()
        .filter(|addon| addon.about.start.is_some())
        .map(|addon| {
            let when = "(It says this when a chat starts, so it can't be shown here.)";
            (addon.about.name.clone(), when.to_owned())
        })
        .collect();
    let config = Config::load(home)?;
    let (mut parts, after) = added::by(&profile.settings.engine);
    parts.extend(instructions::parts(profile, soul, changes, &config, &told)?);
    parts.extend(after);
    let tool = |tool: serde_json::Value| {
        let part = |name: &str| tool[name].as_str().unwrap_or_default().to_owned();
        let name = part("name");
        let on = Some(profile.settings.can_use(&name));
        Tool { on, about: config.words.tell(&part("description")), name, web: None }
    };
    let mut tools: Vec<_> = chameleon_daemon::own_tools(profile).into_iter().map(tool).collect();
    let theirs = addons.iter().filter(|addon| addon.about.tools.is_some());
    tools.extend(theirs.map(|addon| Tool {
        name: addon.about.name.clone(),
        about: "The add-on's own tools.".into(),
        on: None,
        web: None,
    }));
    let web = profile.web();
    let whose = engine(profile.settings.engine.clone()).0;
    tools.extend(profile.settings.engine.web().iter().map(|one| {
        let (name, about) = match (one, &profile.settings.engine) {
            (Web::Search, EngineSettings::Codex { .. }) => {
                ("Search the web", "Codex's own. It opens pages too.".into())
            }
            (Web::Search, _) => ("Search the web", format!("{whose}'s own.")),
            (Web::Open, _) => {
                ("Open web pages", format!("{whose}'s own. It gets words, not pictures."))
            }
        };
        Tool { name: name.into(), about, on: Some(web.contains(one)), web: Some(*one) }
    }));
    if !tools.is_empty() {
        let on = tools.iter().filter(|tool| tool.on != Some(false));
        let text: Vec<_> = on.map(|tool| format!("{}: {}", tool.name, tool.about)).collect();
        let part = Told::new("tools", "Tools", text.join("\n"), By::Chameleon);
        parts.push(Told { tools, ..part });
    }
    Ok(parts)
}

/// Opens a chat. Everything that happens in it goes to `updates` until it closes.
#[tauri::command]
async fn open_chat(app: State<'_, App>, who: Who, updates: Channel<Update>) -> Result<()> {
    let open = match who.clone() {
        Who::Agent { agent } => Open::Chat { agent },
        Who::Work { project, session } => Open::Work { project, session },
    };
    let mut connection = connect(&app.home, &open).await.map_err(words)?;
    let (sender, mut requests) = mpsc::unbounded_channel::<Do>();
    // Replacing an older one closes it.
    app.chats.lock().unwrap().insert(who, sender);
    tauri::async_runtime::spawn(async move {
        let reason = loop {
            tokio::select! {
                request = requests.recv() => {
                    let Some(request) = request else { return };
                    if let Err(error) = connection.send(&request).await {
                        break error.to_string();
                    }
                }
                update = connection.next::<Update>() => match update {
                    Ok(Some(Update::Ended)) => {
                        let _ = updates.send(Update::Ended);
                        return;
                    }
                    Ok(Some(update)) => {
                        if updates.send(update).is_err() {
                            return;
                        }
                    }
                    Ok(None) => break "Chameleon stopped".into(),
                    Err(error) => break error.to_string(),
                }
            }
        };
        let _ = updates.send(Update::Error { text: reason });
    });
    Ok(())
}

#[tauri::command]
fn send(app: State<'_, App>, who: Who, request: Do) -> Result<()> {
    let sent = app.chats.lock().unwrap().get(&who).map(|chat| chat.send(request));
    match sent {
        Some(Ok(())) => Ok(()),
        _ => Err("that chat isn't connected".into()),
    }
}

#[tauri::command]
async fn change(app: State<'_, App>, agent: String, setting: serde_json::Value) -> Result<()> {
    // Read here, because Tauri puts its own words in front of what's wrong.
    let setting: Setting = serde_json::from_value(setting).map_err(words)?;
    app.home.open(&agent).and_then(|mut profile| profile.change_by_user(setting)).map_err(words)
}

/// Once, because asking the user's shell is slow.
async fn find_programs() {
    static LOOKED: OnceCell<()> = OnceCell::const_new();
    let look = async || {
        if let Some(path) = terminal_path().await {
            chameleon_engine::also_look_in(path);
        }
    };
    LOOKED.get_or_init(look).await;
}

fn named(part: &str) -> Result<Part> {
    Part::named(part).ok_or_else(|| format!("there's no part called {part}"))
}

/// What a kind of engine, or `container`, still needs before it works.
#[tauri::command]
async fn need(app: State<'_, App>, part: &str) -> Result<Option<Need>> {
    find_programs().await;
    let part = named(part)?;
    install::need(&app.home, part).await.map_err(words)
}

/// Whether there's a newer version of an engine.
#[tauri::command]
async fn newer(part: &str) -> Result<Option<Newer>> {
    find_programs().await;
    install::newer(named(part)?).await.map_err(words)
}

/// Installs, updates or signs in, and says how it's going. Starting another one ends the last.
#[tauri::command]
async fn set_up(
    app: State<'_, App>,
    part: &str,
    step: &str,
    progress: Channel<Progress>,
) -> Result<()> {
    find_programs().await;
    let part = named(part)?;
    let (tell, mut told) = mpsc::unbounded_channel();
    let (home, step) = (app.home.clone(), step.to_owned());
    let work = tokio::spawn(async move {
        match step.as_str() {
            "install" => install::install(&home, part, tell).await,
            "update" => install::update(part, tell).await,
            _ => install::sign_in(part, tell).await,
        }
    });
    if let Some(last) = app.setting_up.lock().unwrap().replace(work.abort_handle()) {
        last.abort();
    }
    while let Some(said) = told.recv().await {
        let _ = progress.send(said);
    }
    work.await.map_err(|_| "stopped".to_string())?.map_err(words)
}

async fn list_models(home: &Home, engine: EngineSettings, key: Option<String>) -> Result<Models> {
    ask(home, &Open::Models { engine, key }).await.map_err(words)
}

/// The models to choose from while making someone new.
#[tauri::command]
async fn models(app: State<'_, App>, engine: serde_json::Value, key: String) -> Result<Vec<Model>> {
    let engine = serde_json::from_value(engine).map_err(words)?;
    list_models(&app.home, engine, Some(key).filter(|key| !key.is_empty())).await?
}

/// The models someone could change to.
#[tauri::command]
async fn models_for(app: State<'_, App>, agent: String) -> Result<Vec<Model>> {
    let engine = app.home.open(&agent).map_err(words)?.settings.engine;
    list_models(&app.home, engine, None).await?
}

/// How much of the user's plan is used, for an engine's `kind`.
#[tauri::command]
async fn limits(app: State<'_, App>, kind: &str) -> Result<Vec<Limit>> {
    let engine = serde_json::from_value(serde_json::json!({"kind": kind})).map_err(words)?;
    let found: Limits = ask(&app.home, &Open::Limits { engine }).await.map_err(words)?;
    found
}

#[tauri::command]
fn terms() -> [&'static str; 4] {
    TERMS
}

#[tauri::command]
async fn their_words(app: State<'_, App>) -> Result<Words> {
    Ok(Config::load(&app.home).map_err(words)?.words)
}

#[tauri::command]
async fn save_words(app: State<'_, App>, chosen: Words) -> Result<()> {
    let mut config = Config::load(&app.home).map_err(words)?;
    config.words = chosen;
    config.save(&app.home).map_err(words)
}

#[tauri::command]
async fn you(app: State<'_, App>) -> Result<You> {
    Ok(Config::load(&app.home).map_err(words)?.you)
}

#[tauri::command]
async fn save_you(app: State<'_, App>, you: You) -> Result<()> {
    let mut config = Config::load(&app.home).map_err(words)?;
    config.you = you;
    config.save(&app.home).map_err(words)
}

/// Podman or Docker, if there's one to put an agent's commands in.
#[tauri::command]
async fn container_program() -> Option<&'static str> {
    find_programs().await;
    container::runtime()
}

/// A personality someone brought with them.
#[tauri::command]
async fn read_persona(file: PathBuf) -> Result<String> {
    const MOST: u64 = 200_000;
    let explain = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
    if fs::metadata(&file).map_err(|error| explain(&error))?.len() > MOST {
        return Err(explain(&"that's too long to see at the start of every chat"));
    }
    fs::read_to_string(&file).map_err(|error| explain(&error))
}

/// Says no to a zip that can't be unpacked before anyone's made.
#[tauri::command]
async fn check_zip(file: PathBuf) -> Result<()> {
    chameleon_core::unzip::check(&file).map_err(words)
}

/// Makes a helper and returns their ID.
#[tauri::command]
async fn make_helper(
    app: State<'_, App>,
    job: Job,
    agent: &str,
    source: Option<PathBuf>,
) -> Result<String> {
    app.home.make_helper(job, agent, source.as_deref()).map(|helper| helper.id()).map_err(words)
}

#[tauri::command]
async fn remove_helper(app: State<'_, App>, agent: String) -> Result<()> {
    if app.home.open(&agent).map_err(words)?.settings.helps.is_none() {
        return Err("Only helpers can be removed here.".into());
    }
    ask(&app.home, &Open::Delete { agent }).await.map_err(words)?
}

/// Deletes someone for good, with their helpers. The page asks first.
#[tauri::command]
async fn delete(app: State<'_, App>, agent: String) -> Result<()> {
    ask(&app.home, &Open::Delete { agent }).await.map_err(words)?
}

/// Every font on this computer.
#[tauri::command]
async fn fonts() -> Vec<String> {
    let mut fonts = fontdb::Database::new();
    fonts.load_system_fonts();
    let names = fonts.faces().filter_map(|face| Some(face.families.first()?.0.clone()));
    names.collect::<std::collections::BTreeSet<_>>().into_iter().collect()
}

/// Whether there's a saved key. The page never gets the key itself.
#[tauri::command]
async fn has_key(name: String) -> Result<bool> {
    // The keyring can wait for the user to unlock it.
    let found = tauri::async_runtime::spawn_blocking(move || secrets::get(&name));
    Ok(found.await.map_err(words)?.map_err(words)?.is_some())
}

/// Checks a new agent's name before the rest of setup.
#[tauri::command]
async fn check_name(app: State<'_, App>, name: String) -> Result<()> {
    app.home.check_name(&name).map_err(words)
}

/// Everything the wizard asked.
#[derive(Deserialize)]
struct Asked {
    settings: serde_json::Value,
    soul: String,
    prompt: Changes,
    picture: Option<PathBuf>,
    /// Empty keeps the one that's saved.
    key: String,
    form: String,
    /// For each add-on.
    answers: BTreeMap<String, Answers>,
}

/// Makes a new agent and returns their ID.
#[tauri::command]
async fn create(app: State<'_, App>, asked: Asked) -> Result<String> {
    let Asked { settings, soul, prompt, picture, key, form, answers } = asked;
    let mut settings: Settings = serde_json::from_value(settings).map_err(words)?;
    if chameleon_engine::pi::is_claude_plan_login(&key) {
        return Err(
            "That's a Claude plan login, not an API key. For a plan, use Claude Code.".into()
        );
    }
    let home = app.home.clone();
    let mut answered = vec![];
    for (addon, answers) in answers {
        let addon = home.addon(&addon).map_err(words)?;
        let answers = app.forms.answers(&form, &addon, &Answers::new(), answers);
        answered.push((addon, answers));
    }
    let made = tauri::async_runtime::spawn_blocking(move || {
        if !settings.up_to_them.contains(&Own::Name) {
            home.check_name(&settings.name)?;
        }
        // The key first: if the keyring fails, there's no half-working agent.
        if let (Some(name), false) = (settings.engine.key_name(), key.is_empty()) {
            secrets::set(name, &key)?;
        }
        for (addon, answers) in answered {
            settings.addon_settings.insert(addon.id.clone(), addon.keep_secrets(answers)?);
        }
        let kept = settings.addon_settings.clone();
        let made = home.create(NewAgent { settings, soul, prompt, picture });
        if made.is_err() {
            kept.values().try_for_each(|one| answers::forget_replaced(one, &Answers::new()))?;
        }
        made
    });
    let made = made.await.map_err(words)?.map_err(words)?.id();
    app.forms.close(&form);
    Ok(made)
}

/// The record of the current chat.
#[tauri::command]
async fn history(app: State<'_, App>, who: Who) -> Result<Vec<serde_json::Value>> {
    let agent = match who {
        Who::Agent { agent } => agent,
        Who::Work { project, session } => {
            return app.home.session_record(&project, &session).and_then(lines).map_err(words);
        }
    };
    let profile = app.home.open(&agent).map_err(words)?;
    let chats = Chats::load(&app.home.run().join(profile.id())).map_err(words)?;
    let Some(now) = chats.now else { return Ok(vec![]) };
    past_chat(app, agent, now).await
}

/// Lines of a record with their name as it is now.
fn called(profile: &Profile, mut lines: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    for line in &mut lines {
        // From before they chose a name. Their folder still has the old one.
        if line["from"].as_str().is_some_and(|from| slug(from) == profile.id()) {
            line["from"] = profile.settings.name.clone().into();
        }
    }
    lines
}

#[derive(Serialize, PartialEq, Debug)]
struct PastChat {
    name: String,
    /// The first thing anyone said.
    first: String,
    /// Whether they can carry on with it.
    can_pick_up: bool,
}

/// Every chat but the current one, newest first.
#[tauri::command]
async fn past_chats(app: State<'_, App>, agent: String) -> Result<Vec<PastChat>> {
    let profile = app.home.open(&agent).map_err(words)?;
    let status = chameleon_daemon::status(&app.home).await.ok().flatten();
    let status = status.and_then(|all| all.agents.into_iter().find(|one| one.id == agent));
    let chatting = status.is_some_and(|status| status.state != Doing::Asleep);
    let chats = Chats::load(&app.home.run().join(profile.id())).map_err(words)?;
    // That one is already on screen.
    let current = chatting || chats.current(&profile.settings).is_some();
    let current = chats.now.as_deref().filter(|_| current);
    let can_pick_up = |name: &str| chats.id(name, &profile.settings).is_some();
    past(&profile.folder.join("transcripts"), current, can_pick_up).map_err(words)
}

fn past(
    folder: &Path,
    current: Option<&str>,
    can_pick_up: impl Fn(&str) -> bool,
) -> io::Result<Vec<PastChat>> {
    let names = Records::new(folder.into()).list()?;
    let mut chats = vec![];
    for name in names.into_iter().filter(|name| Some(name.as_str()) != current) {
        let record = BufReader::new(fs::File::open(folder.join(format!("{name}.jsonl")))?);
        let lines = record.lines().map_while(io::Result::ok);
        let mut lines = lines.filter_map(|line| serde_json::from_str(&line).ok());
        let first = lines.find_map(|line: serde_json::Value| {
            let text = line["text"].as_str()?.lines().find(|line| !line.trim().is_empty())?;
            Some(text.trim().chars().take(120).collect())
        });
        let can_pick_up = can_pick_up(&name);
        chats.extend(first.map(|first| PastChat { name, first, can_pick_up }));
    }
    Ok(chats)
}

#[tauri::command]
async fn past_chat(
    app: State<'_, App>,
    agent: String,
    name: String,
) -> Result<Vec<serde_json::Value>> {
    let profile = app.home.open(&agent).map_err(words)?;
    let folder = profile.folder.join("transcripts");
    let record = chameleon_core::files::child(&folder, &format!("{name}.jsonl"));
    Ok(called(&profile, record.and_then(lines).map_err(words)?))
}

fn lines(record: PathBuf) -> io::Result<Vec<serde_json::Value>> {
    let text = fs::read_to_string(record)?;
    // The last line can be half written.
    Ok(text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect())
}

#[tauri::command]
async fn theme(app: State<'_, App>) -> Result<Theme> {
    Theme::load(&app.home).map_err(words)
}

#[tauri::command]
fn default_theme() -> Theme {
    Theme::default()
}

#[tauri::command]
async fn save_theme(app: State<'_, App>, theme: Theme) -> Result<()> {
    theme.save(&app.home).map_err(words)
}

fn main() {
    let home = Home::find().expect("couldn't find your home folder");
    #[cfg(target_os = "linux")]
    if let Err(error) = launcher::add() {
        eprintln!("couldn't add Chameleon to the menu: {error}");
    }
    // Found now, because an update can replace it while this is running.
    let program = std::env::current_exe().unwrap_or_default();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // Made here because the clipboard can't be turned on in tauri.conf.json.
            let window = &app.config().app.windows[0];
            tauri::WebviewWindowBuilder::from_config(app, window)?
                .enable_clipboard_access()
                .build()?;
            Ok(())
        })
        .manage(App {
            home,
            chats: Mutex::default(),
            setting_up: Mutex::default(),
            forms: addons::Forms::default(),
            built: written(&program),
            program,
        })
        .invoke_handler(tauri::generate_handler![
            overview,
            switch_program,
            save_programs,
            services,
            running,
            picture,
            chosen_picture,
            change_picture,
            keep_pasted,
            start,
            restart,
            open_chat,
            told,
            would_be_told,
            send,
            change,
            need,
            newer,
            set_up,
            has_key,
            models,
            models_for,
            limits,
            fonts,
            soul,
            starts_at_login,
            set_start_at_login,
            terms,
            their_words,
            save_words,
            you,
            save_you,
            container_program,
            read_persona,
            addons::extras,
            addons::add_extra,
            addons::check_addon,
            addons::search_addon,
            addons::answer_addon,
            addons::open_link,
            addons::open_folder,
            keys::keys,
            keys::add_key,
            keys::remove_key,
            keys::give_key,
            keys::known_site,
            keys::keys_in,
            keys::bring_keys,
            keys::move_keys,
            keys::change_vault,
            check_zip,
            make_helper,
            remove_helper,
            delete,
            projects::use_projects,
            projects::add_project,
            projects::start_session,
            projects::change_project,
            projects::change_session,
            projects::drop_work,
            check_name,
            create,
            history,
            past_chats,
            past_chat,
            theme,
            default_theme,
            save_theme
        ])
        .run(tauri::generate_context!())
        .expect("couldn't open the window");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_was_pasted_for_a_day() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("pasted");
        let file = save_pasted(&folder, "data:image/png;base64,aGk=").unwrap();
        assert_eq!(
            (fs::read(&file).unwrap(), file.extension().unwrap()),
            (b"hi".into(), "png".as_ref())
        );
        for bad in ["data:image/svg+xml;base64,aGk=", "data:image/../x;base64,aGk=", "hi"] {
            assert!(save_pasted(&folder, bad).is_err());
        }
        let old = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
        fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        save_pasted(&folder, "data:image/gif;base64,aGk=").unwrap();
        assert!(!file.exists() && fs::read_dir(&folder).unwrap().count() == 1);
    }

    #[test]
    fn shows_past_chats_without_their_half_written_line() {
        let folder = tempfile::tempdir().unwrap();
        assert!(past(&folder.path().join("none"), None, |_| false).unwrap().is_empty());
        let write = |name: &str, text: &str| fs::write(folder.path().join(name), text).unwrap();
        write("2026-01-01T00-00-00.jsonl", "{\"text\":\"\\n old\"}\n");
        write("2026-01-02T00-00-00.jsonl", "{\"text\":\"new\"}\n{\"te");
        assert_eq!(lines(folder.path().join("2026-01-02T00-00-00.jsonl")).unwrap().len(), 1);
        let chat = |name: &str, first: &str, can_pick_up| PastChat {
            name: name.into(),
            first: first.into(),
            can_pick_up,
        };
        let is_old = |name: &str| name.starts_with("2026-01-01");
        let (old, new) = ("2026-01-01T00-00-00", "2026-01-02T00-00-00");
        let all = [chat(new, "new", false), chat(old, "old", true)];
        assert_eq!(past(folder.path(), None, is_old).unwrap(), all);
        assert_eq!(past(folder.path(), Some(new), is_old).unwrap(), all[1..]);
    }
}
