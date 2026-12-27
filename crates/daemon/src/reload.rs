//! New tools and skills for a chat that's already going.
//!
//! Some engines ask for the tools again when they've changed. The rest only ask at the start, so
//! those get [`BRIDGE`], which passes a call on to anything newer.

use crate::addons;
use crate::agent::Agent;
use crate::tools;
use crate::wire::Update;
use chameleon_core::answers::Answers;
use chameleon_core::config::Words;
use chameleon_core::instructions;
use chameleon_core::profile::Profile;
use chameleon_core::userkeys::UserKey;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, SystemTime};

pub const BRIDGE: &str = "use_new_tool";
/// How long an engine gets to ask for the tools again.
const ASK_AGAIN: Duration = Duration::from_secs(5);

/// What a chat knows about.
#[derive(PartialEq)]
pub struct Known {
    skills: BTreeMap<String, String>,
    addons: BTreeMap<String, Addon>,
    off: Vec<String>,
    /// Whether they can use the user's projects.
    projects: bool,
    keys: Vec<UserKey>,
    /// What they're told about being woken.
    wakes: String,
}

#[derive(PartialEq)]
struct Addon {
    tools: Option<String>,
    answers: Answers,
    /// When the files its tools run from last changed.
    written: Vec<Option<SystemTime>>,
}

impl Known {
    pub fn now(profile: &Profile, words: &Words) -> io::Result<Known> {
        let skills = profile.skills()?.into_iter().map(|skill| (skill.id, skill.about));
        let addons = profile.addons()?.into_iter().map(|addon| {
            let tools = addon.about.tools.clone();
            let files = tools.iter().flat_map(|tools| tools.split_whitespace());
            let files = files.map(|word| addon.folder.join(word)).filter(|file| file.is_file());
            let written = files.map(|file| file.metadata().and_then(|file| file.modified()).ok());
            let written = written.collect();
            let answers = profile.answers(&addon.id);
            (addon.id, Addon { tools, answers, written })
        });
        Ok(Known {
            skills: skills.collect(),
            addons: addons.collect(),
            off: profile.settings.tools_off.clone(),
            projects: profile.settings.access.projects,
            keys: profile.keys()?,
            wakes: instructions::wakes(profile, words)?,
        })
    }
}

/// Starts the add-ons' tools again. Returns what's there now, for the user.
pub async fn start_again(agent: &Agent) -> io::Result<String> {
    agent.servers.lock().await.clear();
    let profile = agent.profile()?;
    let tools = tools::list(agent, profile.clone()).await;
    let count = |count: usize, one: &str| match count {
        1 => format!("1 {one}"),
        _ => format!("{count} {one}s"),
    };
    let mut there = vec![];
    for addon in profile.addons()?.iter().filter(|addon| addon.about.tools.is_some()) {
        let prefix = tools::prefix(addon);
        let its = |tool: &&Value| tool["name"].as_str().is_some_and(|n| n.starts_with(&prefix));
        let its = tools.iter().filter(its).count();
        there.push(format!("{} ({})", addon.about.name, count(its, "tool")));
    }
    let own = tools.iter().filter(|tool| !tool["name"].as_str().unwrap_or("").contains("__"));
    there.push(count(own.count(), "built-in tool"));
    there.push(count(profile.skills()?.len(), "skill"));
    Ok(there.join(", "))
}

/// Gets the engine what's new since `known`. Returns what to tell the agent about it.
pub async fn reload(
    agent: &Agent,
    profile: &Profile,
    known: &Known,
    now: &Known,
    asks_again: bool,
) -> String {
    let before = agent.offered.borrow().clone();
    // Only the ones that changed start again.
    agent.servers.lock().await.retain(|id, _| known.addons.get(id) == now.addons.get(id));
    let after = tools::list(agent, profile.clone()).await;
    let named = |tools: &[Value], name: &Value| tools.iter().any(|tool| tool["name"] == *name);
    let new: Vec<_> = after.iter().filter(|tool| !before.contains(tool)).collect();
    let gone = before.iter().filter(|tool| !named(&after, &tool["name"]));
    let names = |tools: &mut dyn Iterator<Item = &Value>| {
        tools.filter_map(|tool| tool["name"].as_str()).collect::<Vec<_>>().join(", ")
    };
    let gone = names(&mut gone.into_iter());

    let mut told = vec![];
    if !new.is_empty() && asks_again {
        told.push(format!("New or changed tools: {}", names(&mut new.iter().copied())));
    } else if !new.is_empty() {
        let new: Vec<_> = new.iter().map(|tool| format!("- {tool}")).collect();
        told.push(format!(
            "New or changed tools, which you use through `{BRIDGE}`:\n{}",
            new.join("\n")
        ));
    }
    if !gone.is_empty() {
        told.push(format!("Tools you don't have any more: {gone}"));
    }
    let new = now.skills.iter().filter(|(id, about)| known.skills.get(*id) != Some(*about));
    let new: Vec<_> = new.map(|(id, about)| format!("- {id}: {about}")).collect();
    if !new.is_empty() && profile.settings.can_use("read_skill") {
        let new = new.join("\n");
        told.push(format!("New skills. When one fits, read it first with `read_skill`:\n{new}"));
    }
    let gone = known.skills.keys().filter(|id| !now.skills.contains_key(*id));
    let gone: Vec<_> = gone.map(String::as_str).collect();
    if !gone.is_empty() {
        told.push(format!("Skills you don't have any more: {}", gone.join(", ")));
    }
    let new: Vec<_> = now.keys.iter().filter(|key| !known.keys.contains(key)).collect();
    if !new.is_empty() {
        told.push(format!("New keys you can use:\n{}", tools::say_keys(profile, &new)));
    }
    let gone = known.keys.iter().filter(|key| now.keys.iter().all(|one| one.name != key.name));
    let gone: Vec<_> = gone.map(|key| key.name.as_str()).collect();
    if !gone.is_empty() {
        told.push(format!("Keys you can't use any more: {}", gone.join(", ")));
    }
    if now.wakes != known.wakes && !now.wakes.is_empty() {
        told.push(now.wakes.clone());
    }
    match addons::told(&agent.home, profile, |id| !known.addons.contains_key(id)).await {
        Ok(said) => told.extend(said.into_iter().map(|(name, said)| format!("{name}:\n{said}"))),
        Err(error) => agent.note(error.to_string()),
    }

    if asks_again && before != after {
        let mut offered = agent.offered.subscribe();
        agent.changed.send_modify(|count| *count += 1);
        if tokio::time::timeout(ASK_AGAIN, offered.changed()).await.is_err() {
            agent.note("the engine didn't ask for the new tools".into());
        }
    }
    if !asks_again {
        agent.offered.send_replace(after);
    }
    if told.is_empty() {
        return String::new();
    }
    agent.update(Update::Note { text: "Tools and skills reloaded".into() });
    format!("[Your tools and skills changed since you last spoke.]\n{}\n\n", told.join("\n\n"))
}
