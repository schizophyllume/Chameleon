//! What they can do on Discord without being spoken to first.

use crate::api::{Api, File, id};
use crate::gate::{self, Gate};
use crate::hear::{line, list, said};
use crate::people::People;
use crate::questions::is_question;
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
             and what you say before using a tool goes at once, so this is only for anything else. \
             @Name mentions someone who has talked with you.",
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
        tool(
            "edit_message",
            "Change what one of your own messages on Discord says.",
            &["channel", "message", "text"],
            json!({
                "channel": text("The channel's ID"),
                "message": text("The message's ID"),
                "text": text("What it should say instead")
            })
        ),
        tool(
            "delete_message",
            "Delete one of your own messages on Discord, for good.",
            &["channel", "message"],
            json!({
                "channel": text("The channel's ID"),
                "message": text("The message's ID")
            })
        ),
    ])
}

fn call(api: &Api, data: &Path, name: &str, arguments: &Value) -> io::Result<String> {
    let optional = |key| optional(arguments, key);
    let required = |key| required(arguments, key);
    let gate = Gate::load();
    match name {
        "list_channels" => {
            let mut said = String::new();
            for server in servers(api)? {
                let mut channels = server.channels;
                channels.retain(|(id, _)| gate.place(Some(&server.id), id, None));
                if channels.is_empty() {
                    continue;
                }
                said.push_str(&format!("{}\n", server.name));
                for (id, name) in channels {
                    said.push_str(&format!("  #{name}: {id}\n"));
                }
            }
            Ok(if said.is_empty() { "there are none you can use yet".into() } else { said })
        }
        "read_messages" => {
            let count = arguments["count"].as_u64().unwrap_or(30).clamp(1, 100);
            let channel = id(required("channel")?)?;
            gate.check(api, channel)?;
            let mut path = format!("/channels/{channel}/messages?limit={count}");
            if let Some(before) = optional("before") {
                path.push_str(&format!("&before={}", id(before)?));
            }
            read(&api.get(&path)?, data)
        }
        "send_message" => {
            let channel = match (optional("channel"), optional("person")) {
                (Some(channel), None) => {
                    gate.check(api, channel)?;
                    channel.to_owned()
                }
                (None, Some(person)) => {
                    gate.check_dm(api, person)?;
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
            gate.check(api, channel)?;
            let emoji = required("emoji")?.trim_matches([':', '<', '>', ' ']);
            let emoji: String = emoji.bytes().map(|byte| format!("%{byte:02X}")).collect();
            api.put(&format!("/channels/{channel}/messages/{message}/reactions/{emoji}/@me"))?;
            Ok("done".into())
        }
        "edit_message" => {
            let message = own(api, &gate, required("channel")?, required("message")?)?;
            api.edit(&message, &People::load(data)?.address(required("text")?))?;
            Ok("done".into())
        }
        "delete_message" => {
            api.delete(&own(api, &gate, required("channel")?, required("message")?)?)?;
            Ok("done".into())
        }
        _ => Err(invalid(format!("there's no tool called {name}"))),
    }
}

/// The path of a message they sent. Discord would let a bot that's a moderator delete anyone's.
fn own(api: &Api, gate: &Gate, channel: &str, message: &str) -> io::Result<String> {
    let path = format!("/channels/{}/messages/{}", id(channel)?, id(message)?);
    gate.check(api, channel)?;
    let me = api.get("/users/@me")?;
    let message = api.get(&path)?;
    let author = &message["author"]["id"];
    if !author.is_string() || *author != me["id"] {
        return Err(invalid("that message isn't yours"));
    }
    // Or they could change what the user is about to say yes to.
    if is_question(&message) {
        return Err(invalid("that's a question for your user, so you can't change it"));
    }
    Ok(path)
}

pub struct Server {
    pub id: String,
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
        servers.push(Server {
            id: text(&server["id"]),
            name: text(&server["name"]),
            channels: channels.collect(),
        });
    }
    Ok(servers)
}

fn read(messages: &Value, data: &Path) -> io::Result<String> {
    let mut people = People::load(data)?;
    let you = gate::you();
    let mut lines = vec!["Times are UTC.".to_owned()];
    for message in list(messages).iter().rev() {
        let name = people.meet(message)?;
        let said = said(message, &people, &|_| None);
        lines.push(line(message, &name, you.as_deref(), &said));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hear::tests::pretend;

    #[test]
    fn only_their_own_messages_can_be_changed() {
        let by = |who: &str| json!({"id": "52", "author": {"id": who}});
        let (me, message) = (json!({"id": "1"}), "/channels/10/messages/52");
        let folder = tempfile::tempdir().unwrap();
        let which = json!({"channel": "10", "message": "52", "text": "better"});
        let run = |name: &str, answers| {
            let (base, asked) = pretend(answers);
            let done = call(&Api::new(&base, "t"), folder.path(), name, &which);
            (done.map_err(|error| error.to_string()), asked.join().unwrap())
        };
        let looks = ["GET /users/@me".to_owned(), format!("GET {message}")];
        for (name, method) in [("edit_message", "PATCH"), ("delete_message", "DELETE")] {
            let (done, asked) = run(name, vec![me.clone(), by("1"), json!({})]);
            assert_eq!(done.unwrap(), "done");
            assert_eq!(asked, [&looks[..], &[format!("{method} {message}")]].concat());
            let (done, asked) = run(name, vec![me.clone(), by("2")]);
            assert_eq!(
                (done.unwrap_err().as_str(), &asked[..]),
                ("that message isn't yours", &looks[..])
            );
            let mut question = by("1");
            question["components"] = json!([{"type": 1}]);
            let (done, asked) = run(name, vec![me.clone(), question]);
            assert!(done.unwrap_err().contains("a question for your user"));
            assert_eq!(asked, looks);
        }
    }
}
