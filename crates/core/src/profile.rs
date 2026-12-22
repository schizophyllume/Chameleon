//! Agent profiles: `~/chameleon/profiles/<agent>/`.

use crate::files::{self, invalid};
use crate::{access::Access, heartbeat::Heartbeat, instructions, keepsakes::Keepsakes};
use crate::{memory::Memory, secrets, transcript::Transcript};
use chameleon_engine::{Agent, Engine, ToolServer, pi::Source};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Everything Chameleon keeps, usually `~/chameleon`.
#[derive(Debug, Clone)]
pub struct Home(PathBuf);

impl Home {
    /// `CHAMELEON_HOME`, or `chameleon` in the user's home folder.
    pub fn find() -> io::Result<Home> {
        if let Some(path) = std::env::var_os("CHAMELEON_HOME").filter(|path| !path.is_empty()) {
            return Ok(Home(std::path::absolute(path)?));
        }
        let user = std::env::home_dir().ok_or_else(|| invalid("can't find your home folder"))?;
        Ok(Home(user.join("chameleon")))
    }

    pub fn at(path: impl Into<PathBuf>) -> Home {
        Home(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Working files, which can be deleted while Chameleon isn't running.
    pub fn run(&self) -> PathBuf {
        self.0.join("run")
    }

    /// Makes the folders Chameleon needs, private to this user.
    pub fn prepare(&self) -> io::Result<()> {
        fs::create_dir_all(self.profiles())?;
        fs::create_dir_all(self.run())?;
        keep_private(&self.0)
    }

    fn profiles(&self) -> PathBuf {
        self.0.join("profiles")
    }

    /// The folder names of every agent.
    pub fn agents(&self) -> io::Result<Vec<String>> {
        files::list(&self.profiles())
    }

    /// Finds an agent by name or folder name.
    pub fn open(&self, name: &str) -> io::Result<Profile> {
        let id = files::slug(name);
        let folder = self.profiles().join(&id);
        if id.is_empty() || !folder.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("there's no agent called {name}"),
            ));
        }
        Profile::load(folder)
    }

    /// Checks a name before the rest of setup.
    pub fn check_name(&self, name: &str) -> io::Result<()> {
        let id = files::slug(name);
        if id.is_empty() {
            return Err(invalid("a name needs at least one letter or number"));
        }
        if self.profiles().join(&id).exists() {
            return Err(invalid(format!("there's already an agent in the folder \"{id}\"")));
        }
        Ok(())
    }

    /// Makes a new agent. Nothing is left behind if it fails.
    pub fn create(&self, new: NewAgent) -> io::Result<Profile> {
        self.check_name(&new.settings.name)?;
        let id = files::slug(&new.settings.name);
        self.prepare()?;
        let building = self.profiles().join(format!(".new-{id}"));
        if building.exists() {
            fs::remove_dir_all(&building)?;
        }
        let result = new.write(&building).and_then(|()| {
            let folder = self.profiles().join(&id);
            fs::rename(&building, &folder)?;
            Profile::load(folder)
        });
        if result.is_err() {
            let _ = fs::remove_dir_all(&building);
        }
        result
    }
}

#[cfg(unix)]
fn keep_private(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
}

/// On Windows, a user's home folder is already private.
#[cfg(not(unix))]
fn keep_private(_folder: &Path) -> io::Result<()> {
    Ok(())
}

/// `profile.toml`. An unknown setting is an error, so a typo can't be silently ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub name: String,
    /// What they call the person they talk to.
    pub user: Option<String>,
    pub memory: MemoryStyle,
    pub transcripts: bool,
    pub keepsakes: bool,
    /// How long the model's provider remembers what's already been said.
    #[serde(default)]
    pub cache: Cache,
    pub engine: EngineSettings,
    #[serde(default)]
    pub access: Access,
    pub heartbeat: Option<Heartbeat>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Cache {
    #[serde(rename = "5m")]
    Short,
    #[default]
    #[serde(rename = "1h")]
    Long,
}

/// A change to one setting of an agent that already exists.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "set", content = "to", rename_all = "snake_case")]
pub enum Setting {
    /// None turns it off.
    Heartbeat(Option<Heartbeat>),
    Cache(Cache),
    /// None is the engine's default.
    Model(Option<String>),
    Access(Access),
    /// What they call the user.
    User(Option<String>),
    /// Who they are, in `SOUL.md`.
    Soul(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryStyle {
    /// One file the agent always sees.
    File,
    /// That file, and an archive the agent searches when it needs to.
    Archive,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum EngineSettings {
    Claude {
        model: Option<String>,
    },
    Codex {
        model: Option<String>,
    },
    Antigravity {},
    /// An API provider pi knows, such as openrouter.
    Provider {
        provider: String,
        model: String,
    },
    /// A local server or a reseller.
    Endpoint {
        url: String,
        model: String,
    },
}

impl EngineSettings {
    /// Its `kind` in `profile.toml`.
    pub fn kind(&self) -> &'static str {
        match self {
            EngineSettings::Claude { .. } => "claude",
            EngineSettings::Codex { .. } => "codex",
            EngineSettings::Antigravity {} => "antigravity",
            EngineSettings::Provider { .. } => "provider",
            EngineSettings::Endpoint { .. } => "endpoint",
        }
    }

    /// What the engine's key is saved under in the system keyring. Agents share keys.
    pub fn key_name(&self) -> Option<&str> {
        match self {
            EngineSettings::Provider { provider, .. } => Some(provider),
            EngineSettings::Endpoint { url, .. } => Some(url),
            _ => None,
        }
    }

    /// Whether `cache` does anything. The other engines decide for themselves.
    pub fn has_cache_setting(&self) -> bool {
        matches!(self, EngineSettings::Claude { .. } | EngineSettings::Provider { .. })
    }

    /// Whether the model can be chosen here.
    pub fn has_model_setting(&self) -> bool {
        !matches!(self, EngineSettings::Antigravity {})
    }

    fn model(&self) -> Option<&String> {
        match self {
            EngineSettings::Claude { model } | EngineSettings::Codex { model } => model.as_ref(),
            EngineSettings::Antigravity {} => None,
            EngineSettings::Provider { model, .. } | EngineSettings::Endpoint { model, .. } => {
                Some(model)
            }
        }
    }

    /// Reads the engine's key from the system keyring if it uses one.
    fn engine(&self) -> io::Result<Engine> {
        Ok(match self {
            EngineSettings::Claude { .. } => Engine::Claude,
            EngineSettings::Codex { .. } => Engine::Codex,
            EngineSettings::Antigravity {} => Engine::Antigravity,
            EngineSettings::Provider { provider, .. } => Engine::Pi(Source::Provider {
                name: provider.clone(),
                key: secrets::get(provider)?,
            }),
            EngineSettings::Endpoint { url, .. } => {
                Engine::Pi(Source::Endpoint { url: url.clone(), key: secrets::get(url)? })
            }
        })
    }
}

/// The exact model an engine last said it was running. Saved, so it's known while they rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExactModel {
    /// The settings it was for. With any others, it says nothing.
    pub engine: EngineSettings,
    pub name: String,
}

impl ExactModel {
    /// None if it isn't known. It's only for show, so a damaged file isn't a problem.
    pub fn load(run: &Path) -> Option<ExactModel> {
        serde_json::from_str(&files::read(&run.join("model.json")).ok()?).ok()
    }

    pub fn save(&self, run: &Path) -> io::Result<()> {
        files::write(&run.join("model.json"), &serde_json::to_string(self)?)
    }
}

/// The answers from setup.
#[derive(Debug, Clone)]
pub struct NewAgent {
    pub settings: Settings,
    /// Who they are, for `SOUL.md`. Can be empty.
    pub soul: String,
    pub picture: Option<PathBuf>,
}

impl NewAgent {
    fn write(&self, folder: &Path) -> io::Result<()> {
        fs::create_dir(folder)?;
        let settings = toml::to_string(&self.settings).map_err(io::Error::other)?;
        fs::write(folder.join("profile.toml"), settings)?;
        fs::write(folder.join("SOUL.md"), format!("{}\n", self.soul.trim()))?;
        if let Some(picture) = &self.picture {
            fs::copy(picture, folder.join(format!("picture.{}", picture_type(picture)?)))?;
        }
        if self.settings.memory != MemoryStyle::None {
            fs::create_dir(folder.join("memory"))?;
            fs::write(folder.join("memory/MEMORY.md"), "")?;
        }
        if self.settings.memory == MemoryStyle::Archive {
            fs::create_dir(folder.join("memory/archive"))?;
        }
        if self.settings.keepsakes {
            fs::create_dir(folder.join("keepsakes"))?;
        }
        if self.settings.transcripts {
            fs::create_dir(folder.join("transcripts"))?;
        }
        Ok(())
    }
}

/// The kind of picture a file is, from its name. Only kinds the window can show.
pub fn picture_type(file: &Path) -> io::Result<&'static str> {
    let extension = file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    match extension.as_str() {
        "png" => Ok("png"),
        "jpg" | "jpeg" => Ok("jpeg"),
        "webp" => Ok("webp"),
        "gif" => Ok("gif"),
        _ => Err(invalid("a picture has to be a png, jpg, webp or gif")),
    }
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub folder: PathBuf,
    pub settings: Settings,
}

impl Profile {
    pub fn load(folder: PathBuf) -> io::Result<Profile> {
        let path = folder.join("profile.toml");
        let explain = |error: String| invalid(format!("{}: {error}", path.display()));
        let settings = fs::read_to_string(&path).map_err(|error| explain(error.to_string()))?;
        let settings = toml::from_str(&settings).map_err(|error| explain(error.to_string()))?;
        Ok(Profile { folder, settings })
    }

    /// Changes one setting in `profile.toml` and leaves the rest of the file, with any comments,
    /// as the user wrote it. A new model or cache time starts with the agent's next chat.
    pub fn change(&mut self, setting: Setting) -> io::Result<()> {
        let path = self.folder.join("profile.toml");
        let mut file: toml_edit::DocumentMut =
            fs::read_to_string(&path)?.parse().map_err(io::Error::other)?;
        match setting {
            Setting::Heartbeat(None) => {
                file.remove("heartbeat");
            }
            Setting::Heartbeat(Some(Heartbeat { every, message })) => {
                file["heartbeat"]["every"] = toml_edit::value(String::from(every));
                file["heartbeat"]["message"] = toml_edit::value(message);
                // Otherwise a new one is written on a single line.
                if let Some(inline) = file["heartbeat"].as_inline_table() {
                    file["heartbeat"] = toml_edit::Item::Table(inline.clone().into_table());
                }
            }
            Setting::Cache(cache) => {
                file["cache"] = toml_edit::value(match cache {
                    Cache::Short => "5m",
                    Cache::Long => "1h",
                });
            }
            Setting::Access(Access { folders, shell, ask }) => {
                let folders = folders.iter().map(|folder| folder.display().to_string());
                file["access"]["folders"] = toml_edit::value(toml_edit::Array::from_iter(folders));
                file["access"]["shell"] = toml_edit::value(shell);
                file["access"]["ask"] = toml_edit::value(ask);
            }
            Setting::User(Some(user)) => file["user"] = toml_edit::value(user),
            Setting::User(None) => {
                file.remove("user");
            }
            Setting::Soul(soul) => {
                return files::write(&self.folder.join("SOUL.md"), &format!("{}\n", soul.trim()));
            }
            Setting::Model(Some(model)) => file["engine"]["model"] = toml_edit::value(model),
            Setting::Model(None) => {
                file["engine"].as_table_like_mut().map(|engine| engine.remove("model"));
            }
        }
        let text = file.to_string();
        // Checked before it's saved, so a bad change can't break the agent.
        self.settings = toml::from_str(&text).map_err(|error| invalid(error.message()))?;
        files::write(&path, &text)
    }

    pub fn soul(&self) -> io::Result<String> {
        files::read(&self.folder.join("SOUL.md"))
    }

    pub fn picture(&self) -> io::Result<Option<PathBuf>> {
        let mut files = files::list(&self.folder)?.into_iter().map(|name| self.folder.join(name));
        Ok(files.find(|file| {
            file.file_stem() == Some("picture".as_ref()) && picture_type(file).is_ok()
        }))
    }

    pub fn memory(&self) -> Option<Memory> {
        let archive = match self.settings.memory {
            MemoryStyle::None => return None,
            MemoryStyle::File => false,
            MemoryStyle::Archive => true,
        };
        Some(Memory::new(self.folder.join("memory"), archive))
    }

    pub fn keepsakes(&self) -> Option<Keepsakes> {
        self.settings.keepsakes.then(|| Keepsakes::new(self.folder.join("keepsakes")))
    }

    /// The profile's folder name.
    pub fn id(&self) -> String {
        self.folder.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn has_tools(&self) -> bool {
        let settings = &self.settings;
        settings.memory != MemoryStyle::None || settings.keepsakes || settings.access.any()
    }

    /// Gets ready for a new chat. `tools` gives the agent its tools.
    pub fn open_chat(&self, home: &Home, tools: ToolServer) -> io::Result<Chat> {
        let run = home.run().join(self.id());
        let received = run.join("received");
        if received.exists() {
            fs::remove_dir_all(&received)?;
        }
        fs::create_dir_all(&received)?;
        let cwd = run.join("work");
        fs::create_dir_all(&cwd)?;
        let agent = Agent {
            instructions: instructions::write(self)?,
            model: self.settings.engine.model().cloned(),
            tools: self.has_tools().then_some(tools),
            long_cache: self.settings.cache == Cache::Long,
            cwd,
            scratch: run,
        };
        let transcript = match self.settings.transcripts {
            true => Some(Transcript::create(&self.folder.join("transcripts"))?),
            false => None,
        };
        Ok(Chat { engine: self.settings.engine.engine()?, agent, received, transcript })
    }
}

/// Everything one chat needs.
pub struct Chat {
    pub engine: Engine,
    pub agent: Agent,
    /// Files the user gives the agent. Cleared at the start of every chat.
    pub received: PathBuf,
    pub transcript: Option<Transcript>,
}

impl Chat {
    /// Copies a file to where the agent's tools can reach it. Returns the copy.
    pub fn give(&self, file: &Path) -> io::Result<PathBuf> {
        let name = file.file_name().ok_or_else(|| invalid("that isn't a file"))?;
        let name = name.to_string_lossy();
        let name = name.trim_start_matches('.');
        let mut copy = files::child(&self.received, name)?;
        let mut number = 2;
        while copy.exists() {
            copy = files::child(&self.received, &format!("{number}-{name}"))?;
            number += 1;
        }
        fs::copy(file, &copy)?;
        Ok(copy)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn agent(name: &str) -> NewAgent {
        NewAgent {
            settings: Settings {
                name: name.into(),
                user: Some("Robin".into()),
                memory: MemoryStyle::Archive,
                transcripts: true,
                keepsakes: true,
                cache: Cache::Long,
                engine: EngineSettings::Claude { model: None },
                access: Access::default(),
                heartbeat: None,
            },
            soul: "A quiet moth.".into(),
            picture: None,
        }
    }

    fn tools() -> ToolServer {
        ToolServer { program: "chameleon".into(), args: vec![] }
    }

    #[test]
    fn changes_one_setting_and_leaves_the_rest_alone() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("chameleon"));
        let mut moth = home.create(agent("Moth")).unwrap();
        let path = moth.folder.join("profile.toml");
        let old = fs::read_to_string(&path).unwrap().replace("cache = \"1h\"\n", "");
        fs::write(&path, format!("# my moth\n{old}")).unwrap();
        assert_eq!(home.open("moth").unwrap().settings.cache, Cache::Long, "the default");

        let beat = Heartbeat {
            every: "2h".to_string().try_into().unwrap(),
            message: "say \"hi\"\nor rest".into(),
        };
        moth.change(Setting::Heartbeat(Some(beat.clone()))).unwrap();
        moth.change(Setting::Cache(Cache::Short)).unwrap();
        moth.change(Setting::Model(Some("haiku".into()))).unwrap();
        let access = Access { folders: vec!["/home/a b".into()], shell: true, ask: false };
        moth.change(Setting::Access(access.clone())).unwrap();
        moth.change(Setting::User(Some("Bee".into()))).unwrap();
        moth.change(Setting::Soul("A loud moth.".into())).unwrap();
        assert_eq!(moth.soul().unwrap(), "A loud moth.\n");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# my moth\n") && text.contains("[heartbeat]\n"), "{text}");
        let read = home.open("moth").unwrap().settings;
        assert_eq!(read, moth.settings);
        assert_eq!((read.heartbeat, read.cache), (Some(beat), Cache::Short));
        assert_eq!((read.access, read.user), (access, Some("Bee".into())));
        assert_eq!(read.engine, EngineSettings::Claude { model: Some("haiku".into()) });

        moth.change(Setting::Heartbeat(None)).unwrap();
        moth.change(Setting::Model(None)).unwrap();
        let read = home.open("moth").unwrap().settings;
        assert_eq!((read.heartbeat, read.engine), (None, EngineSettings::Claude { model: None }));
    }

    #[test]
    fn a_change_that_would_break_an_agent_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("chameleon"));
        let mut new = agent("Moth");
        let provider = EngineSettings::Provider { provider: "p".into(), model: "m".into() };
        new.settings.engine = provider.clone();
        let mut moth = home.create(new).unwrap();
        assert!(moth.change(Setting::Model(None)).is_err(), "a provider needs a model");
        assert_eq!(moth.settings.engine, provider);
        assert_eq!(home.open("moth").unwrap().settings.engine, provider);
    }

    #[test]
    fn makes_and_finds_an_agent() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("chameleon"));
        assert!(home.agents().unwrap().is_empty());
        let made = home.create(agent("Little Moth")).unwrap();
        assert!(made.folder.ends_with("profiles/little-moth"));
        assert_eq!(home.agents().unwrap(), ["little-moth"]);
        assert_eq!(home.open("little moth").unwrap().settings, agent("Little Moth").settings);
        assert!(home.create(agent("little-moth")).is_err(), "never overwrites an agent");
        assert!(home.open("..").is_err());
    }

    #[test]
    fn finds_their_picture_whatever_the_file_was_called() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("chameleon"));
        assert_eq!(home.create(agent("Newt")).unwrap().picture().unwrap(), None);
        let mut new = agent("Moth");
        new.picture = Some(folder.path().join("Me.svg"));
        assert!(home.create(new.clone()).is_err(), "the window can't show it");
        let photo = folder.path().join("Me.JPG");
        fs::write(&photo, "jpg").unwrap();
        new.picture = Some(photo);
        let moth = home.create(new).unwrap();
        assert_eq!(moth.picture().unwrap(), Some(moth.folder.join("picture.jpeg")));
    }

    #[test]
    fn a_failed_setup_leaves_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path());
        let mut new = agent("Moth");
        new.picture = Some("/does/not/exist.png".into());
        assert!(home.create(new).is_err());
        assert_eq!(fs::read_dir(home.profiles()).unwrap().count(), 0);
        assert!(home.create(agent("Moth")).is_ok());
    }

    #[test]
    fn only_makes_what_was_chosen() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path());
        let mut new = agent("Plain");
        new.settings.memory = MemoryStyle::None;
        new.settings.keepsakes = false;
        new.settings.transcripts = false;
        let profile = home.create(new).unwrap();
        assert_eq!(files::list(&profile.folder).unwrap(), ["SOUL.md", "profile.toml"]);
        let chat = profile.open_chat(&home, tools()).unwrap();
        assert!(chat.agent.tools.is_none() && chat.transcript.is_none());
    }

    #[test]
    fn every_engine_survives_saving() {
        for engine in [
            EngineSettings::Codex { model: Some("m".into()) },
            EngineSettings::Antigravity {},
            EngineSettings::Provider { provider: "openrouter".into(), model: "m".into() },
            EngineSettings::Endpoint { url: "http://localhost/v1".into(), model: "m".into() },
        ] {
            let mut settings = agent("a").settings;
            settings.engine = engine;
            let saved = toml::to_string(&settings).unwrap();
            assert_eq!(toml::from_str::<Settings>(&saved).unwrap(), settings);
        }
    }

    #[test]
    fn typos_are_errors() {
        let saved = toml::to_string(&agent("a").settings).unwrap();
        assert!(toml::from_str::<Settings>(&format!("transcript = true\n{saved}")).is_err());
        assert!(toml::from_str::<Settings>(&format!("{saved}\nmodle = \"x\"")).is_err());
    }

    #[test]
    fn older_profiles_still_open() {
        let old = "name = \"a\"\nmemory = \"none\"\ntranscripts = false\nkeepsakes = false\n\
                   [engine]\nkind = \"claude\"\n";
        let settings: Settings = toml::from_str(old).unwrap();
        assert!(settings.user.is_none() && !settings.access.any() && settings.access.ask);
    }

    #[test]
    fn giving_two_files_with_one_name_keeps_both() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("home"));
        let profile = home.create(agent("Moth")).unwrap();
        let chat = profile.open_chat(&home, tools()).unwrap();
        let file = folder.path().join("leaf.txt");
        fs::write(&file, "green").unwrap();
        assert!(chat.give(&file).unwrap().ends_with("leaf.txt"));
        assert!(chat.give(&file).unwrap().ends_with("2-leaf.txt"));
    }
}
