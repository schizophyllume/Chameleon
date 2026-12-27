//! The user's keys, in the terminal.

use crate::Result;
use crate::setup::{choose, optional, yes_or_no};
use chameleon_core::profile::Home;
use chameleon_core::userkeys::{self, New, Place, State, UserKey};
use std::io::{IsTerminal, Write, stdin, stdout};

pub fn list(home: &Home) -> Result<()> {
    println!(
        "{}\n",
        match userkeys::vault() {
            State::Ready => "New keys go in the vault: agents can use them, but not read them.",
            State::Old => "The vault needs an update: chameleon vault install",
            State::NotInstalled => {
                "New keys go in your keyring. An agent who can run commands as you could dig one \
                 out. A vault stops that: chameleon vault install"
            }
            State::CantHave => {
                "New keys go in your keyring. An agent who can run commands as you could dig one out."
            }
        }
    );
    let keys = userkeys::all(home)?;
    for key in &keys {
        let who = if key.agents.is_empty() { "nobody yet".into() } else { key.agents.join(", ") };
        println!("{}: {}, for {who}", key.name, about(key));
    }
    if keys.is_empty() {
        println!("No keys yet. Add one with: chameleon key add NAME AGENT");
    }
    Ok(())
}

fn about(key: &UserKey) -> String {
    match (&key.site, &key.entry) {
        (None, _) => "handed to their commands, so they can read it".into(),
        (Some(site), None) => format!("{site}, in the vault"),
        (Some(site), Some(_)) => format!("{site}, in your keyring"),
    }
}

/// Adds a key, or lets someone else use one that's there.
pub fn add(home: &Home, name: &str, agent: &str) -> Result<()> {
    let agent = home.open(agent)?;
    let (name, id) = (name.to_uppercase(), agent.id());
    if let Some(mut key) = userkeys::all(home)?.into_iter().find(|key| key.name == name) {
        if !key.agents.contains(&id) {
            key.agents.push(id);
        }
        userkeys::give(home, &name, key.agents)?;
        println!("{} can use {name}.", agent.settings.name);
        return Ok(());
    }
    print!("Paste the key. It isn't shown.\n> ");
    stdout().flush()?;
    let value = match stdin().is_terminal() {
        true => rpassword::read_password()?,
        false => {
            let mut line = String::new();
            stdin().read_line(&mut line)?;
            line
        }
    };
    let known = userkeys::known(&name);
    let usual = known.as_ref().map(|(site, _)| *site);
    println!(
        "Which site is it for{}? Leave it empty if a program has to hold the key itself, but then \
         they can read it.",
        usual.map(|site| format!(" (such as {site})")).unwrap_or_default()
    );
    let site = optional("")?;
    let place = match (&site, known) {
        (Some(site), Some((usual, place))) if site.contains(usual) => place,
        (Some(_), _) => ask_place()?,
        (None, _) => Place::default(),
    };
    userkeys::add(home, New { name: name.clone(), site, place, agents: vec![id] }, &value)?;
    println!("{} can use {name}.", agent.settings.name);
    Ok(())
}

fn ask_place() -> Result<Place> {
    let ways =
        ["Authorization: Bearer KEY, the usual way", "A header of its own", "In the address"];
    Ok(match choose("Where does the site want it? Its API guide says.", &ways)? {
        0 => Place::default(),
        1 => Place::Header { name: required("What's the header called?")?, before: String::new() },
        _ => Place::Address { name: required("What's it called there, such as key?")? },
    })
}

fn required(question: &str) -> Result<String> {
    crate::setup::ask(question, None)
}

pub fn remove(home: &Home, name: &str) -> Result<()> {
    userkeys::remove(home, &name.to_uppercase())?;
    println!("Removed.");
    Ok(())
}

/// Runs the vault's own installer as an admin.
pub fn vault(home: &Home, step: &str) -> Result<()> {
    if step == "remove" && !yes_or_no("Every key in it goes too. Remove it?", false)? {
        return Ok(());
    }
    let program = std::env::current_exe()?.with_file_name("chameleon-vault");
    let status = std::process::Command::new("sudo").arg(program).arg(step).status()?;
    if !status.success() {
        return Err("that didn't work".into());
    }
    if step == "install" {
        for name in userkeys::move_to_vault(home)? {
            println!("{name} has to stay in your keyring.");
        }
    }
    Ok(())
}
