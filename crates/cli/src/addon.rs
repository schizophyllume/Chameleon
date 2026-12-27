//! Filling in what an add-on needs, in the terminal.

use crate::setup::{ask, choose, optional, yes_or_no};
use crate::{Result, words};
use chameleon_core::addons::Addon;
use chameleon_core::answers::{Answer, Answers, Asked, Kind};
use chameleon_core::profile::{Home, Setting};
use chameleon_core::wake::Rule;
use chameleon_daemon::addons::{Reason, Whose, set_up};
use serde_json::Value;
use tokio::sync::mpsc;

/// Turns an add-on on for someone, after asking for everything it needs.
pub async fn turn_on(home: &Home, agent: &str, id: &str) -> Result<()> {
    let mut agent = home.open(agent)?;
    let addon = home.addon(id)?;
    println!("{}: {}", addon.about.name, words(home).apply(&addon.about.about));
    for command in addon.commands() {
        println!("  runs as you: {command}");
    }
    let old = agent.answers(id);
    let mut new = Answers::new();
    let whose = Whose::new(home, &agent, &addon);
    let mut options = Value::Null;
    let is_pick = |asked: &&Asked| matches!(asked.kind, Kind::Pick | Kind::Channels);
    let is_list = |asked: &&Asked| asked.kind == Kind::People || is_people(&addon, asked);
    let mut all: Vec<_> = addon.about.settings.iter().collect();
    // What there is to pick from depends on the rest, and who depends on whether there's a list.
    all.sort_by_key(|asked| (is_pick(asked), asked.kind == Kind::People));
    for asked in all {
        let has_lists = |asked: &Asked| asked.choices.iter().any(|one| one.id == "list");
        let uses_it = new.values().any(|answer| *answer == Answer::One("list".into()));
        if is_list(&asked) && !uses_it && addon.about.settings.iter().any(has_lists) {
            new.insert(asked.id.clone(), Answer::One(String::new()));
            continue;
        }
        println!();
        for (at, step) in asked.steps.iter().enumerate() {
            println!("  {}. {step}", at + 1);
        }
        if let Some(link) = &asked.link {
            println!("  {}: {}", link.name, link.url);
        }
        let whose = whose.clone().with(addon.merge(&old, new.clone()));
        let answer = match asked.kind {
            Kind::SignIn => {
                if old.contains_key(&asked.id) && !yes_or_no("Sign in again?", false)? {
                    continue;
                }
                let said = say(set_up_with(&whose, &addon, Reason::SignIn(&asked.id)).await?);
                let found = said.iter().find_map(|said| said["answer"][&asked.id].as_str());
                Some(Answer::One(found.ok_or("it didn't sign in")?.into()))
            }
            Kind::Pick | Kind::Channels => {
                if options.is_null() {
                    let said = say(set_up_with(&whose, &addon, Reason::Check).await?);
                    let found = said.into_iter().find(|said| said["options"].is_object());
                    options = found.map(|mut said| said["options"].take()).unwrap_or_default();
                }
                Some(pick(asked, &options[&asked.id])?)
            }
            Kind::Choice => {
                let names: Vec<_> = asked.choices.iter().map(|one| one.name.as_str()).collect();
                Some(Answer::One(asked.choices[choose(&asked.name, &names)?].id.clone()))
            }
            Kind::Secret => {
                let typed = rpassword::prompt_password(format!("Their {} (hidden): ", asked.name))?;
                Some(Answer::One(typed))
            }
            Kind::You => {
                if let Some(about) = &asked.about {
                    println!("  {about}");
                }
                optional(&format!("{}? Press Enter to leave it.", asked.name))?.map(Answer::One)
            }
            Kind::People => {
                let question = "IDs with commas between them, or Enter for none.";
                optional(&format!("{}? {question}", asked.name))?.map(Answer::One)
            }
            Kind::Text if old.contains_key(&asked.id) => {
                optional(&format!("The {}? Press Enter to keep it.", asked.name))?.map(Answer::One)
            }
            Kind::Text => Some(Answer::One(ask(&format!("The {}?", asked.name), None)?)),
        };
        new.extend(answer.map(|answer| (asked.id.clone(), answer)));
    }
    agent.answer(&addon, new)?;
    let answers = agent.answers(id);
    let mut rules = agent.settings.wake.clone();
    for event in &addon.about.events {
        if rules.iter().any(|rule| rule.covers(&event.on)) || addon.is_off(event, &answers) {
            continue;
        }
        let what = event.about.as_ref().unwrap_or(&event.on);
        if yes_or_no(&format!("Wake them for this? {what}"), event.wakes)? {
            rules.push(Rule { settle: event.settle, ..Rule::new(&event.on) });
        }
    }
    agent.change(Setting::Wake(rules))?;
    let mut on = agent.settings.addons.clone();
    if !on.contains(&addon.id) {
        on.push(addon.id.clone());
    }
    agent.change(Setting::Addons(on))?;
    println!("\n{} is on for {}.", addon.about.name, agent.settings.name);
    Ok(())
}

/// Whether it's a list inside a `people` setting, such as roles.
fn is_people(addon: &Addon, asked: &Asked) -> bool {
    let is_it = |one: &Asked| one.kind == Kind::People && asked.within.as_ref() == Some(&one.id);
    asked.kind == Kind::Pick && addon.about.settings.iter().any(is_it)
}

/// Runs its setup, showing an address to open as soon as there is one.
async fn set_up_with(whose: &Whose, addon: &Addon, reason: Reason<'_>) -> Result<Vec<Value>> {
    let (tell, mut told) = mpsc::unbounded_channel::<Value>();
    let listen = async {
        let mut all = vec![];
        while let Some(said) = told.recv().await {
            if let Some(address) = said["open"].as_str() {
                println!("Open this in a browser on this computer:\n{address}");
            }
            all.push(said);
        }
        all
    };
    let (done, said) = tokio::join!(set_up(whose, addon, reason, tell), listen);
    done?;
    Ok(said)
}

fn say(said: Vec<Value>) -> Vec<Value> {
    for one in &said {
        for key in ["says", "note"] {
            if let Some(words) = one[key].as_str() {
                println!("{words}");
            }
        }
        if let Some(address) = one["link"]["url"].as_str() {
            println!("{}: {address}", one["link"]["name"].as_str().unwrap_or("Link"));
        }
    }
    said
}

fn pick(asked: &Asked, options: &Value) -> Result<Answer> {
    let options = options.as_array().cloned().unwrap_or_default();
    println!("{}", asked.name);
    match (asked.kind, &asked.about) {
        (Kind::Channels, _) => {
            println!("  Where they hear everything: numbers, or \"all\". Elsewhere, only mentions.")
        }
        (_, Some(about)) => println!("  {about}"),
        _ => {}
    }
    for (at, option) in options.iter().enumerate() {
        let text = |key: &str| option[key].as_str().unwrap_or_default();
        println!("  {}. {} {}", at + 1, text("name"), text("group"));
    }
    if options.is_empty() {
        println!("  (none yet)");
        return Ok(Answer::Many(vec![]));
    }
    let chosen = optional("Numbers with commas between them, or Enter for none.")?;
    let chosen = chosen.unwrap_or_default();
    if asked.kind == Kind::Channels && chosen.trim() == "all" {
        return Ok(Answer::Many(vec!["all".into()]));
    }
    let numbers = chosen.split(',').filter_map(|one| one.trim().parse::<usize>().ok());
    let ids = numbers.filter_map(|at| options.get(at.checked_sub(1)?)?["id"].as_str());
    Ok(Answer::Many(ids.map(String::from).collect()))
}
