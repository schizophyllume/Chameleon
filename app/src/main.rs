//! The window. Like the terminal, it's only a client: agents live in the daemon, and closing
//! this doesn't stop them.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod theme;

use base64::{Engine, engine::general_purpose::STANDARD};
use chameleon_core::access::Access;
use chameleon_core::config::{Config, Words};
use chameleon_core::heartbeat::Heartbeat;
use chameleon_core::profile::{
    Cache, EngineSettings, Home, NewAgent, Profile, Setting, Settings, picture_type,
};
use chameleon_core::secrets;
use chameleon_daemon::connect;
use chameleon_daemon::wire::{AgentStatus, Do, Models, Open, Update};
use chameleon_engine::models::Model;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::{fs, io};
use tauri::{State, ipc::Channel};
use theme::Theme;
use tokio::sync::mpsc;

/// The page shows these, so they're plain words.
type Result<T> = std::result::Result<T, String>;

fn words(error: impl ToString) -> String {
    error.to_string()
}

struct App {
    home: Home,
    /// One open chat for each agent the user has looked at.
    chats: Mutex<HashMap<String, mpsc::UnboundedSender<Do>>>,
}

#[derive(Serialize)]
struct Card {
    id: String,
    /// Their engine's `kind` in `profile.toml`.
    kind: &'static str,
    name: String,
    /// What they call the user.
    user: Option<String>,
    engine: &'static str,
    model: Option<String>,
    can_choose_model: bool,
    /// What their engine says it's really running.
    exact_model: Option<String>,
    /// None if their engine decides.
    cache: Option<Cache>,
    heartbeat: Option<Heartbeat>,
    access: Access,
    transcripts: bool,
    /// None while Chameleon isn't running.
    status: Option<AgentStatus>,
    /// Why their profile can't be read.
    broken: Option<String>,
}

#[derive(Serialize)]
struct Overview {
    running: bool,
    agents: Vec<Card>,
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
    let mut statuses: HashMap<_, _> = status
        .into_iter()
        .flat_map(|status| status.agents)
        .map(|agent| (agent.id.clone(), agent))
        .collect();
    let ids = match app.home.agents() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => vec![],
        ids => ids.map_err(words)?,
    };
    let agents = ids.into_iter().map(|id| {
        let status = statuses.remove(&id);
        match app.home.open(&id) {
            Ok(Profile { settings, .. }) => {
                let can_choose_model = settings.engine.has_model_setting();
                let cache = settings.engine.has_cache_setting().then_some(settings.cache);
                let exact_model = status
                    .as_ref()
                    .and_then(|status| status.model.as_ref())
                    .filter(|exact| exact.engine == settings.engine)
                    .map(|exact| exact.name.clone());
                let kind = settings.engine.kind();
                let (engine, model) = engine(settings.engine);
                Card {
                    id,
                    kind,
                    name: settings.name,
                    user: settings.user,
                    engine,
                    model,
                    can_choose_model,
                    exact_model,
                    cache,
                    heartbeat: settings.heartbeat,
                    access: settings.access,
                    transcripts: settings.transcripts,
                    status,
                    broken: None,
                }
            }
            Err(error) => Card {
                name: id.clone(),
                id,
                kind: "",
                user: None,
                engine: "",
                model: None,
                can_choose_model: false,
                exact_model: None,
                cache: None,
                heartbeat: None,
                access: Access::default(),
                transcripts: false,
                status,
                broken: Some(error.to_string()),
            },
        }
    });
    Ok(Overview { running, agents: agents.collect() })
}

/// An agent's picture as a `data:` address, if they have one.
#[tauri::command]
async fn picture(app: State<'_, App>, agent: String) -> Result<Option<String>> {
    let picture = app.home.open(&agent).and_then(|profile| profile.picture()).map_err(words)?;
    picture.map(|file| read_picture(&file)).transpose()
}

/// A picture the user just chose, to show before anything is saved.
#[tauri::command]
async fn chosen_picture(file: PathBuf) -> Result<String> {
    read_picture(&file)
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

/// Opens a chat. Everything that happens in it goes to `updates` until it closes.
#[tauri::command]
async fn open_chat(app: State<'_, App>, agent: String, updates: Channel<Update>) -> Result<()> {
    let open = Open::Chat { agent: agent.clone() };
    let mut connection = connect(&app.home, &open).await.map_err(words)?;
    let (sender, mut requests) = mpsc::unbounded_channel::<Do>();
    // Replacing an older one closes it.
    app.chats.lock().unwrap().insert(agent, sender);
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
fn send(app: State<'_, App>, agent: &str, request: Do) -> Result<()> {
    let sent = app.chats.lock().unwrap().get(agent).map(|chat| chat.send(request));
    match sent {
        Some(Ok(())) => Ok(()),
        _ => Err("that chat isn't connected".into()),
    }
}

#[tauri::command]
async fn change(app: State<'_, App>, agent: String, setting: serde_json::Value) -> Result<()> {
    // Read here, because Tauri puts its own words in front of what's wrong.
    let setting: Setting = serde_json::from_value(setting).map_err(words)?;
    app.home.open(&agent).and_then(|mut profile| profile.change(setting)).map_err(words)
}

/// Which kinds of engine are ready to use, by their names in `profile.toml`.
#[tauri::command]
async fn engines(app: State<'_, App>) -> Result<HashMap<&'static str, bool>> {
    let path = terminal_path().await.or_else(|| std::env::var_os("PATH"));
    let has = |program: &str| which::which_in(program, path.as_ref(), app.home.path()).is_ok();
    // Chameleon's own copy, where it tells people to install it.
    let pi = has("pi") || app.home.path().join("engines/node_modules/.bin/pi").exists();
    Ok(HashMap::from([
        ("claude", has("claude")),
        ("codex", has("codex")),
        ("antigravity", has("agy")),
        ("provider", pi),
        ("endpoint", pi),
    ]))
}

async fn list_models(home: &Home, engine: EngineSettings, key: Option<String>) -> Result<Models> {
    let mut daemon = connect(home, &Open::Models { engine, key }).await.map_err(words)?;
    daemon.next().await.map_err(words)?.ok_or_else(|| "Chameleon stopped".into())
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

/// Makes a new agent and returns their ID. An empty key keeps the one that's saved.
#[tauri::command]
async fn create(
    app: State<'_, App>,
    settings: serde_json::Value,
    soul: String,
    picture: Option<PathBuf>,
    key: String,
) -> Result<String> {
    let settings: Settings = serde_json::from_value(settings).map_err(words)?;
    if chameleon_engine::pi::is_claude_plan_login(&key) {
        return Err(
            "That's a Claude plan login, not an API key. For a plan, use Claude Code.".into()
        );
    }
    let home = app.home.clone();
    let made = tauri::async_runtime::spawn_blocking(move || {
        home.check_name(&settings.name)?;
        // The key first: if the keyring fails, there's no half-working agent.
        if let (Some(name), false) = (settings.engine.key_name(), key.is_empty()) {
            secrets::set(name, &key)?;
        }
        home.create(NewAgent { settings, soul, picture })
    });
    Ok(made.await.map_err(words)?.map_err(words)?.id())
}

/// The newest transcript, for showing a chat that's already going.
#[tauri::command]
async fn history(app: State<'_, App>, agent: String) -> Result<Vec<serde_json::Value>> {
    let folder = app.home.open(&agent).map_err(words)?.folder.join("transcripts");
    newest(folder).map_err(words)
}

fn newest(folder: PathBuf) -> io::Result<Vec<serde_json::Value>> {
    let names = match chameleon_core::files::list(&folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        names => names?,
    };
    let Some(name) = names.into_iter().filter(|name| name.ends_with(".jsonl")).max() else {
        return Ok(vec![]);
    };
    let text = fs::read_to_string(folder.join(name))?;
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
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(App { home, chats: Mutex::default() })
        .invoke_handler(tauri::generate_handler![
            overview,
            picture,
            chosen_picture,
            start,
            open_chat,
            send,
            change,
            engines,
            has_key,
            models,
            models_for,
            fonts,
            soul,
            starts_at_login,
            set_start_at_login,
            their_words,
            save_words,
            check_name,
            create,
            history,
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
    fn shows_the_newest_chat_without_its_half_written_line() {
        let folder = tempfile::tempdir().unwrap();
        assert!(newest(folder.path().join("none")).unwrap().is_empty());
        let write = |name: &str, text: &str| fs::write(folder.path().join(name), text).unwrap();
        write("2026-01-01T10-00-00.jsonl", "{\"text\":\"old\"}\n");
        write("2026-01-02T10-00-00.jsonl", "{\"text\":\"new\"}\n{\"tex");
        let lines = newest(folder.path().into()).unwrap();
        assert_eq!(lines, [serde_json::json!({"text": "new"})]);
    }
}
