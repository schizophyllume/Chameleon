//! Helpers: ordinary agents that Chameleon makes for one job, such as building a memory.

use crate::access::{Access, Ask, Reach};
use crate::config::Config;
use crate::files::{self, invalid};
use crate::hermes;
use crate::missed::Missed;
use crate::profile::{Cache, Home, MemoryStyle, NewAgent, Profile, Setting, Settings};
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
    /// The ID of another helper who's waiting to hear how it went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_by: Option<String>,
}

impl Job {
    pub fn title(self) -> &'static str {
        match self {
            Job::Memory => "memory helper",
            Job::Import => "import helper",
            Job::Addon => "add-on helper",
        }
    }
}

impl Home {
    /// Makes a helper. It runs on whatever the agent runs on. `source` is what to import from:
    /// a folder, or a zip, which is unpacked into the helper's own folder.
    pub fn make_helper(&self, job: Job, agent: &str, source: Option<&Path>) -> io::Result<Profile> {
        let theirs = self.open(agent)?;
        let (id, name) = (theirs.id(), theirs.settings.name.clone());
        let mut zip = None;
        if job == Job::Import {
            let source = source.ok_or_else(|| invalid("there's nothing to import from"))?;
            if source.is_file() {
                unzip::check(source)?;
                zip = Some(source);
            }
        }
        fs::create_dir_all(self.addons_folder())?;
        let mut folders = self.helper_folders(job, &theirs, source);
        if job == Job::Memory {
            fs::create_dir_all(&folders[0])?;
        }
        if let Some(before) = self.find_helper(job, &theirs, source) {
            // The one from last time picks up where it left off.
            return self.refresh_helper(before);
        }
        let mut called = format!("{name}'s {}", job.title());
        let mut number = 2;
        while self.open(&files::slug(&called)).is_ok() {
            called = format!("{name}'s {} {number}", job.title());
            number += 1;
        }
        if zip.is_some() {
            folders[0] = self.folder_of(&called).join("unpacked");
        }
        let soul = match zip {
            // What's in it is only known once it's unpacked.
            Some(_) => self.helper_soul(job, &theirs, &folders[0], "")?,
            None => self.helper_soul(job, &theirs, &folders[0], &about_source(&folders[0])?)?,
        };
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
            web: vec![],
            missed: Missed::Drop,
            pronouns: None,
            asleep: false,
            up_to_them: vec![],
            tell_time: false,
            background_review: false,
            can_edit_self: false,
            effort: theirs.settings.effort.clone(),
            engine: theirs.settings.engine.clone(),
            access: Access {
                reach: Reach::Trust,
                image: None,
                folders,
                own: None,
                shell: job != Job::Import,
                projects: false,
                ask: Ask::Always,
            },
            heartbeat: None,
            wake: vec![],
            helps: Some(Helps { job, agent: id, asked_by: None }),
        };
        let helper =
            self.create(NewAgent { settings, soul, prompt: Default::default(), picture: None })?;
        if let Some(zip) = zip
            && let Err(error) = unzip::unpack(zip, &helper.folder.join("unpacked"))
        {
            fs::remove_dir_all(&helper.folder)?;
            return Err(error);
        }
        self.refresh_helper(helper)
    }

    /// What a helper can open. The first is what its job is about.
    fn helper_folders(&self, job: Job, theirs: &Profile, source: Option<&Path>) -> Vec<PathBuf> {
        let addons = self.addons_folder();
        let own = files::slug(&format!("{}-memory", theirs.id()));
        let memory = Some(theirs.folder.join("memory")).filter(|memory| memory.is_dir());
        match job {
            Job::Memory => [addons.join(own)].into_iter().chain(memory).collect(),
            Job::Import => {
                source.map(PathBuf::from).into_iter().chain(memory).chain([addons]).collect()
            }
            Job::Addon => vec![addons],
        }
    }

    /// The helper someone already has for this.
    pub fn find_helper(
        &self,
        job: Job,
        theirs: &Profile,
        source: Option<&Path>,
    ) -> Option<Profile> {
        let about = self.helper_folders(job, theirs, source).into_iter().next();
        self.helpers_of(&theirs.id()).ok()?.into_iter().find(|helper| {
            helper.settings.helps.as_ref().is_some_and(|helps| helps.job == job)
                && (job != Job::Import || helper.settings.access.folders.first() == about.as_ref())
        })
    }

    /// What it's told, unless the user changed that, and what it can open could be from an older
    /// Chameleon.
    fn refresh_helper(&self, mut helper: Profile) -> io::Result<Profile> {
        let Some(helps) = helper.settings.helps.clone() else { return Ok(helper) };
        let theirs = self.open(&helps.agent)?;
        let mut access = helper.settings.access.clone();
        let Some(about) = access.folders.first().cloned() else { return Ok(helper) };
        for folder in self.helper_folders(helps.job, &theirs, Some(&about)) {
            if !access.folders.contains(&folder) {
                access.folders.push(folder);
            }
        }
        if access != helper.settings.access {
            helper.change(Setting::Access(access))?;
        }
        let about_it = match helps.job {
            Job::Import => about_source(&about)?,
            _ => String::new(),
        };
        let soul = self.helper_soul(helps.job, &theirs, &about, &about_it)?;
        let told = helper.folder.join("told.md");
        let own = helper.soul()?;
        let last = fs::read_to_string(&told).unwrap_or_else(|_| own.clone());
        if own.trim() == last.trim() {
            helper.change(Setting::Soul(soul.clone()))?;
            files::write(&told, &soul)?;
        }
        Ok(helper)
    }

    /// Run when Chameleon starts, because it could be a newer one.
    pub fn refresh_helpers(&self) -> io::Result<()> {
        let all = self.agents()?.into_iter().filter_map(|agent| self.open(&agent).ok());
        // One whose folder is gone shouldn't stop the rest.
        all.for_each(|helper| {
            let id = helper.id();
            if let Err(error) = self.refresh_helper(helper) {
                eprintln!("warning: {id} is told what an older Chameleon says: {error}");
            }
        });
        Ok(())
    }

    /// `about` is the folder its job is about, and `from` what to know about the app that's from.
    fn helper_soul(
        &self,
        job: Job,
        theirs: &Profile,
        about: &Path,
        from: &str,
    ) -> io::Result<String> {
        let words = match job {
            Job::Memory => include_str!("../../../helpers/memory.md"),
            Job::Import => include_str!("../../../helpers/import.md"),
            Job::Addon => include_str!("../../../helpers/addon.md"),
        };
        let addon = if job == Job::Memory { about.into() } else { self.addons_folder() };
        let config = Config::load(self)?;
        let user = config.you.name.clone().unwrap_or_else(|| config.words.tell("the user"));
        let words = config
            .words
            .tell(&format!("{words}{from}"))
            .replace("{places}", &places(theirs))
            .replace("{others}", include_str!("../../../helpers/others.md").trim_end())
            .replace("{addon}", &addon.display().to_string())
            .replace("{source}", &about.display().to_string())
            .replace("{memory}", &theirs.folder.join("memory").display().to_string())
            .replace("{agent}", &theirs.settings.name)
            .replace("{user}", &user);
        Ok(format!("{words}\n{GUIDE}"))
    }

    /// The helpers Chameleon made for someone.
    pub fn helpers_of(&self, id: &str) -> io::Result<Vec<Profile>> {
        let all = self.agents()?.into_iter().filter_map(|agent| self.open(&agent).ok());
        let theirs = |helper: &Profile| {
            helper.settings.helps.as_ref().is_some_and(|helps| helps.agent == id)
        };
        Ok(all.filter(theirs).collect())
    }
}

impl Profile {
    /// Remembers which helper to tell how it went.
    pub fn asked_by(&mut self, helper: Option<&str>) -> io::Result<()> {
        self.change(Setting::AskedBy(helper.map(String::from)))
    }
}

/// What to know about the app that a folder is from.
fn about_source(folder: &Path) -> io::Result<String> {
    if !hermes::is_profile(folder) {
        return Ok(String::new());
    }
    let own = hermes::own_skills(folder)?;
    let own = if own.is_empty() { "none".into() } else { own.join(", ") };
    Ok(include_str!("../../../helpers/hermes.md").replace("{own_skills}", &own))
}

/// The same, for a folder the helper is given later.
pub fn explain_source(home: &Home, folder: &Path, agent: &str) -> io::Result<String> {
    let Config { you, words, .. } = Config::load(home)?;
    let user = you.name.unwrap_or_else(|| words.tell("the user"));
    Ok(words.tell(&about_source(folder)?).replace("{agent}", agent).replace("{user}", &user))
}

/// What an import helper can bring someone, and where it goes.
fn places(theirs: &Profile) -> String {
    let settings = &theirs.settings;
    let notes = match (theirs.memory(), settings.memory) {
        (None, _) => "- Notes can't come along: {agent} has no built-in memory.",
        (_, MemoryStyle::Archive) => {
            "- **Notes** go in {memory}. `MEMORY.md` is what they see in every chat, so keep it \
             short: who people are, what matters most. Everything else goes in `archive/`, in \
             files named for what they're about. They search those when they need them. \
             `bring_in_notes` copies files or whole folders there, word for word. Use it for \
             anything longer than a page instead of writing it out again, then say in `MEMORY.md` \
             what's there."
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
             copies the ones you pick. They know Hermes' database, and exports from ChatGPT, \
             Claude and others. If there's only another app's database, tell {{user}} how to \
             export from it. Pictures in chats don't come along."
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
    let files = "- **Everything else that's theirs**, such as art, scripts and projects, goes in {agent}'s \
                 own folder, where they work and keep what they make. `bring_in_files` copies \
                 whole folders there, whatever is in them. Then say in `MEMORY.md` what's there.";
    let skills = "- **Skills**: `bring_in_skill` adds one and turns it on.";
    let keys = "- **Keys**, such as in a `.env`: `bring_in_keys` lists their names, and with names \
                it asks {user} and brings those in. You never see a key itself. Bring the ones \
                {agent}'s own tools and scripts use. Leave a chat bot's token to its add-on, and \
                the key for a model to {user}.";
    [&soul, notes, &chats, keepsakes, files, skills, keys].join("\n")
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
        let unfilled = ["{user}", "{agent}", "{addon}", "{source}", "{places}", "{others}"];
        assert!(soul.contains("Moth") && !unfilled.iter().any(|one| soul.contains(one)), "{soul}");
        assert!(soul.contains("addon.toml"), "it can make add-ons");
        let settings = &helper.settings;
        assert!(settings.access.ask == Ask::Always && !settings.access.shell);
        assert!(settings.access.folders.contains(&home.addons_folder()));
        // From an older Chameleon, which let it open less.
        for file in ["SOUL.md", "told.md"] {
            fs::write(helper.folder.join(file), "old").unwrap();
        }
        let mut access = settings.access.clone();
        access.folders.pop();
        home.open(&helper.id()).unwrap().change(Setting::Access(access)).unwrap();
        home.refresh_helpers().unwrap();
        let now = home.open(&helper.id()).unwrap();
        assert_eq!((now.soul().unwrap(), &now.settings), (soul.clone(), settings));
        now.clone().change(Setting::Soul("Mine.".into())).unwrap();
        home.refresh_helpers().unwrap();
        assert_eq!(now.soul().unwrap(), "Mine.\n", "what the user wrote stays");
        now.clone().change(Setting::Soul(soul.clone())).unwrap();
        let again = home.make_helper(Job::Import, "moth", Some(folder.path())).unwrap();
        assert_eq!((again.id(), again.soul().unwrap()), (helper.id(), soul));
        let other = tempfile::tempdir().unwrap();
        let second = home.make_helper(Job::Import, "moth", Some(other.path())).unwrap();
        assert_ne!(second.id(), helper.id(), "it's for something else");
        home.delete(&second).unwrap();
        let bad = folder.path().join("old.zip");
        fs::write(&bad, "nope").unwrap();
        assert!(home.make_helper(Job::Import, "moth", Some(&bad)).is_err());
        assert!(home.open(&second.id()).is_err(), "nothing's left of it");

        let helpers = home.helpers_of("moth").unwrap();
        assert_eq!(helpers.iter().map(Profile::id).collect::<Vec<_>>(), [helper.id()]);

        let builder = home.make_helper(Job::Memory, "moth", None).unwrap();
        assert!(builder.soul().unwrap().contains("addon.toml"));
        assert!(home.addon("moth-memory").is_err(), "an empty folder isn't an add-on yet");
        home.delete(&builder).unwrap();
        assert!(home.open(&builder.id()).is_err());
    }
}
