//! Helpers: ordinary agents that Chameleon makes for one job, such as building a memory.

use crate::access::{Access, Ask, Reach};
use crate::config::Config;
use crate::files::{self, invalid};
use crate::missed::Missed;
use crate::profile::{Cache, Home, MemoryStyle, NewAgent, Profile, Settings};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{fs, io};

const GUIDE: &str = include_str!("../../../docs/addons.md");

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Job {
    /// Builds a memory for someone, as an add-on.
    Memory,
    /// Brings memories in from another app.
    Import,
    /// Makes an add-on or a skill.
    Addon,
}

/// `helps` in a helper's `profile.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Helps {
    pub job: Job,
    /// The ID of the agent it's for.
    pub agent: String,
}

impl Home {
    /// Makes a helper. It runs on whatever the agent runs on. `source` is what to import from.
    pub fn make_helper(&self, job: Job, agent: &str, source: Option<&Path>) -> io::Result<Profile> {
        let theirs = self.open(agent)?;
        let (id, name) = (theirs.id(), theirs.settings.name.clone());
        let memory = theirs.folder.join("memory");
        let mut folders: Vec<PathBuf> = vec![];
        let (title, soul) = match job {
            Job::Memory => {
                let addon = self.addons_folder().join(files::slug(&format!("{id}-memory")));
                fs::create_dir_all(&addon)?;
                folders.push(addon);
                ("memory helper", include_str!("../../../helpers/memory.md"))
            }
            Job::Import => {
                let source = source.ok_or_else(|| invalid("there's nothing to import from"))?;
                if theirs.memory().is_none() {
                    return Err(invalid(format!("{name} has no built-in memory to import into")));
                }
                folders.push(source.into());
                ("import helper", include_str!("../../../helpers/import.md"))
            }
            Job::Addon => {
                fs::create_dir_all(self.addons_folder())?;
                folders.push(self.addons_folder());
                ("add-on helper", include_str!("../../../helpers/addon.md"))
            }
        };
        let archive = match theirs.settings.memory {
            MemoryStyle::Archive => {
                " Everything else goes in `archive/`, in files named for what they're about. They \
                 search those when they need them."
            }
            _ => "",
        };
        let mut soul = soul
            .replace("{addon}", &folders[0].display().to_string())
            .replace("{source}", &folders[0].display().to_string())
            .replace("{memory}", &memory.display().to_string())
            .replace("{archive}", archive)
            .replace("{agent}", &name)
            .replace("{user}", Config::load(self)?.you.name.as_deref().unwrap_or("the user"));
        if job != Job::Import {
            soul.push('\n');
            soul.push_str(GUIDE);
        }
        if job != Job::Addon && memory.is_dir() {
            folders.push(memory);
        }
        let settings = Settings {
            name: format!("{name}'s {title}"),
            memory: MemoryStyle::File,
            transcripts: true,
            private_transcripts: false,
            keepsakes: false,
            cache: Cache::default(),
            addons: vec![],
            skills: vec![],
            missed: Missed::Drop,
            pronouns: None,
            asleep: false,
            up_to_them: vec![],
            tell_time: false,
            background_review: false,
            can_edit_self: false,
            engine: theirs.settings.engine.clone(),
            access: Access {
                reach: Reach::Trust,
                image: None,
                folders,
                shell: job != Job::Import,
                ask: Ask::Always,
            },
            heartbeat: None,
            wake: vec![],
            helps: Some(Helps { job, agent: id }),
        };
        let own = self.open(&settings.name);
        if let Ok(own) = own
            && own.settings.helps.is_some()
        {
            // The one from last time picks up where it left off.
            return Ok(own);
        }
        self.create(NewAgent { settings, soul, prompt: Default::default(), picture: None })
    }

    /// The helpers Chameleon made for someone.
    pub fn helpers_of(&self, id: &str) -> io::Result<Vec<Profile>> {
        let all = self.agents()?.into_iter().filter_map(|agent| self.open(&agent).ok());
        let theirs = |helper: &Profile| {
            helper.settings.helps.as_ref().is_some_and(|helps| helps.agent == id)
        };
        Ok(all.filter(theirs).collect())
    }

    /// Removes a helper that's done. What it made stays.
    pub fn remove_helper(&self, id: &str) -> io::Result<()> {
        let profile = self.open(id)?;
        if profile.settings.helps.is_none() {
            return Err(invalid("only helpers can be removed here"));
        }
        fs::remove_dir_all(profile.folder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::tests::agent;

    #[test]
    fn makes_and_removes_helpers() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("home"));
        home.create(agent("Moth")).unwrap();
        assert!(home.make_helper(Job::Import, "moth", None).is_err());
        let helper = home.make_helper(Job::Import, "moth", Some(folder.path())).unwrap();
        let soul = helper.soul().unwrap();
        assert!(soul.contains("Moth") && !soul.contains('{'), "{soul}");
        let settings = &helper.settings;
        assert!(settings.access.ask == Ask::Always && !settings.access.shell);
        let again = home.make_helper(Job::Import, "moth", Some(folder.path())).unwrap();
        assert_eq!(again.id(), helper.id());

        let helpers = home.helpers_of("moth").unwrap();
        assert_eq!(helpers.iter().map(Profile::id).collect::<Vec<_>>(), [helper.id()]);

        let builder = home.make_helper(Job::Memory, "moth", None).unwrap();
        assert!(builder.soul().unwrap().contains("addon.toml"));
        assert!(home.addons().unwrap().is_empty(), "an empty folder isn't an add-on yet");
        assert!(home.remove_helper("moth").is_err(), "never a real agent");
        home.remove_helper(&builder.id()).unwrap();
        assert!(home.open(&builder.id()).is_err());
    }
}
