//! Helpers: ordinary agents that Chameleon makes for one job, such as building a memory.

use crate::access::{Access, Ask, Reach};
use crate::config::Config;
use crate::files::{self, invalid};
use crate::missed::Missed;
use crate::profile::{Cache, Home, MemoryStyle, NewAgent, Profile, Settings};
use crate::unzip;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{fs, io};

const GUIDE: &str = include_str!("../../../docs/addons.md");

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Job {
    /// Builds a memory for someone, as an add-on.
    Memory,
    /// Brings an agent in from another app: their personality, notes, chats and keepsakes.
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
    /// Makes a helper. It runs on whatever the agent runs on. `source` is what to import from:
    /// a folder, or a zip, which is unpacked into the helper's own folder.
    pub fn make_helper(&self, job: Job, agent: &str, source: Option<&Path>) -> io::Result<Profile> {
        let theirs = self.open(agent)?;
        let (id, name) = (theirs.id(), theirs.settings.name.clone());
        let memory = theirs.folder.join("memory");
        let mut folders: Vec<PathBuf> = vec![];
        let mut zip = None;
        let (title, soul) = match job {
            Job::Memory => {
                let addon = self.addons_folder().join(files::slug(&format!("{id}-memory")));
                fs::create_dir_all(&addon)?;
                folders.push(addon);
                ("memory helper", include_str!("../../../helpers/memory.md"))
            }
            Job::Import => {
                let source = source.ok_or_else(|| invalid("there's nothing to import from"))?;
                if source.is_file() {
                    unzip::check(source)?;
                    zip = Some(source);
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
        if job != Job::Addon && memory.is_dir() {
            folders.push(memory.clone());
        }
        let mut called = format!("{name}'s {title}");
        let mut number = 2;
        while let Ok(own) = self.open(&files::slug(&called)) {
            let same = job != Job::Import || own.settings.access.folders == folders;
            if own.settings.helps.is_some() && same {
                // The one from last time picks up where it left off.
                return Ok(own);
            }
            called = format!("{name}'s {title} {number}");
            number += 1;
        }
        if zip.is_some() {
            folders[0] = self.folder_of(&called).join("unpacked");
        }
        let mut soul = soul
            .replace("{places}", &places(&theirs))
            .replace("{addon}", &folders[0].display().to_string())
            .replace("{source}", &folders[0].display().to_string())
            .replace("{memory}", &memory.display().to_string())
            .replace("{agent}", &name)
            .replace("{user}", Config::load(self)?.you.name.as_deref().unwrap_or("the user"));
        if job != Job::Import {
            soul.push('\n');
            soul.push_str(GUIDE);
        }
        let settings = Settings {
            name: called,
            memory: MemoryStyle::File,
            transcripts: true,
            private_transcripts: false,
            keepsakes: false,
            cache: Cache::default(),
            addons: vec![],
            addon_settings: Default::default(),
            skills: vec![],
            tools_off: vec![],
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
        let helper =
            self.create(NewAgent { settings, soul, prompt: Default::default(), picture: None })?;
        if let Some(zip) = zip
            && let Err(error) = unzip::unpack(zip, &helper.folder.join("unpacked"))
        {
            fs::remove_dir_all(&helper.folder)?;
            return Err(error);
        }
        Ok(helper)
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

/// What an import helper can bring someone, and where it goes.
fn places(theirs: &Profile) -> String {
    let settings = &theirs.settings;
    let notes = match (theirs.memory(), settings.memory) {
        (None, _) => "- Notes can't come along: {agent} has no built-in memory.",
        (_, MemoryStyle::Archive) => {
            "- **Notes** go in {memory}. `MEMORY.md` is what they see in every chat, so keep it \
             short: who people are, what matters most. Everything else goes in `archive/`, in \
             files named for what they're about. They search those when they need them."
        }
        _ => {
            "- **Notes** go in {memory}. `MEMORY.md` is what they see in every chat, so keep it \
             short: who people are, what matters most."
        }
    };
    let private = match settings.private_transcripts {
        true => " {agent} can't see that record, only {user} can.",
        false => " {agent} can search it.",
    };
    let chats = match settings.transcripts {
        true => format!(
            "- **Old chats** go in their full record, word for word.{private} \
             `look_through_chats` shows which chats are in a file or folder, and `bring_in_chats` \
             copies the ones you pick. They know exports from ChatGPT, Claude, Hermes and others, \
             but not databases: if that's all there is, tell {{user}} how to export from that app, \
             such as `hermes sessions export chats.jsonl`. Pictures in chats don't come along."
        ),
        false => "- Old chats can't come along: {agent}'s full record is off.".into(),
    };
    let keepsakes = match settings.keepsakes {
        true => {
            "- **Keepsakes** are things {agent} chose to hold on to. `bring_in_keepsake` copies \
             one. Bring what they'd kept, or what {user} asks for, with the reason they gave. If \
             they didn't give one, leave it empty."
        }
        false => "- Keepsakes can't come along: {agent} has them off.",
    };
    let mut soul = String::from(
        "- **Personality** is who they are, such as a `SOUL.md`, a persona or custom \
         instructions. `bring_in_personality` saves it. Leave out what's only about the old app, \
         such as its tools and commands, and say what you left out.",
    );
    if theirs.soul().is_ok_and(|soul| !soul.trim().is_empty()) {
        soul.push_str(" {agent} has one already, and this replaces it, so ask {user} first.");
    }
    [&soul, notes, &chats, keepsakes].join("\n")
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
        let other = tempfile::tempdir().unwrap();
        let second = home.make_helper(Job::Import, "moth", Some(other.path())).unwrap();
        assert_ne!(second.id(), helper.id(), "it's for something else");
        home.remove_helper(&second.id()).unwrap();
        let bad = folder.path().join("old.zip");
        fs::write(&bad, "nope").unwrap();
        assert!(home.make_helper(Job::Import, "moth", Some(&bad)).is_err());
        assert!(home.open(&second.id()).is_err(), "nothing's left of it");

        let helpers = home.helpers_of("moth").unwrap();
        assert_eq!(helpers.iter().map(Profile::id).collect::<Vec<_>>(), [helper.id()]);

        let builder = home.make_helper(Job::Memory, "moth", None).unwrap();
        assert!(builder.soul().unwrap().contains("addon.toml"));
        assert!(home.addon("moth-memory").is_err(), "an empty folder isn't an add-on yet");
        assert!(home.remove_helper("moth").is_err(), "never a real agent");
        home.remove_helper(&builder.id()).unwrap();
        assert!(home.open(&builder.id()).is_err());
    }
}
