//! Agent profiles: `~/chameleon/profiles/<agent>/`.

use crate::access::{Access, Ask, Reach};
use crate::addons::Addon;
use crate::answers::{self, Answer, Answers};
use crate::config::Config;
use crate::files::{self, invalid};
use crate::helpers::Helps;
use crate::instructions::{self, CHANGEABLE, Changes};
use crate::missed::Missed;
use crate::skills::Skill;
use crate::userkeys::{self, UserKey};
use crate::wake::Rule;
use crate::{
    chats::Chats,
    memory::Memory,
    secrets,
    transcript::{Records, Transcript},
};
use crate::{heartbeat::Heartbeat, keepsakes::Keepsakes};
use chameleon_engine::{Agent, Engine, ToolServer, Web, pi::Source};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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

    /// Where someone's folder is, or would be.
    pub fn folder_of(&self, name: &str) -> PathBuf {
        self.profiles().join(files::slug(name))
    }

    /// Whether the questions that are only asked once have been.
    pub fn is_set_up(&self) -> bool {
        self.0.join("config.toml").exists()
    }

    /// The folder names of every agent.
    pub fn agents(&self) -> io::Result<Vec<String>> {
        files::list(&self.profiles())
    }

    /// Finds an agent by name or folder name.
    pub fn open(&self, name: &str) -> io::Result<Profile> {
        let id = files::slug(name);
        let folder = self.profiles().join(&id);
        if !id.is_empty() && folder.is_dir() {
            return Profile::load(folder);
        }
        self.named(&id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("there's no agent called {name}"))
        })
    }

    /// Someone whose folder still has another name, because they chose theirs later.
    fn named(&self, id: &str) -> Option<Profile> {
        let all = self.agents().unwrap_or_default().into_iter();
        let mut all = all.filter_map(|agent| Profile::load(self.profiles().join(agent)).ok());
        all.find(|profile| !id.is_empty() && files::slug(&profile.settings.name) == id)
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
        if let Some(other) = self.named(&id) {
            return Err(invalid(format!("there's already someone called {}", other.settings.name)));
        }
        Ok(())
    }

    /// What to call someone until they choose a name.
    fn unnamed(&self) -> io::Result<String> {
        let name = Config::load(self)?.words.apply("New agent");
        let taken = |name: &String| self.check_name(name).is_err();
        let mut next = std::iter::once(name.clone()).chain((2..).map(|n| format!("{name} {n}")));
        Ok(next.find(|name| !taken(name)).unwrap_or(name))
    }

    /// Makes a new agent. Nothing is left behind if it fails.
    pub fn create(&self, mut new: NewAgent) -> io::Result<Profile> {
        if new.settings.up_to_them.contains(&Own::Name) {
            new.settings.name = self.unnamed()?;
        }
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

impl Home {
    /// Deletes an agent for good. They have to be stopped first.
    pub fn delete(&self, agent: &Profile) -> io::Result<()> {
        for answers in agent.settings.addon_settings.values() {
            answers::forget_replaced(answers, &Answers::new())?;
        }
        userkeys::leave(self, &agent.id())?;
        // Moved first, so nobody finds half an agent if this fails.
        let gone = self.profiles().join(format!(".gone-{}", agent.id()));
        remove(&gone)?;
        fs::rename(&agent.folder, &gone)?;
        // Someone new with the same name shouldn't get what was waiting for this one.
        remove(&self.run().join(agent.id()))?;
        remove(&gone)
    }
}

fn remove(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(io::Error::new(error.kind(), format!("{}: {error}", folder.display())))
        }
        _ => Ok(()),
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
    /// Such as `she/her`. Without any, they're "they".
    pub pronouns: Option<String>,
    /// Put to sleep by the user: nothing reaches them, and all of it is kept.
    #[serde(default, skip_serializing_if = "is_no")]
    pub asleep: bool,
    /// What the user leaves for them to choose. Each goes from here once it's chosen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub up_to_them: Vec<Own>,
    pub memory: MemoryStyle,
    /// Whether a copy of them reads each chat over and saves what they missed.
    #[serde(default)]
    pub background_review: bool,
    /// Whether they can change their own personality and pronouns.
    #[serde(default = "yes")]
    pub can_edit_self: bool,
    /// Whether each message says when it was sent.
    #[serde(default)]
    pub tell_time: bool,
    /// The full record of every chat.
    pub transcripts: bool,
    /// Keeps the record from the agent, so only the user sees it.
    #[serde(default)]
    pub private_transcripts: bool,
    pub keepsakes: bool,
    /// How long the model's provider remembers what's already been said.
    #[serde(default)]
    pub cache: Cache,
    /// Add-ons that are on for them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addons: Vec<String>,
    /// What the user answered each add-on, by its ID. Kept while it's off.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub addon_settings: BTreeMap<String, Answers>,
    /// Tools the user turned off, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools_off: Vec<String>,
    /// What they can use of the engine's own web tools. See [`EngineSettings::web`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web: Vec<Web>,
    /// Skills they can read, besides the ones their add-ons bring.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// What happens to things that don't wake them.
    #[serde(default)]
    pub missed: Missed,
    /// How hard they think, in the engine's own word for it. None is the engine's default.
    pub effort: Option<String>,
    pub engine: EngineSettings,
    #[serde(default)]
    pub access: Access,
    pub heartbeat: Option<Heartbeat>,
    /// What wakes them, besides the user and their heartbeat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wake: Vec<Rule>,
    /// Set if they're a helper that Chameleon made.
    pub helps: Option<Helps>,
}

impl Settings {
    pub fn can_use(&self, tool: &str) -> bool {
        self.tools_off.iter().all(|off| off != tool)
    }

    /// The program that saves their chats. Without the full record, nothing does.
    pub fn keeps_chats(&self) -> Option<&'static str> {
        self.engine.keeper().filter(|_| self.transcripts)
    }

    /// With a tool that's off, the setting it belongs to is off too.
    pub fn in_effect(mut self) -> Settings {
        self.access.shell &= self.can_use("run_command");
        self.can_edit_self &= self.can_use("edit_personality");
        let next = self.can_use("set_next_heartbeat");
        let rewrite = self.can_use("rewrite_heartbeat");
        if let Some(heartbeat) = &mut self.heartbeat {
            heartbeat.can_choose_next &= next;
            heartbeat.can_rewrite &= rewrite;
        }
        self
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Cache {
    #[serde(rename = "5m")]
    Short,
    #[default]
    #[serde(rename = "1h")]
    Long,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Own {
    Name,
    Pronouns,
}

fn is_no(on: &bool) -> bool {
    !on
}

fn yes() -> bool {
    true
}

impl Setting {
    /// The tools it says they should have.
    fn wants(&self) -> Vec<&'static str> {
        let all = match self {
            Setting::Access(access) => vec![(access.shell, "run_command")],
            Setting::CanEditSelf(can) => {
                vec![(*can, "edit_personality"), (*can, "change_pronouns")]
            }
            Setting::UpToThem(own) => vec![
                (own.contains(&Own::Name), "choose_name"),
                (own.contains(&Own::Pronouns), "change_pronouns"),
            ],
            Setting::Heartbeat(Some(heartbeat)) => vec![
                (heartbeat.can_choose_next, "set_next_heartbeat"),
                (heartbeat.can_rewrite, "rewrite_heartbeat"),
            ],
            _ => vec![],
        };
        all.into_iter().filter_map(|(wanted, tool)| wanted.then_some(tool)).collect()
    }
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
    /// None is the engine's default.
    Effort(Option<String>),
    Access(Access),
    /// Who they are, in `SOUL.md`.
    Soul(String),
    PrivateTranscripts(bool),
    Addons(Vec<String>),
    /// For the add-on with this ID. See [`Profile::answer`] for new secrets.
    AddonSettings(String, Answers),
    Skills(Vec<String>),
    Wake(Vec<Rule>),
    Missed(Missed),
    BackgroundReview(bool),
    CanEditSelf(bool),
    Asleep(bool),
    /// Their folder keeps the name it had.
    Name(String),
    /// None is "they".
    Pronouns(Option<String>),
    UpToThem(Vec<Own>),
    TellTime(bool),
    ToolsOff(Vec<String>),
    Web(Vec<Web>),
    /// Their own words for a part of what they're told. None goes back to Chameleon's.
    Prompt(String, Option<String>),
    /// Which helper waits to hear from this one.
    #[serde(skip)]
    AskedBy(Option<String>),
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

    /// Whether `effort` does anything.
    pub fn has_effort_setting(&self) -> bool {
        !matches!(self, EngineSettings::Antigravity {} | EngineSettings::Endpoint { .. })
    }

    /// The web tools it has that can be switched. Codex's search opens pages too.
    pub fn web(&self) -> &'static [Web] {
        match self {
            EngineSettings::Claude { .. } => &[Web::Search, Web::Open],
            EngineSettings::Codex { .. } => &[Web::Search],
            _ => &[],
        }
    }

    /// The program that can save chats for it. Antigravity's can't be carried on with yet.
    pub fn keeper(&self) -> Option<&'static str> {
        match self {
            EngineSettings::Claude { .. } => Some("claude"),
            EngineSettings::Codex { .. } => Some("codex"),
            EngineSettings::Antigravity {} => None,
            EngineSettings::Provider { .. } | EngineSettings::Endpoint { .. } => Some("pi"),
        }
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
    /// The user's own words for parts of what they're told.
    pub prompt: Changes,
    pub picture: Option<PathBuf>,
}

impl NewAgent {
    fn write(&self, folder: &Path) -> io::Result<()> {
        fs::create_dir(folder)?;
        let settings = toml::to_string(&self.settings).map_err(io::Error::other)?;
        fs::write(folder.join("profile.toml"), settings)?;
        fs::write(folder.join("SOUL.md"), format!("{}\n", self.soul.trim()))?;
        if !self.prompt.is_empty() {
            fs::create_dir(folder.join("prompt"))?;
        }
        for (part, text) in &self.prompt {
            let part = CHANGEABLE.iter().find(|one| *one == part);
            let part = part.ok_or_else(|| invalid("that part can't be changed"))?;
            fs::write(folder.join(format!("prompt/{part}.md")), format!("{}\n", text.trim()))?;
        }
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

/// Writes `up_to_them`, or takes it out if there's nothing left.
fn leave(file: &mut toml_edit::DocumentMut, own: Vec<Own>) {
    if own.is_empty() {
        file.remove("up_to_them");
        return;
    }
    let names = own.iter().map(|own| match own {
        Own::Name => "name",
        Own::Pronouns => "pronouns",
    });
    file["up_to_them"] = toml_edit::value(toml_edit::Array::from_iter(names));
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
        let mut profile = Profile { folder, settings };
        profile.give_own_folder()?;
        Ok(profile)
    }

    /// For whatever they make or want to keep.
    pub fn own_folder(&self) -> PathBuf {
        self.folder.join("workspace")
    }

    /// Made here, so agents from before there was one get it too.
    fn give_own_folder(&mut self) -> io::Result<()> {
        if self.settings.helps.is_none() {
            let own = self.own_folder();
            fs::create_dir_all(&own)?;
            self.settings.access.own = Some(own);
        }
        Ok(())
    }

    /// Changes one setting in `profile.toml` and leaves the rest of the file, with any comments,
    /// as the user wrote it. A new model, effort or cache time starts with the agent's next chat.
    pub fn change(&mut self, setting: Setting) -> io::Result<()> {
        let path = self.folder.join("profile.toml");
        let mut file: toml_edit::DocumentMut =
            fs::read_to_string(&path)?.parse().map_err(io::Error::other)?;
        match setting {
            Setting::Heartbeat(None) => {
                file.remove("heartbeat");
            }
            Setting::Heartbeat(Some(Heartbeat {
                every,
                message,
                can_rewrite,
                can_choose_next,
            })) => {
                file["heartbeat"]["every"] = toml_edit::value(String::from(every));
                file["heartbeat"]["message"] = toml_edit::value(message);
                file["heartbeat"]["can_rewrite"] = toml_edit::value(can_rewrite);
                file["heartbeat"]["can_choose_next"] = toml_edit::value(can_choose_next);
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
            Setting::Access(Access { reach, image, folders, shell, projects, ask, own: _ }) => {
                file["access"]["reach"] = toml_edit::value(match reach {
                    Reach::Container => "container",
                    Reach::Everything => "everything",
                    Reach::Trust => "trust",
                });
                match image {
                    Some(image) => file["access"]["image"] = toml_edit::value(image),
                    None => {
                        file["access"].as_table_like_mut().map(|access| access.remove("image"));
                    }
                }
                let folders = folders.iter().map(|folder| folder.display().to_string());
                file["access"]["folders"] = toml_edit::value(toml_edit::Array::from_iter(folders));
                file["access"]["shell"] = toml_edit::value(shell);
                file["access"]["projects"] = toml_edit::value(projects);
                file["access"]["ask"] = toml_edit::value(match ask {
                    Ask::Never => "never",
                    Ask::Risky => "risky",
                    Ask::Always => "always",
                });
            }
            Setting::PrivateTranscripts(private) => {
                file["private_transcripts"] = toml_edit::value(private);
            }
            Setting::Addons(addons) => {
                file["addons"] = toml_edit::value(toml_edit::Array::from_iter(addons));
            }
            Setting::AddonSettings(addon, answers) => {
                let mut table = toml_edit::Table::new();
                for (id, answer) in answers {
                    table[&id] = toml_edit::value(match answer {
                        Answer::One(one) => toml_edit::Value::from(one),
                        Answer::Many(all) => toml_edit::Array::from_iter(all).into(),
                    });
                }
                let all = file.entry("addon_settings").or_insert_with(|| {
                    let mut all = toml_edit::Table::new();
                    all.set_implicit(true);
                    all.into()
                });
                let all = all.as_table_like_mut().ok_or_else(|| invalid("that isn't a table"))?;
                all.insert(&addon, table.into());
            }
            Setting::Skills(skills) => {
                file["skills"] = toml_edit::value(toml_edit::Array::from_iter(skills));
            }
            Setting::BackgroundReview(on) => file["background_review"] = toml_edit::value(on),
            Setting::CanEditSelf(can) => file["can_edit_self"] = toml_edit::value(can),
            Setting::Asleep(true) => file["asleep"] = toml_edit::value(true),
            Setting::Asleep(false) => drop(file.remove("asleep")),
            Setting::TellTime(on) => file["tell_time"] = toml_edit::value(on),
            Setting::Name(name) => {
                // Their own name written another way is no clash.
                let id = files::slug(&name);
                if id != self.id() && id != files::slug(&self.settings.name) {
                    self.home().check_name(&name)?;
                }
                file["name"] = toml_edit::value(name.trim());
                leave(&mut file, self.up_to_them_without(Own::Name));
            }
            Setting::Pronouns(pronouns) => {
                match pronouns {
                    Some(pronouns) => file["pronouns"] = toml_edit::value(pronouns),
                    None => drop(file.remove("pronouns")),
                }
                leave(&mut file, self.up_to_them_without(Own::Pronouns));
            }
            Setting::UpToThem(own) => leave(&mut file, own),
            Setting::ToolsOff(tools) if tools.is_empty() => drop(file.remove("tools_off")),
            Setting::ToolsOff(tools) => {
                file["tools_off"] = toml_edit::value(toml_edit::Array::from_iter(tools));
            }
            Setting::Web(web) if web.is_empty() => drop(file.remove("web")),
            Setting::Web(web) => {
                let web = toml::to_string(&BTreeMap::from([("web", web)]));
                let web = web.map_err(io::Error::other)?;
                let mut web: toml_edit::DocumentMut = web.parse().map_err(io::Error::other)?;
                file["web"] = web.remove("web").unwrap_or_default();
            }
            Setting::AskedBy(helper) => {
                let helps = file.get_mut("helps").and_then(|helps| helps.as_table_like_mut());
                let helps = helps.ok_or_else(|| invalid("they aren't a helper"))?;
                match helper {
                    Some(helper) => helps.insert("asked_by", toml_edit::value(helper)),
                    None => helps.remove("asked_by"),
                };
            }
            Setting::Prompt(part, text) => return self.change_prompt(&part, text.as_deref()),
            Setting::Missed(missed) => {
                file["missed"] = toml_edit::value(match missed {
                    Missed::Keep => "keep",
                    Missed::Drop => "drop",
                });
            }
            Setting::Wake(rules) => {
                file.remove("wake");
                if !rules.is_empty() {
                    let rules = BTreeMap::from([("wake", rules)]);
                    let rules = toml::to_string(&rules).map_err(io::Error::other)?;
                    let mut rules: toml_edit::DocumentMut =
                        rules.parse().map_err(io::Error::other)?;
                    file.insert("wake", rules.remove("wake").unwrap_or_default());
                }
            }
            Setting::Soul(soul) => {
                return files::write(&self.folder.join("SOUL.md"), &format!("{}\n", soul.trim()));
            }
            Setting::Effort(Some(effort)) => file["effort"] = toml_edit::value(effort),
            Setting::Effort(None) => {
                file.remove("effort");
            }
            Setting::Model(Some(model)) => file["engine"]["model"] = toml_edit::value(model),
            Setting::Model(None) => {
                file["engine"].as_table_like_mut().map(|engine| engine.remove("model"));
            }
        }
        let text = file.to_string();
        // Checked before it's saved, so a bad change can't break the agent.
        self.settings = toml::from_str(&text).map_err(|error| invalid(error.message()))?;
        self.give_own_folder()?;
        files::write(&path, &text)
    }

    fn up_to_them_without(&self, chosen: Own) -> Vec<Own> {
        self.settings.up_to_them.iter().copied().filter(|own| *own != chosen).collect()
    }

    /// A change by the user. Turning a setting on brings back its tools if they were off.
    pub fn change_by_user(&mut self, setting: Setting) -> io::Result<()> {
        let wanted = setting.wants();
        self.change(setting)?;
        let off = self.settings.tools_off.iter();
        let off: Vec<_> = off.filter(|tool| !wanted.contains(&tool.as_str())).cloned().collect();
        if off == self.settings.tools_off {
            return Ok(());
        }
        self.change(Setting::ToolsOff(off))
    }

    pub fn can_choose(&self, own: Own) -> bool {
        self.settings.up_to_them.contains(&own)
    }

    /// What the user put in place of Chameleon's words. Empty leaves that part out.
    pub fn prompt_changes(&self) -> io::Result<Changes> {
        let folder = self.folder.join("prompt");
        let mut changes = Changes::new();
        for part in CHANGEABLE {
            match fs::read_to_string(folder.join(format!("{part}.md"))) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                text => drop(changes.insert(part.into(), text?)),
            }
        }
        Ok(changes)
    }

    fn change_prompt(&self, part: &str, text: Option<&str>) -> io::Result<()> {
        if !CHANGEABLE.contains(&part) {
            return Err(invalid(format!("{part} can't be changed")));
        }
        let folder = self.folder.join("prompt");
        let file = folder.join(format!("{part}.md"));
        match text {
            Some(text) => {
                fs::create_dir_all(&folder)?;
                files::write(&file, &format!("{}\n", text.trim()))
            }
            None => match fs::remove_file(file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        }
    }

    /// Whether background review can run: it reads the record and saves to the built-in memory.
    pub fn is_reviewed(&self) -> bool {
        self.settings.background_review && self.settings.transcripts && self.memory().is_some()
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

    /// Copies this one in, in place of any they had. None takes it away.
    pub fn change_picture(&self, picture: Option<&Path>) -> io::Result<()> {
        let old = self.picture()?;
        let new = match picture {
            Some(picture) => {
                let new = self.folder.join(format!("picture.{}", picture_type(picture)?));
                // It can be the one they have already.
                files::write_bytes(&new, &fs::read(picture)?)?;
                Some(new)
            }
            None => None,
        };
        match old.filter(|old| Some(old) != new.as_ref()) {
            Some(old) => fs::remove_file(old),
            None => Ok(()),
        }
    }

    /// The add-ons that are on for them.
    pub fn addons(&self) -> io::Result<Vec<Addon>> {
        let home = self.home();
        self.settings.addons.iter().map(|id| home.addon(id)).collect()
    }

    /// What the user answered an add-on.
    pub fn answers(&self, addon: &str) -> Answers {
        self.settings.addon_settings.get(addon).cloned().unwrap_or_default()
    }

    /// Saves answers to an add-on, with any new secrets in the keyring.
    pub fn answer(&mut self, addon: &Addon, new: Answers) -> io::Result<()> {
        let old = self.answers(&addon.id);
        let new = addon.keep_secrets(addon.merge(&old, new))?;
        let saved = self.change(Setting::AddonSettings(addon.id.clone(), new.clone()));
        let (kept, gone) = if saved.is_ok() { (&new, &old) } else { (&old, &new) };
        let forgotten = answers::forget_replaced(gone, kept);
        saved.and(forgotten)
    }

    /// The user's keys that they can use.
    pub fn keys(&self) -> io::Result<Vec<UserKey>> {
        userkeys::of(&self.home(), &self.id())
    }

    pub fn home(&self) -> Home {
        let home = self.folder.parent().and_then(Path::parent);
        Home::at(home.unwrap_or(&self.folder))
    }

    /// Where an add-on keeps what it knows about this agent.
    pub fn addon_data(&self, addon: &Addon) -> PathBuf {
        self.folder.join("addons").join(&addon.id)
    }

    /// Every skill they can read. Their own come first if two share a name.
    pub fn skills(&self) -> io::Result<Vec<Skill>> {
        let folder = self.home().skills_folder();
        let own = self.settings.skills.iter().map(|id| Skill::load(files::child(&folder, id)?));
        let mut skills = own.collect::<io::Result<Vec<_>>>()?;
        for addon in self.addons()? {
            for skill in addon.skills()? {
                if skills.iter().all(|known| known.id != skill.id) {
                    skills.push(skill);
                }
            }
        }
        Ok(skills)
    }

    /// The built-in memory, unless an add-on takes its place.
    pub fn memory(&self) -> Option<Memory> {
        if self.addons().is_ok_and(|all| all.iter().any(|addon| addon.about.replaces_memory)) {
            return None;
        }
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

    /// Their records, if they have any and can look at them.
    pub fn records(&self) -> Option<Records> {
        let visible = self.settings.transcripts && !self.settings.private_transcripts;
        visible.then(|| Records::new(self.folder.join("transcripts")))
    }

    /// Everything that happened without waking them, a record for each day.
    pub fn missed(&self) -> Records {
        Records::new(self.folder.join("missed"))
    }

    /// Whether anything but the user and their heartbeat could reach them.
    pub fn hears_things(&self) -> bool {
        let addons = self.addons().unwrap_or_default();
        !self.settings.wake.is_empty() || addons.iter().any(|addon| !addon.about.events.is_empty())
    }

    /// The profile's folder name.
    pub fn id(&self) -> String {
        self.folder.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    fn effort(&self) -> Option<String> {
        self.settings.effort.clone().filter(|_| self.settings.engine.has_effort_setting())
    }

    /// The web tools they have, as far as their engine has them.
    pub fn web(&self) -> Vec<Web> {
        let there = self.settings.engine.web().iter().copied();
        there.filter(|web| self.settings.web.contains(web)).collect()
    }

    /// An engine for a job beside the chat, such as background review, in a folder of its own.
    pub fn engine_for(
        &self,
        home: &Home,
        job: &str,
        instructions: String,
        tools: Option<ToolServer>,
    ) -> io::Result<(Engine, Agent)> {
        let scratch = home.run().join(self.id()).join(job);
        let cwd = scratch.join("work");
        fs::create_dir_all(&cwd)?;
        let model = self.settings.engine.model().cloned();
        let effort = self.effort();
        let agent = Agent {
            instructions,
            model,
            effort,
            tools,
            web: vec![],
            long_cache: false,
            keep: false,
            resume: None,
            cwd,
            scratch,
        };
        Ok((self.settings.engine.engine()?, agent))
    }

    /// Gets ready for the current chat, or a new one. `tools` gives the agent their tools, and `told` is what their
    /// add-ons have to say, by name.
    pub fn open_chat(
        &self,
        home: &Home,
        tools: ToolServer,
        told: &[(String, String)],
    ) -> io::Result<Chat> {
        let run = home.run().join(self.id());
        let received = run.join("received");
        let mut chats = Chats::load(&run)?;
        let earlier = chats.current(&self.settings);
        let earlier = earlier.map(|(chat, id)| (chat.to_owned(), id.to_owned()));
        if earlier.is_none() && received.exists() {
            fs::remove_dir_all(&received)?;
        }
        fs::create_dir_all(&received)?;
        let cwd = run.join("work");
        fs::create_dir_all(&cwd)?;
        let config = Config::load(home)?;
        let agent = Agent {
            instructions: instructions::write(self, &config, told)?,
            model: self.settings.engine.model().cloned(),
            effort: self.effort(),
            // Even if there are none yet, because more can come during a chat.
            tools: Some(tools),
            web: self.web(),
            long_cache: self.settings.cache == Cache::Long,
            keep: self.settings.keeps_chats().is_some(),
            resume: earlier.as_ref().map(|(_, id)| id.clone()),
            cwd,
            scratch: run.clone(),
        };
        let records = self.folder.join("transcripts");
        let transcript = match earlier {
            Some((chat, _)) => {
                Some(Transcript::open(&files::child(&records, &format!("{chat}.jsonl"))?)?)
            }
            None if self.settings.transcripts => Some(Transcript::create(&records)?),
            None => None,
        };
        chats.now = transcript.as_ref().map(|transcript| transcript.name().into());
        chats.save(&run)?;
        let engine = self.settings.engine.engine()?;
        Ok(Chat { engine, agent, user: config.you.name, received, transcript })
    }
}

/// Everything one chat needs.
pub struct Chat {
    pub engine: Engine,
    pub agent: Agent,
    /// The user's name.
    pub user: Option<String>,
    /// Files the user gives the agent. Cleared at the start of every new chat.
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
                memory: MemoryStyle::Archive,
                transcripts: true,
                private_transcripts: false,
                keepsakes: true,
                cache: Cache::Long,
                addons: vec![],
                addon_settings: BTreeMap::new(),
                skills: vec![],
                tools_off: vec![],
                web: vec![],
                missed: Missed::Keep,
                pronouns: Some("she/her".into()),
                asleep: false,
                up_to_them: vec![],
                tell_time: false,
                background_review: false,
                can_edit_self: true,
                effort: None,
                engine: EngineSettings::Claude { model: None },
                access: Access::default(),
                heartbeat: None,
                wake: vec![],
                helps: None,
            },
            soul: "A quiet moth.".into(),
            prompt: Changes::new(),
            picture: None,
        }
    }

    #[test]
    fn the_web_is_off_until_its_turned_on() {
        let folder = tempfile::tempdir().unwrap();
        let mut moth = Home::at(folder.path()).create(agent("Moth")).unwrap();
        assert_eq!(moth.web(), []);
        moth.change(Setting::Web(vec![Web::Open, Web::Search])).unwrap();
        let mut moth = Home::at(folder.path()).open("moth").unwrap();
        assert_eq!(moth.web(), [Web::Search, Web::Open]);
        moth.settings.engine = EngineSettings::Codex { model: None };
        assert_eq!(moth.web(), [Web::Search], "its search opens pages too");
        moth.settings.engine = EngineSettings::Antigravity {};
        assert_eq!(moth.web(), []);
        moth.change(Setting::Web(vec![])).unwrap();
        assert!(!fs::read_to_string(moth.folder.join("profile.toml")).unwrap().contains("web"));
    }

    #[test]
    fn a_tool_and_its_setting_agree() {
        let folder = tempfile::tempdir().unwrap();
        let mut moth = Home::at(folder.path()).create(agent("Moth")).unwrap();
        let access = Access { shell: true, ..Access::default() };
        moth.change(Setting::Access(access.clone())).unwrap();
        let off = ["run_command", "edit_personality", "keep"].map(String::from).to_vec();
        moth.change_by_user(Setting::ToolsOff(off)).unwrap();
        let now = moth.settings.clone().in_effect();
        assert!(!now.access.shell && !now.can_edit_self);
        moth.change(Setting::CanEditSelf(true)).unwrap();
        assert!(!moth.settings.can_use("edit_personality"), "only the user brings one back");
        moth.change_by_user(Setting::CanEditSelf(true)).unwrap();
        moth.change_by_user(Setting::Access(access)).unwrap();
        assert_eq!(moth.settings.tools_off, ["keep"]);
        moth.change_by_user(Setting::ToolsOff(vec![])).unwrap();
        assert!(
            !fs::read_to_string(moth.folder.join("profile.toml")).unwrap().contains("tools_off")
        );
    }

    fn tools() -> ToolServer {
        ToolServer { program: "chameleon".into(), args: vec![], check: false }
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
            can_rewrite: true,
            can_choose_next: true,
        };
        moth.change(Setting::Heartbeat(Some(beat.clone()))).unwrap();
        moth.change(Setting::Cache(Cache::Short)).unwrap();
        moth.change(Setting::Model(Some("haiku".into()))).unwrap();
        let access = Access {
            reach: Reach::Container,
            image: Some("fedora".into()),
            folders: vec!["/home/a b".into()],
            own: moth.settings.access.own.clone(),
            shell: true,
            projects: true,
            ask: Ask::Risky,
        };
        moth.change(Setting::Access(access.clone())).unwrap();
        assert!(moth.records().is_some(), "they can look back unless the user says no");
        moth.change(Setting::PrivateTranscripts(true)).unwrap();
        assert!(moth.records().is_none());
        moth.change(Setting::Soul("A loud moth.".into())).unwrap();
        assert_eq!(moth.soul().unwrap(), "A loud moth.\n");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# my moth\n") && text.contains("[heartbeat]\n"), "{text}");
        let read = home.open("moth").unwrap().settings;
        assert_eq!(read, moth.settings);
        assert_eq!((read.heartbeat, read.cache), (Some(beat), Cache::Short));
        assert_eq!(read.access, access);
        assert_eq!(read.engine, EngineSettings::Claude { model: Some("haiku".into()) });

        let every = "10m".to_string().try_into().ok();
        let rule = |on: &str| Rule {
            on: on.into(),
            from: vec!["a".into()],
            message: Some("hi".into()),
            at_most_every: every,
            quiet: serde_json::from_str(r#"{"from": "23:00", "to": "08:00"}"#).unwrap(),
            ..Rule::default()
        };
        let rules = vec![rule("mail.new"), rule("chat.*")];
        moth.change(Setting::Wake(rules.clone())).unwrap();
        moth.change(Setting::Missed(Missed::Drop)).unwrap();
        moth.change(Setting::Skills(vec!["pots".into()])).unwrap();
        let read = home.open("moth").unwrap().settings;
        assert_eq!((read.wake, read.skills), (rules, vec!["pots".into()]));
        assert_eq!(read.missed, Missed::Drop);
        let doors = Answer::Many(vec!["a".into()]);
        let answers =
            Answers::from([("doors".into(), doors), ("b".into(), Answer::One("c".into()))]);
        moth.change(Setting::AddonSettings("bell".into(), answers.clone())).unwrap();
        moth.change(Setting::AddonSettings("mail".into(), Answers::new())).unwrap();
        assert_eq!(home.open("moth").unwrap().answers("bell"), answers);
        assert!(fs::read_to_string(&path).unwrap().contains("[addon_settings.bell]"));
        moth.change(Setting::Wake(vec![])).unwrap();
        assert!(home.open("moth").unwrap().settings.wake.is_empty());

        moth.change(Setting::Asleep(true)).unwrap();
        assert!(home.open("moth").unwrap().settings.asleep);
        moth.change(Setting::Asleep(false)).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("asleep"));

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
        moth.change(Setting::Effort(Some("high".into()))).unwrap();
        assert_eq!(home.open("moth").unwrap().effort().as_deref(), Some("high"));
        moth.change(Setting::Effort(None)).unwrap();
        assert!(!fs::read_to_string(moth.folder.join("profile.toml")).unwrap().contains("effort"));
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
        let mut settings = agent("Little Moth").settings;
        settings.access.own = Some(made.own_folder());
        assert_eq!(home.open("little moth").unwrap().settings, settings);
        assert!(made.own_folder().is_dir());
        assert!(home.create(agent("little-moth")).is_err(), "never overwrites an agent");
        assert!(home.open("..").is_err());
    }

    #[test]
    fn they_can_choose_their_own_name_later() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("chameleon"));
        home.create(agent("Moth")).unwrap();
        let mut new = agent("");
        (new.settings.pronouns, new.settings.up_to_them) = (None, vec![Own::Name, Own::Pronouns]);
        let mut first = home.create(new.clone()).unwrap();
        assert_eq!(home.create(new).unwrap().settings.name, "New agent 2");
        assert_eq!((first.settings.name.as_str(), first.id().as_str()), ("New agent", "new-agent"));

        assert!(first.change(Setting::Name("moth".into())).is_err(), "that's someone else");
        first.change(Setting::Name("Reed!".into())).unwrap();
        first.change(Setting::Name("Reed".into())).unwrap();
        assert_eq!(first.settings.up_to_them, [Own::Pronouns]);
        first.change(Setting::Pronouns(Some("xe/xem".into()))).unwrap();
        assert!(first.settings.up_to_them.is_empty());
        assert_eq!(home.open("reed").unwrap().id(), "new-agent");
        assert_eq!(home.open("new-agent").unwrap().settings.name, "Reed");
        assert!(home.check_name("Reed").is_err());
    }

    #[test]
    fn deleting_someone_leaves_nothing_of_them_and_everyone_else() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("chameleon"));
        home.create(agent("Newt")).unwrap();
        for _ in 0..2 {
            let moth = home.create(agent("Moth")).unwrap();
            fs::create_dir_all(home.run().join("moth")).unwrap();
            home.delete(&moth).unwrap();
            assert!(home.open("moth").is_err() && !home.run().join("moth").exists());
            assert_eq!(fs::read_dir(home.profiles()).unwrap().count(), 1, "only Newt");
        }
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

        let drawing = folder.path().join("drawing.png");
        fs::write(&drawing, "png").unwrap();
        moth.change_picture(Some(&drawing)).unwrap();
        let now = moth.folder.join("picture.png");
        assert_eq!(moth.picture().unwrap(), Some(now.clone()), "the old one is gone");
        moth.change_picture(Some(&now)).unwrap();
        assert_eq!(fs::read(&now).unwrap(), b"png");
        assert!(moth.change_picture(Some(&folder.path().join("Me.svg"))).is_err());
        assert_eq!(moth.picture().unwrap(), Some(now), "one that can't be used changes nothing");
        moth.change_picture(None).unwrap();
        assert_eq!(moth.picture().unwrap(), None);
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
        new.settings.can_edit_self = false;
        new.settings.transcripts = false;
        let profile = home.create(new).unwrap();
        assert_eq!(files::list(&profile.folder).unwrap(), ["SOUL.md", "profile.toml", "workspace"]);
        let chat = profile.open_chat(&home, tools(), &[]).unwrap();
        assert!(chat.transcript.is_none());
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
        assert!(!settings.access.any() && settings.access.ask == Ask::Always);
    }

    #[test]
    fn giving_two_files_with_one_name_keeps_both() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("home"));
        let profile = home.create(agent("Moth")).unwrap();
        let chat = profile.open_chat(&home, tools(), &[]).unwrap();
        let file = folder.path().join("leaf.txt");
        fs::write(&file, "green").unwrap();
        assert!(chat.give(&file).unwrap().ends_with("leaf.txt"));
        assert!(chat.give(&file).unwrap().ends_with("2-leaf.txt"));
    }

    #[test]
    fn carries_on_with_the_last_chat_unless_it_was_left() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("chameleon"));
        let mut moth = home.create(agent("Moth")).unwrap();
        let run = home.run().join("moth");
        let mut first = moth.open_chat(&home, tools(), &[]).unwrap();
        assert!(first.agent.keep && first.agent.resume.is_none());
        let record = first.transcript.as_ref().unwrap().name().to_owned();
        first.transcript.as_mut().unwrap().add("Robin", "hi", &[]).unwrap();
        fs::write(first.received.join("a.txt"), "").unwrap();
        let mut chats = Chats::load(&run).unwrap();
        chats.keep(&record, "claude", "c1");
        chats.save(&run).unwrap();

        let again = moth.open_chat(&home, tools(), &[]).unwrap();
        assert_eq!(again.agent.resume.as_deref(), Some("c1"));
        assert_eq!(again.transcript.unwrap().name(), record);
        assert!(again.received.join("a.txt").exists(), "they may still talk about it");

        chats.now = None;
        chats.save(&run).unwrap();
        let new = moth.open_chat(&home, tools(), &[]).unwrap();
        assert!(new.agent.resume.is_none() && !new.received.join("a.txt").exists());
        let mut chats = Chats::load(&run).unwrap();
        assert_ne!(chats.now, Some(record.clone()));

        chats.now = Some(record);
        chats.save(&run).unwrap();
        moth.settings.engine = EngineSettings::Codex { model: None };
        assert!(moth.open_chat(&home, tools(), &[]).unwrap().agent.resume.is_none());
        moth.settings.transcripts = false;
        assert!(!moth.open_chat(&home, tools(), &[]).unwrap().agent.keep);
    }
}
