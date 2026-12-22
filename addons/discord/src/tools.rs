//! What they can do on Discord without being spoken to first.

use crate::api::{Api, File, id};
use crate::hear::{list, said};
use crate::people::People;
use chameleon_addon::{invalid, optional, required, serve, text, tool};
use chameleon_core::profile::Home;
use serde_json::{Value, json};
use std::path::Path;
use std::{fs, io};

const BIGGEST: u64 = 10_000_000;

pub fn run(api: &Api, data: &Path) -> io::Result<()> {
    serve("discord", tools(), |name, arguments| call(api, data, name, arguments))
}

fn tools() -> Value {
    json!([
        tool(
            "list_channels",
            "List the servers you're in on Discord, and their channels.",
            &[],
            json!({})
        ),
        tool(
            "read_messages",
            "Read what was said in a Discord channel or DM, oldest first.",
            &["channel"],
            json!({
                "channel": text("Its ID"),
                "before": text("A message's ID, for what came before it"),
                "count": {"type": "integer", "description": "30 if you leave it out, 100 at most"}
            })
        ),
        tool(
            "send_message",
            "Send a message on Discord. When something there woke you, your reply is sent for you, \
             so this is only for anything else. @Name mentions someone who has talked with you.",
            &[],
            json!({
                "channel": text("The channel's ID"),
                "person": text("Or someone's ID, for a DM"),
                "text": text("What to say"),
                "reply_to": text("The ID of the message it answers"),
                "file": text("A file to send with it, from a folder you can use")
            })
        ),
        tool(
            "react",
            "React to a message on Discord. If that says it all, reply [silent].",
            &["channel", "message", "emoji"],
            json!({
                "channel": text("The channel's ID"),
                "message": text("The message's ID"),
                "emoji": text("An emoji, or name:id for one of the server's own")
            })
        ),
    ])
}

fn call(api: &Api, data: &Path, name: &str, arguments: &Value) -> io::Result<String> {
    let optional = |key| optional(arguments, key);
    let required = |key| required(arguments, key);
    match name {
        "list_channels" => {
            let mut said = String::new();
            for server in servers(api)? {
                said.push_str(&format!("{}\n", server.name));
                for (id, name) in server.channels {
                    said.push_str(&format!("  #{name}: {id}\n"));
                }
            }
            Ok(if said.is_empty() { "you aren't in any servers yet".into() } else { said })
        }
        "read_messages" => {
            let count = arguments["count"].as_u64().unwrap_or(30).clamp(1, 100);
            let mut path =
                format!("/channels/{}/messages?limit={count}", id(required("channel")?)?);
            if let Some(before) = optional("before") {
                path.push_str(&format!("&before={}", id(before)?));
            }
            read(&api.get(&path)?, data)
        }
        "send_message" => {
            let channel = match (optional("channel"), optional("person")) {
                (Some(channel), None) => channel.to_owned(),
                (None, Some(person)) => {
                    let to = json!({"recipient_id": id(person)?});
                    let channel = api.post("/users/@me/channels", &to)?;
                    channel["id"].as_str().unwrap_or_default().into()
                }
                _ => return Err(invalid("give either \"channel\" or \"person\"")),
            };
            let file = optional("file").map(file).transpose()?;
            let words = People::load(data)?.address(optional("text").unwrap_or_default());
            if words.trim().is_empty() && file.is_none() {
                return Err(invalid("there's nothing to send"));
            }
            let sent = api.send(&channel, &words, optional("reply_to"), file)?;
            Ok(format!("sent, as message {sent} in channel {channel}"))
        }
        "react" => {
            let (channel, message) = (id(required("channel")?)?, id(required("message")?)?);
            let emoji = required("emoji")?.trim_matches([':', '<', '>', ' ']);
            let emoji: String = emoji.bytes().map(|byte| format!("%{byte:02X}")).collect();
            api.put(&format!("/channels/{channel}/messages/{message}/reactions/{emoji}/@me"))?;
            Ok("done".into())
        }
        _ => Err(invalid(format!("there's no tool called {name}"))),
    }
}

pub struct Server {
    pub name: String,
    /// The ones that have words: IDs and names.
    pub channels: Vec<(String, String)>,
}

pub fn servers(api: &Api) -> io::Result<Vec<Server>> {
    let mut servers = vec![];
    for server in list(&api.get("/users/@me/guilds")?) {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let channels = api.get(&format!("/guilds/{}/channels", id(&text(&server["id"]))?))?;
        let mut channels: Vec<_> = list(&channels)
            .iter()
            .filter(|channel| matches!(channel["type"].as_u64(), Some(0 | 5)))
            .collect();
        channels.sort_by_key(|channel| channel["position"].as_u64());
        let channels = channels.into_iter().map(|one| (text(&one["id"]), text(&one["name"])));
        servers.push(Server { name: text(&server["name"]), channels: channels.collect() });
    }
    Ok(servers)
}

fn read(messages: &Value, data: &Path) -> io::Result<String> {
    let mut people = People::load(data)?;
    let mut lines = vec!["Times are UTC.".to_owned()];
    for message in list(messages).iter().rev() {
        let name = people.meet(message)?;
        let when = message["timestamp"].as_str().unwrap_or_default().get(..16).unwrap_or_default();
        let part = |value: &Value| value.as_str().unwrap_or("?").to_owned();
        lines.push(format!(
            "[{}] {name} ({}, message {}): {}",
            when.replace('T', " "),
            part(&message["author"]["id"]),
            part(&message["id"]),
            said(message, &people, |_| None)
        ));
    }
    Ok(if lines.len() == 1 { "nothing there".into() } else { lines.join("\n") })
}

/// One they're allowed to read. This runs outside any container, so it has to check.
fn file(path: &str) -> io::Result<File> {
    let agent = std::env::var("CHAMELEON_AGENT").unwrap_or_default();
    let path = Home::find()?.open(&agent)?.settings.access.file(path)?;
    if fs::metadata(&path)?.len() > BIGGEST {
        return Err(invalid("Discord only takes files up to 10 MB"));
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(File { name, bytes: fs::read(&path)? })
}
