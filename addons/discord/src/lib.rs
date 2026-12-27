//! The Discord add-on. The connector listens and sends replies, the tools are for everything
//! else, and setup checks the bot token.

mod api;
mod gate;
mod gateway;
mod hear;
mod people;
mod questions;
mod tools;
mod typing;

use api::{Api, id};
use chameleon_addon::{data, invalid, say, setting};
use gate::Gate;
use hear::{Bots, Ears, list};
use people::People;
use questions::Questions;
use serde_json::{Value, json};
use std::io::{self, BufRead};
use std::sync::{Mutex, mpsc};

const DISCORD: &str = "https://discord.com/api/v10";
/// See channels, send messages, in threads too, attach files, read back, and react.
const PERMISSIONS: u64 = 1 << 10 | 1 << 11 | 1 << 38 | 1 << 15 | 1 << 16 | 1 << 6;
/// Whether the bot can read messages that don't mention it. The second is for one in few servers.
const READS_ALL: u64 = 1 << 18 | 1 << 19;

pub fn run(part: &str) -> io::Result<()> {
    let token = setting("token").ok_or_else(|| invalid("there's no bot token yet"))?;
    // For testing without Discord.
    let test = std::env::var("CHAMELEON_TEST_DISCORD").ok().filter(|_| cfg!(debug_assertions));
    let api = Api::new(test.as_deref().unwrap_or(DISCORD), &token);
    match part {
        "connector" => connect(&api),
        "tools" => tools::run(&api, &data()?),
        "setup" => match std::env::var("SEARCH") {
            Ok(name) => search(&api, &name),
            Err(_) => set_up(&api),
        },
        _ => Err(invalid("that isn't a part of it")),
    }
}

fn connect(api: &Api) -> io::Result<()> {
    let bots = match setting("bots").as_deref() {
        Some("yes") => Bots::Yes,
        Some("mention") => Bots::Mention,
        _ => Bots::No,
    };
    let picked = setting("channels").unwrap_or_default().lines().map(String::from).collect();
    let app = api.get("/applications/@me")?;
    let me = api.get("/users/@me")?;
    let me = me["id"].as_str().unwrap_or_default();
    let data = data()?;
    let limit = setting("bot_limit").and_then(|limit| limit.parse().ok());
    let mut ears = Ears::new(api, me, bots, limit, picked, Gate::load(), &data)?;
    let data = data.as_path();
    let questions = &Mutex::new(Questions::new(api, gate::you()));
    std::thread::scope(|threads| {
        let (typing, places) = mpsc::channel();
        threads.spawn(|| typing::show(api, places));
        threads.spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                let sent = serde_json::from_str(&line).map_err(io::Error::other);
                let sent = sent.and_then(|reply: Value| {
                    let channel = reply["to"]["channel"].as_str().unwrap_or_default();
                    if let Some(on) = reply["replying"].as_bool() {
                        let _ = typing.send((id(channel)?.to_owned(), on));
                        return Ok(());
                    }
                    if reply["ask"].is_u64() {
                        return questions.lock().unwrap().ask(&reply);
                    }
                    if let Some(ask) = reply["asked"].as_u64() {
                        return questions.lock().unwrap().over(ask, reply["allowed"].as_bool());
                    }
                    let words = reply["text"].as_str().unwrap_or_default();
                    if reply["note"] == true {
                        return note(api, channel, words);
                    }
                    let words = People::load(data)?.address(words);
                    api.send(channel, &words, None, None).map(drop)
                });
                if let Err(error) = sent {
                    let _ = say(&json!({"problem": format!("something wasn't sent: {error}")}));
                }
            }
            // Chameleon is gone.
            std::process::exit(0);
        });
        let ended = gateway::listen(api, reads_all(&app), |what, data| {
            if what == "INTERACTION_CREATE" {
                if let Err(error) = questions.lock().unwrap().pressed(data) {
                    eprintln!("couldn't take in an answer: {error}");
                }
                return;
            }
            match ears.hear(what, data) {
                Ok(Some(event)) => {
                    if say(&event).is_err() {
                        std::process::exit(0);
                    }
                }
                Ok(None) => {}
                Err(error) => eprintln!("couldn't take in a message: {error}"),
            }
        });
        // The other thread would wait for replies for ever.
        if let Err(error) = ended {
            eprintln!("{error}");
        }
        std::process::exit(1);
    })
}

/// Chameleon's own words, in small print, so nobody takes them for the agent's.
fn note(api: &Api, channel: &str, text: &str) -> io::Result<()> {
    api.send(channel, &format!("-# {text}"), None, None).map(drop)
}

fn reads_all(app: &Value) -> bool {
    app["flags"].as_u64().unwrap_or_default() & READS_ALL != 0
}

fn set_up(api: &Api) -> io::Result<()> {
    let (me, app) = (api.get("/users/@me")?, api.get("/applications/@me")?);
    let name = me["username"].as_str().unwrap_or_default();
    say(&json!({"says": format!("Connected as {name}")}))?;
    if !reads_all(&app) {
        say(
            &json!({"note": "Message Content Intent is off on its Bot page, so they only see messages that mention them, and DMs."}),
        )?;
    }
    let servers = tools::servers(api)?;
    let id = app["id"].as_str().unwrap_or_default();
    let invite = format!(
        "https://discord.com/oauth2/authorize?client_id={id}&scope=bot&permissions={PERMISSIONS}"
    );
    say(&json!({"link": {"name": "Invite them to a server", "url": invite}}))?;
    let (mut channels, mut roles) = (vec![], vec![]);
    for server in &servers {
        let option = |id: &str, name: String| json!({"id": id, "name": name, "group": server.name, "in": server.id});
        channels.extend(server.channels.iter().map(|(id, name)| option(id, format!("#{name}"))));
        let all = api.get(&format!("/guilds/{}/roles", server.id)).unwrap_or_default();
        for role in list(&all) {
            // Everyone has the one with the server's own ID.
            if let (Some(id), Some(name)) = (role["id"].as_str(), role["name"].as_str())
                && id != server.id
                && name != "@everyone"
            {
                roles.push(option(id, name.into()));
            }
        }
    }
    let servers: Vec<_> =
        servers.iter().map(|one| json!({"id": one.id, "name": one.name})).collect();
    say(
        &json!({"options": {"servers": servers, "only": channels, "channels": channels, "roles": roles}}),
    )?;
    let picked = gate::ids(&setting("people").unwrap_or_default());
    let picked = picked.iter().filter_map(|id| person(&api.get(&format!("/users/{id}")).ok()?));
    say(&json!({"options": {"people": picked.collect::<Vec<_>>()}}))?;
    // A bot that belongs to a team has nobody here.
    let owner = &app["owner"];
    if app["team"].is_null() && owner["id"].is_string() {
        say(&json!({"you": {"id": owner["id"], "name": owner["username"]}}))?;
    }
    Ok(())
}

/// Finds people by the start of their name in the bot's servers, or by ID.
fn search(api: &Api, name: &str) -> io::Result<()> {
    let mut found: Vec<Value> = vec![];
    if let Ok(id) = id(name.trim()) {
        found.extend(api.get(&format!("/users/{id}")).ok().as_ref().and_then(person));
    } else {
        for server in list(&api.get("/users/@me/guilds")?) {
            let server = server["id"].as_str().unwrap_or_default();
            let query = encode(name.trim());
            let path = format!("/guilds/{server}/members/search?limit=10&query={query}");
            for member in list(&api.get(&path).unwrap_or_default()) {
                let Some(mut one) = person(&member["user"]) else { continue };
                if let Some(nick) = member["nick"].as_str() {
                    one["name"] = nick.into();
                }
                if !found.iter().any(|other| other["id"] == one["id"]) {
                    found.push(one);
                }
            }
        }
    }
    say(&json!({"options": {"people": found}}))
}

fn person(user: &Value) -> Option<Value> {
    let username = user["username"].as_str()?;
    let name = user["global_name"].as_str().unwrap_or(username);
    Some(json!({"id": user["id"].as_str()?, "name": name, "group": format!("@{username}")}))
}

/// For a web address.
fn encode(text: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric();
    let one =
        |byte| if plain(byte) { char::from(byte).to_string() } else { format!("%{byte:02X}") };
    text.bytes().map(one).collect()
}
