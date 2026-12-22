//! The Discord add-on. The connector listens and sends replies, the tools are for everything
//! else, and setup checks the bot token.

mod api;
mod gateway;
mod hear;
mod people;
mod tools;
mod typing;

use api::{Api, id};
use chameleon_addon::{data, invalid, say, setting};
use hear::{Bots, Ears};
use people::People;
use serde_json::{Value, json};
use std::io::{self, BufRead};
use std::sync::mpsc;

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
        "setup" => set_up(&api),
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
    let mut ears = Ears::new(api, me, bots, picked, &data)?;
    let data = data.as_path();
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
                    let words = reply["text"].as_str().unwrap_or_default();
                    let words = People::load(data)?.address(words);
                    api.send(channel, &words, None, None).map(drop)
                });
                if let Err(error) = sent {
                    let _ = say(&json!({"problem": format!("a reply wasn't sent: {error}")}));
                }
            }
            // Chameleon is gone.
            std::process::exit(0);
        });
        let ended =
            gateway::listen(api, reads_all(&app), |what, data| match ears.hear(what, data) {
                Ok(Some(event)) => {
                    if say(&event).is_err() {
                        std::process::exit(0);
                    }
                }
                Ok(None) => {}
                Err(error) => eprintln!("couldn't take in a message: {error}"),
            });
        // The other thread would wait for replies for ever.
        if let Err(error) = ended {
            eprintln!("{error}");
        }
        std::process::exit(1);
    })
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
    let mut options = vec![];
    for server in &servers {
        options.extend(
            server.channels.iter().map(
                |(id, name)| json!({"id": id, "name": format!("#{name}"), "group": server.name}),
            ),
        );
    }
    say(&json!({"options": {"channels": options}}))?;
    // A bot that belongs to a team has nobody here.
    let owner = &app["owner"];
    if app["team"].is_null() && owner["id"].is_string() {
        say(&json!({"you": {"id": owner["id"], "name": owner["username"]}}))?;
    }
    Ok(())
}
