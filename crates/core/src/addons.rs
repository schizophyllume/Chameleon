//! Add-ons, in `~/chameleon/addons/<addon>/`. docs/addons.md says how to make one.

use crate::answers::{Asked, Kind};
use crate::files::{self, invalid};
use crate::profile::Home;
use crate::skills::Skill;
use crate::wake::Pause;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{fs, io};

/// The files of the ones that come with Chameleon, by ID. They run as `chameleon addon run ID`.
const OFFICIAL: [(&str, &[(&str, &str)]); 3] = [
    ("discord", &[("addon.toml", include_str!("../../../addons/discord/addon.toml"))]),
    ("x", &[("addon.toml", include_str!("../../../addons/x/addon.toml"))]),
    (
        "network",
        &[
            ("addon.toml", include_str!("../../../addons/network/addon.toml")),
            (
                "skills/devices/SKILL.md",
                include_str!("../../../addons/network/skills/devices/SKILL.md"),
            ),
        ],
    ),
];

pub fn official(id: &str) -> bool {
    OFFICIAL.iter().any(|(known, _)| *known == id)
}

/// `addon.toml`. The commands run in the add-on's folder, as the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct About {
    pub name: String,
    pub about: String,
    /// What it can wake an agent for, such as `discord.mention`.
    #[serde(default)]
    pub events: Vec<Happening>,
    /// What it needs from the user.
    #[serde(default)]
    pub settings: Vec<Asked>,
    /// Checks the settings before they're saved, finds options, and signs in.
    pub setup: Option<String>,
    /// Keeps running, prints events and reads replies.
    pub connector: Option<String>,
    /// Whether the connector wants to know when a reply is on its way, to show it.
    #[serde(default)]
    pub shows_replying: bool,
    /// Whether each thing they say is sent once it's whole, not all together at the end.
    #[serde(default)]
    pub replies_in_parts: bool,
    /// Whether the connector passes questions to the user, and brings back a yes or no.
    #[serde(default)]
    pub takes_questions: bool,
    /// An MCP server.
    pub tools: Option<String>,
    /// Runs before each new chat. What it prints is part of what the agent is told.
    pub start: Option<String>,
    /// Runs after each reply, and reads it.
    pub after: Option<String>,
    /// Whether it's their memory, in place of the built-in one.
    #[serde(default)]
    pub replaces_memory: bool,
}

/// Something it can wake an agent for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "Written")]
pub struct Happening {
    pub on: String,
    pub about: Option<String>,
    /// Whether turning the add-on on suggests it.
    pub wakes: bool,
    /// How much quiet that suggests waiting for.
    pub settle: Option<Pause>,
    /// A setting that has to have something picked, or not be "no", for it to happen at all.
    pub needs: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Written {
    Name(String),
    Whole {
        on: String,
        about: Option<String>,
        #[serde(default)]
        wakes: bool,
        settle: Option<Pause>,
        needs: Option<String>,
    },
}

impl From<Written> for Happening {
    fn from(written: Written) -> Happening {
        match written {
            Written::Name(on) => {
                Happening { on, about: None, wakes: false, settle: None, needs: None }
            }
            Written::Whole { on, about, wakes, settle, needs } => {
                Happening { on, about, wakes, settle, needs }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Addon {
    pub id: String,
    pub folder: PathBuf,
    #[serde(flatten)]
    pub about: About,
}

impl Addon {
    pub fn load(folder: PathBuf) -> io::Result<Addon> {
        let path = folder.join("addon.toml");
        let explain = |error: String| invalid(format!("{}: {error}", path.display()));
        let text = fs::read_to_string(&path).map_err(|error| explain(error.to_string()))?;
        let about: About = toml::from_str(&text).map_err(|error| explain(error.to_string()))?;
        if about.name.trim().is_empty() {
            return Err(explain("it needs a name".into()));
        }
        about.settings.iter().try_for_each(Asked::check).map_err(explain)?;
        let within =
            about.settings.iter().flat_map(|asked| asked.within.iter().chain(&asked.needs));
        let needed = about.events.iter().filter_map(|event| event.needs.as_ref());
        if let Some(id) =
            within.chain(needed).find(|id| about.settings.iter().all(|one| one.id != **id))
        {
            return Err(explain(format!("there's no setting \"{id}\"")));
        }
        for asked in &about.settings {
            let part = match asked.kind {
                Kind::People => "who",
                Kind::Channels => "only",
                _ => continue,
            };
            let is_it = |one: &Asked| one.id == part && one.within.as_ref() == Some(&asked.id);
            if !about.settings.iter().any(is_it) {
                return Err(explain(format!("\"{}\" needs a setting \"{part}\" in it", asked.id)));
            }
        }
        let id = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Addon { id, folder, about })
    }

    pub fn skills(&self) -> io::Result<Vec<Skill>> {
        Skill::all(&self.folder.join("skills"))
    }

    /// The commands it runs, for the user to see before they turn it on.
    pub fn commands(&self) -> Vec<&str> {
        let About { connector, tools, start, after, setup, .. } = &self.about;
        [connector, tools, start, after, setup].into_iter().flatten().map(String::as_str).collect()
    }
}

/// Something the user added from a folder.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Added {
    Addon { id: String },
    Skill { id: String },
}

impl Home {
    pub fn addons_folder(&self) -> PathBuf {
        self.path().join("addons")
    }

    pub fn skills_folder(&self) -> PathBuf {
        self.path().join("skills")
    }

    /// One of the user's own comes before an official one with the same ID, so they can change it.
    pub fn addon(&self, id: &str) -> io::Result<Addon> {
        let own = files::child(&self.addons_folder(), id)?;
        match OFFICIAL.iter().find(|(known, _)| *known == id) {
            Some((_, files)) if !own.join("addon.toml").is_file() => {
                let folder = self.run().join("official").join(id);
                for (name, text) in *files {
                    let path = folder.join(name);
                    if files::read(&path)? != *text {
                        fs::create_dir_all(path.parent().unwrap_or(&folder))?;
                        let written = files::write(&path, text);
                        // The window and the background part can both be doing this.
                        if files::read(&path)? != *text {
                            written?;
                        }
                    }
                }
                Addon::load(folder)
            }
            _ => Addon::load(own),
        }
    }

    /// Every add-on, and why any of them can't be read.
    pub fn addons(&self) -> io::Result<Vec<(String, io::Result<Addon>)>> {
        let names = files::list(&self.addons_folder())?.into_iter();
        let mut ids: Vec<_> = names
            .filter(|name| self.addons_folder().join(name).join("addon.toml").is_file())
            .collect();
        let official = OFFICIAL.iter().map(|(id, _)| id.to_string());
        let official: Vec<_> = official.filter(|id| !ids.contains(id)).collect();
        ids.extend(official);
        Ok(ids.into_iter().map(|id| (id.clone(), self.addon(&id))).collect())
    }

    pub fn skills(&self) -> io::Result<Vec<Skill>> {
        Skill::all(&self.skills_folder())
    }

    /// Copies in an add-on, a skill, or a folder of skills. Nothing is turned on.
    pub fn add(&self, from: &Path) -> io::Result<Vec<Added>> {
        let copy = |from: &Path, into: PathBuf| {
            let id = files::slug(&from.file_name().unwrap_or_default().to_string_lossy());
            let to = files::child(&into, &id)?;
            if to.exists() {
                return Err(invalid(format!("there's already one in {}", to.display())));
            }
            fs::create_dir_all(&into)?;
            let copied = copy_folder(from, &to);
            if copied.is_err() {
                let _ = fs::remove_dir_all(&to);
            }
            copied.map(|()| id)
        };
        if from.join("addon.toml").is_file() {
            Addon::load(from.into())?;
            return Ok(vec![Added::Addon { id: copy(from, self.addons_folder())? }]);
        }
        let skills = match from.join("SKILL.md").is_file() {
            true => vec![Skill::load(from.into())?],
            false => Skill::all(from)?,
        };
        if skills.is_empty() {
            return Err(invalid("there's no addon.toml or SKILL.md in that folder"));
        }
        let add =
            |skill: Skill| Ok(Added::Skill { id: copy(&skill.folder, self.skills_folder())? });
        skills.into_iter().map(add).collect()
    }
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        // Links could point anywhere, and history is only for the people who made it.
        if kind.is_dir() && entry.file_name() != ".git" {
            copy_folder(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_an_addon_or_skills() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("home"));
        let all = home.addons().unwrap();
        assert_eq!(all.len(), OFFICIAL.len());
        for (id, addon) in all {
            let addon = addon.unwrap();
            let command = format!("chameleon addon run {id}");
            assert!(addon.commands().iter().all(|run| run.starts_with(&command)));
            assert!(addon.skills().is_ok());
        }
        let bell = folder.path().join("Door Bell");
        fs::create_dir_all(bell.join("skills/answer")).unwrap();
        fs::write(bell.join("skills/answer/SKILL.md"), "---\ndescription: a\n---\n").unwrap();
        assert!(home.add(&folder.path().join("none")).is_err());
        fs::write(bell.join("addon.toml"), "name = \"Bell\"\nabout = \"\"\nconector = \"x\"")
            .unwrap();
        assert!(home.add(&bell).is_err(), "a typo is an error");
        let good = "name = \"Bell\"\nabout = \"\"\nconnector = \"x\"\nevents = [\"bell.rang\"]";
        fs::write(bell.join("addon.toml"), good).unwrap();
        assert_eq!(home.add(&bell).unwrap(), [Added::Addon { id: "door-bell".into() }]);
        assert!(home.add(&bell).is_err(), "never replaces one");
        let addon = home.addon("door-bell").unwrap();
        assert_eq!((addon.commands(), addon.skills().unwrap().len()), (vec!["x"], 1));
        assert!(home.addon("../profiles").is_err());
        let added = home.add(&bell.join("skills")).unwrap();
        assert_eq!(added, [Added::Skill { id: "answer".into() }]);
        assert_eq!(home.skills().unwrap()[0].about, "a");

        let own = home.addons_folder().join("network");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("addon.toml"), "name = \"Mine\"\nabout = \"\"").unwrap();
        assert_eq!(home.addon("network").unwrap().about.name, "Mine");
    }
}
