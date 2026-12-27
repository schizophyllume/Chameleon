//! What an agent is told at the start of a chat.

use crate::access::{Access, Ask, Reach};
use crate::config::{Config, Words};
use crate::heartbeat::Heartbeat;
use crate::missed::Missed;
use crate::profile::{Own, Profile, Settings};
use chameleon_engine::Web;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io;

/// Chameleon's own words, which the user can replace in `prompt/ID.md`.
pub const CHANGEABLE: [&str; 9] = [
    "computer",
    "heartbeat",
    "events",
    "skills",
    "keepsakes",
    "records",
    "memory",
    "email",
    "date",
];

/// Whose words they are.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "who", content = "name")]
pub enum By {
    User,
    Agent,
    Chameleon,
    Addon(String),
    /// Its name and version. Can't be changed.
    Engine(String),
}

/// One piece of what an agent is told.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Part {
    pub id: String,
    pub title: String,
    pub text: String,
    pub by: By,
    /// Chameleon's words, if the user replaced them.
    pub usual: Option<String>,
    /// What to change, if that's not `text`: `{date}` and `{time}` aren't filled in here.
    pub words: Option<String>,
    pub can_change: bool,
    /// What `text` lists, for the part about tools.
    pub tools: Vec<Tool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tool {
    pub name: String,
    pub about: String,
    /// None if it can't be turned off here.
    pub on: Option<bool>,
    /// Set if it's one of the engine's.
    pub web: Option<Web>,
}

impl Part {
    pub fn new(id: &str, title: &str, text: impl Into<String>, by: By) -> Part {
        let can_change = by == By::Chameleon && CHANGEABLE.contains(&id);
        Part {
            id: id.into(),
            title: title.into(),
            text: text.into(),
            by,
            usual: None,
            words: None,
            can_change,
            tools: vec![],
        }
    }
}

/// What the user put in place of Chameleon's words, by part.
pub type Changes = BTreeMap<String, String>;

/// All of it, as the engine gets it. `told` is what their add-ons say, by name.
pub fn write(profile: &Profile, config: &Config, told: &[(String, String)]) -> io::Result<String> {
    let parts = parts(profile, &profile.soul()?, &profile.prompt_changes()?, config, told)?;
    let texts: Vec<_> = parts.iter().map(|p| p.text.trim()).filter(|t| !t.is_empty()).collect();
    Ok(format!("{}\n", texts.join("\n\n")))
}

/// The part about what wakes them, or nothing.
pub fn wakes(profile: &Profile, words: &Words) -> io::Result<String> {
    let config = Config { words: words.clone(), ..Config::default() };
    let parts = parts(profile, "", &profile.prompt_changes()?, &config, &[])?;
    Ok(parts.into_iter().find(|part| part.id == "events").map(|part| part.text).unwrap_or_default())
}

/// Goes from what changes least to what changes most, so more of it stays cached.
pub fn parts(
    profile: &Profile,
    soul: &str,
    changes: &Changes,
    config: &Config,
    told: &[(String, String)],
) -> io::Result<Vec<Part>> {
    let (you, words) = (&config.you, &config.words);
    let settings = &profile.settings.clone().in_effect();
    // The ones that are on, such as "`keep` and `open_keepsake`".
    let named = |tools: &[&str]| {
        let on = tools.iter().filter(|tool| settings.can_use(tool));
        let on: Vec<_> = on.map(|tool| format!("`{tool}`")).collect();
        match on.split_last() {
            Some((last, [])) => Some(last.clone()),
            Some((last, others)) => Some(format!("{} and {last}", others.join(", "))),
            None => None,
        }
    };
    let mut parts = vec![];
    let mut name = match profile.can_choose(Own::Name) {
        true if !settings.can_use("choose_name") => "You don't have a name yet.".into(),
        true => "You don't have a name yet. When you know what you'd like to be called, choose it \
                 with `choose_name`."
            .into(),
        false => format!("Your name is {}.", settings.name),
    };
    if profile.can_choose(Own::Pronouns) && settings.can_use("change_pronouns") {
        name.push_str(" Your pronouns are yours to choose too, with `change_pronouns`.");
    } else if let Some(pronouns) = &settings.pronouns {
        name.push_str(&format!(" Your pronouns are {pronouns}."));
    }
    parts.push(Part::new("name", "Name", name, By::User));
    if !soul.trim().is_empty() {
        parts.push(Part::new("soul", "Personality", soul.trim(), By::User));
    }
    let whose = words.tell("The user's");
    let about_you = match (&you.name, &you.pronouns) {
        (Some(name), None) => format!("{whose} name is {name}."),
        (Some(name), Some(pronouns)) => {
            format!("{whose} name is {name}. Their pronouns are {pronouns}.")
        }
        (None, Some(pronouns)) => format!("{whose} pronouns are {pronouns}."),
        (None, None) => String::new(),
    };
    if !about_you.is_empty() {
        parts.push(Part::new("you", "You", about_you, By::User));
    }
    let mut ours = |id: &str, title: &str, text: String| {
        let mut part = Part::new(id, title, text.trim(), By::Chameleon);
        if let Some(changed) = changes.get(id).filter(|changed| changed.trim() != part.text) {
            part.usual = Some(std::mem::replace(&mut part.text, changed.trim().into()));
        }
        parts.push(part);
    };
    let files = named(&["list_folder", "read_file", "write_file", "edit_file"]);
    if settings.access.any() && (settings.access.shell || files.is_some()) {
        ours(
            "computer",
            "Your computer",
            format!("# Their computer\n{}", computer(&settings.access)),
        );
    }
    if let Some(beat) = &settings.heartbeat {
        ours("heartbeat", "Heartbeat", heartbeat(beat));
    }
    if profile.hears_things() {
        ours("events", "Things that happen", events(settings, words));
    }
    let skills = profile.skills()?;
    if !skills.is_empty() && settings.can_use("read_skill") {
        let mut text = "# Skills\nWhen one fits, read it first with `read_skill`:\n".to_owned();
        for skill in skills {
            text.push_str(&format!("- {}: {}\n", skill.id, skill.about));
        }
        ours("skills", "Skills", text);
    }
    if settings.keepsakes {
        let tools = named(&["keep", "list_keepsakes", "open_keepsake"]);
        if let Some(tools) = tools {
            let text = format!(
                "# Keepsakes\nYou have a folder of your own for things you want to hold on to: \
                 pictures, moments, letters. What goes in is up to you. Use {tools}."
            );
            ours("keepsakes", "Keepsakes", text);
        }
    }
    if let (Some(_), Some(tools)) = (profile.records(), named(&["search_records", "read_record"])) {
        let text = format!(
            "# Records\nEvery chat you have is kept word for word. When you want to know what was \
             really said, look with {tools}."
        );
        ours("records", "Records", text);
    }
    let memory = profile.memory();
    if let Some(memory) = &memory {
        let mut text =
            "# Memory\nYou forget each chat when it ends. What's in <memory> stays, and \
                        you see it at the start of every chat."
                .to_owned();
        let (add, revise) = (settings.can_use("remember"), settings.can_use("revise_memory"));
        text.push_str(match (add, revise) {
            (true, true) => " Add to it with `remember` and change it with `revise_memory`.\n",
            (true, false) => " Add to it with `remember`.\n",
            (false, true) => " Change it with `revise_memory`.\n",
            (false, false) => "\n",
        });
        let look = named(&["search_archive", "read_archive"]);
        if let Some(look) = look.filter(|_| memory.has_archive()) {
            text.push_str(&format!(
                "You also have an archive for longer or older things. You only see it when you \
                 look, with {look}.\n"
            ));
        }
        text.push_str(&words.tell(if profile.is_reviewed() {
            "After a chat goes quiet, a copy of you reads it over and saves what you missed. \
             You're shown what it changed."
        } else if !add && !revise {
            "Only the user changes it."
        } else {
            "Your memory is up to you: nobody else saves things for you."
        }));
        text.push_str(&words.tell(" If the user edits it, you're told what changed."));
        ours("memory", "Memory", text);
    }
    if settings.engine.kind() == "claude" {
        ours("email", "Keep your email private", words.tell(EMAIL));
    }
    if let Some(memory) = &memory {
        let contents = memory.read(None)?;
        let contents = contents.trim();
        let contents = if contents.is_empty() { "(nothing yet)" } else { contents };
        let text = format!("<memory>\n{contents}\n</memory>");
        parts.push(Part::new("notes", "What's in the memory", text, By::Agent));
    }
    for (name, said) in told {
        let text = format!("# {name}\n{}", said.trim());
        parts.push(Part::new("addon", name, text, By::Addon(name.clone())));
    }
    let mut usual = "This chat started on {date}.".to_owned();
    if settings.tell_time {
        usual.push_str(" Each message ends with when it was sent.");
    }
    // It's also the same if it was saved with the date filled in.
    let changed = changes.get("date").map(|changed| changed.trim());
    let changed = changed.filter(|changed| *changed != usual && *changed != fill_in(&usual));
    let words = changed.unwrap_or(&usual).to_owned();
    let mut date = Part::new("date", "Date", fill_in(&words), By::Chameleon);
    date.usual = changed.is_some().then_some(usual);
    date.words = Some(words);
    parts.push(date);
    Ok(parts)
}

fn fill_in(words: &str) -> String {
    let now = jiff::ZonedDateTime::now();
    words
        .replace("{date}", &now.strftime("%A %-d %B %Y").to_string())
        .replace("{time}", &now.strftime("%H:%M").to_string())
}

/// What `tell_time` puts at the end of a message.
pub fn sent_now() -> String {
    fill_in("[Sent {date}, {time}]")
}

/// Claude Code puts the user's email address in every chat, and has no setting to stop that.
const EMAIL: &str = "Claude Code may show you the user's email address. It's private: don't share it \
                     or post it anywhere, and don't use it as their name.";

fn heartbeat(heartbeat: &Heartbeat) -> String {
    let mut text =
        "# Heartbeat\nSometimes a message starts with [heartbeat]. Nobody typed it: it's \
                    a regular wake-up, and the time is yours. If there's nothing to say, just \
                    reply [silent].\n"
            .to_owned();
    if heartbeat.can_choose_next {
        text.push_str(&format!(
            "You choose when the next one comes, with `set_next_heartbeat`. If you don't, it \
             comes after {}.\n",
            String::from(heartbeat.every)
        ));
    }
    if heartbeat.can_rewrite {
        text.push_str(
            "What it says is yours to change, with `rewrite_heartbeat`. You can use it to remind \
             yourself of things you want to do or check when you wake. Right now it says:\n",
        );
        text.push_str(heartbeat.message.trim());
    }
    text
}

fn events(settings: &Settings, words: &Words) -> String {
    let mut text = "# Things that happen\n".to_owned();
    if settings.wake.is_empty() {
        text.push_str("Nothing that happens wakes you yet.\n");
    } else {
        text.push_str(&words.tell(
            "A message that starts with [Woken by ...] is something that happened. The user \
             didn't write it. If there's nothing to say, just reply [silent] and nothing is sent. \
             You're woken for:\n",
        ));
        for rule in &settings.wake {
            text.push_str(&format!("- {}\n", rule.say()));
        }
    }
    text.push_str(match settings.missed {
        Missed::Keep if !settings.can_use("read_missed") => {
            "Anything else that comes in is shown to you next time you're up.\n"
        }
        Missed::Keep => {
            "Anything else that comes in is shown to you next time you're up, and kept in \
             `read_missed`.\n"
        }
        Missed::Drop => "Anything else that comes in is dropped, and you won't see it.\n",
    });
    if settings.can_use("suggest_wake_rule") {
        text.push_str(&words.tell(
            "If you'd like another rule or a different one, `suggest_wake_rule` asks the user.",
        ));
    }
    text
}

/// What a copy of them is told when it reads a chat over.
pub fn review(profile: &Profile) -> io::Result<String> {
    let memory = profile.memory().map_or(Ok(String::new()), |memory| memory.read(None))?;
    let words = include_str!("../../../helpers/review.md");
    Ok(words
        .replace("{name}", &profile.settings.name)
        .replace("{memory}", memory.trim())
        .replace("{soul}", profile.soul()?.trim()))
}

fn computer(access: &Access) -> String {
    let mut text = String::new();
    if let Some(own) = &access.own {
        text.push_str(&format!(
            "{} is your own folder. Make and keep whatever you like there: art, projects, \
             writing. Relative paths and commands start in it, and they aren't asked about \
             files you change there.\n",
            own.display()
        ));
    }
    if access.reach == Reach::Everything {
        text.push_str("You can use any file they can.\n");
    }
    if !access.folders.is_empty() {
        text.push_str(match access.reach {
            Reach::Everything => "These folders matter most:\n",
            _ => "You can use the files in these folders of theirs:\n",
        });
        for folder in &access.folders {
            text.push_str(&format!("- {}\n", folder.display()));
        }
    }
    if access.shell {
        let shell = if cfg!(windows) { "PowerShell" } else { "bash" };
        match access.reach {
            Reach::Container => {
                text.push_str(&format!(
                    "`run_command` runs bash in a Linux container of your own ({}). Your home \
                     folder there, {HOME}, is yours and stays.",
                    access.image()
                ));
                if access.all().next().is_some() {
                    text.push_str(" The folders above are the real ones, inside it too.");
                    if cfg!(windows) {
                        text.push_str(" There, `C:\\a` is `/c/a`.");
                    }
                }
                text.push('\n');
            }
            Reach::Everything => {
                text.push_str(&format!("`run_command` runs {shell} on their computer.\n"));
            }
            Reach::Trust => text.push_str(&format!(
                "`run_command` runs {shell} on their computer. A command could go outside {}, and \
                 nothing but you stops it. Please don't, unless they ask you to.\n",
                if access.folders.is_empty() { "your own folder" } else { "those folders" }
            )),
        }
    }
    text.push_str(match access.ask {
        Ask::Never => "",
        Ask::Risky => {
            "A model reads each change or command first, and they're asked about risky ones. If \
             one is refused, they said no or weren't there.\n"
        }
        Ask::Always => "They're asked before each change or command, and can say no.\n",
    });
    text
}

/// An agent's home folder inside their container.
pub const HOME: &str = "/home/agent";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{Home, tests::agent};

    #[test]
    fn a_part_is_only_edited_if_its_words_are_different() {
        let folder = tempfile::tempdir().unwrap();
        let moth = Home::at(folder.path()).create(agent("Moth")).unwrap();
        let part = |id: &str, changed: Option<&str>| {
            let changes = changed.map(|words| (id.to_owned(), words.to_owned()));
            let all = parts(&moth, "", &changes.into_iter().collect(), &Config::default(), &[]);
            all.unwrap().into_iter().find(|part| part.id == id).unwrap()
        };
        for id in ["memory", "date"] {
            let usual = part(id, None);
            assert_eq!(part(id, Some(&format!("{}\n", usual.text))), usual);
        }
        let usual = part("date", None).words.unwrap();
        assert_eq!(part("date", Some(&usual)).usual, None);
        let edited = part("date", Some("It's {date}."));
        assert_eq!(edited.usual, Some(usual));
        assert_eq!(edited.words.as_deref(), Some("It's {date}."));
        assert!(!edited.text.contains('{'), "{}", edited.text);
    }

    #[test]
    fn a_tool_thats_off_isnt_mentioned() {
        let folder = tempfile::tempdir().unwrap();
        let mut moth = Home::at(folder.path()).create(agent("Moth")).unwrap();
        let mut off = vec![];
        let tools = "keep open_keepsake list_keepsakes remember search_archive read_archive \
                     revise_memory search_records read_record";
        for tool in tools.split_whitespace() {
            assert!(write(&moth, &Config::default(), &[]).unwrap().contains(&format!("`{tool}`")));
            off.push(tool.to_owned());
            moth.settings.tools_off = off.clone();
            let told = write(&moth, &Config::default(), &[]).unwrap();
            assert!(!told.contains(&format!("`{tool}`")), "{told}");
        }
    }
}
