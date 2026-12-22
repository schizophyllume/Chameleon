//! Turning what happens on Discord into events for Chameleon.

use crate::api::{Api, id};
use crate::people::People;
use chameleon_core::files;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The most of one file it gets, in bytes.
const BIGGEST: u64 = 25_000_000;
/// Files are copied when an agent is given them, so they aren't needed for long.
const KEEP_FILES: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Clone, Copy, PartialEq)]
pub enum Bots {
    No,
    Mention,
    Yes,
}

struct Channel {
    name: String,
    server: Option<String>,
    /// The channel a thread is in.
    parent: Option<String>,
}

pub struct Ears<'a> {
    pub api: &'a Api,
    /// The bot's own ID.
    pub me: String,
    pub bots: Bots,
    /// The channels where they hear everything.
    pub picked: Vec<String>,
    pub people: People,
    files: PathBuf,
    servers: BTreeMap<String, String>,
    channels: BTreeMap<String, Channel>,
    /// The role each server made for the bot, which people often mention instead of it.
    roles: Vec<String>,
}

impl<'a> Ears<'a> {
    pub fn new(
        api: &'a Api,
        me: &str,
        bots: Bots,
        picked: Vec<String>,
        data: &Path,
    ) -> io::Result<Ears<'a>> {
        let files = data.join("files");
        clear_old(&files)?;
        Ok(Ears {
            api,
            me: me.into(),
            bots,
            picked,
            people: People::load(data)?,
            files,
            servers: BTreeMap::new(),
            channels: BTreeMap::new(),
            roles: vec![],
        })
    }

    /// The event for something that happened, if it's one.
    pub fn hear(&mut self, what: &str, data: &Value) -> io::Result<Option<Value>> {
        match what {
            "GUILD_CREATE" => self.see_server(data),
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "THREAD_CREATE" | "THREAD_UPDATE" => {
                self.see_channel(data, data["guild_id"].as_str());
            }
            "MESSAGE_CREATE" => return self.message(data),
            "MESSAGE_REACTION_ADD" => return self.reaction(data),
            _ => {}
        }
        Ok(None)
    }

    fn see_server(&mut self, server: &Value) {
        let Some(id) = server["id"].as_str() else { return };
        self.servers.insert(id.into(), server["name"].as_str().unwrap_or_default().into());
        for channel in list(&server["channels"]).iter().chain(list(&server["threads"])) {
            self.see_channel(channel, Some(id));
        }
        let mine = list(&server["roles"]).iter().filter(|role| role["tags"]["bot_id"] == *self.me);
        self.roles.extend(mine.filter_map(|role| role["id"].as_str().map(String::from)));
    }

    fn see_channel(&mut self, channel: &Value, server: Option<&str>) {
        let Some(id) = channel["id"].as_str() else { return };
        // For an ordinary channel, the parent is only the heading it's under.
        let is_thread = matches!(channel["type"].as_u64(), Some(10..=12));
        let parent = channel["parent_id"].as_str().filter(|_| is_thread).map(String::from);
        let name = channel["name"].as_str().unwrap_or_default().into();
        let server = server.map(String::from);
        self.channels.insert(id.into(), Channel { name, server, parent });
    }

    fn channel(&mut self, id: &str) -> Option<&Channel> {
        if !self.channels.contains_key(id) {
            let found = self.api.get(&format!("/channels/{id}")).ok()?;
            self.see_channel(&found, found["guild_id"].as_str());
        }
        self.channels.get(id)
    }

    fn message(&mut self, message: &Value) -> io::Result<Option<Value>> {
        let author = message["author"]["id"].as_str().unwrap_or_default();
        // The rest are Discord's own, such as someone joining.
        let is_said = matches!(message["type"].as_u64(), Some(0 | 19));
        if author == self.me || !is_said {
            return Ok(None);
        }
        let channel = id(message["channel_id"].as_str().unwrap_or_default())?;
        let is_dm = message["guild_id"].is_null();
        let to_me = list(&message["mentions"]).iter().any(|user| user["id"] == *self.me)
            || list(&message["mention_roles"]).iter().any(|role| {
                role.as_str().is_some_and(|role| self.roles.iter().any(|mine| mine == role))
            });
        if message["author"]["bot"] == true
            && (self.bots == Bots::No || (self.bots == Bots::Mention && !to_me && !is_dm))
        {
            return Ok(None);
        }
        let parent = self.channel(channel).and_then(|channel| channel.parent.clone());
        let picked = |id: &str| self.picked.iter().any(|one| one == id);
        let on = match (is_dm, to_me) {
            (true, _) => "discord.dm",
            (_, true) => "discord.mention",
            _ if picked(channel) || parent.as_deref().is_some_and(picked) => "discord.message",
            _ => return Ok(None),
        };
        let name = self.people.meet(message)?;
        let number = message["id"].as_str().unwrap_or_default();
        let place = self.place(channel, is_dm);
        let mut text = format!("({place}, message {number})\n");
        let answered = &message["referenced_message"];
        if answered.is_object() {
            self.people.meet(answered)?;
            let who = match answered["author"]["id"] == *self.me {
                true => "you",
                false => &self.people.meet(answered)?,
            };
            let said: String = self.said(answered).chars().take(300).collect();
            text.push_str(&format!("(answering {who}: {said})\n"));
        }
        text.push_str(&self.said(message));
        Ok(Some(json!({
            "on": on, "id": number, "from": author, "name": name, "text": text,
            "files": self.files(message, number)?, "reply_to": {"channel": channel},
        })))
    }

    /// Someone reacting to something they said.
    fn reaction(&mut self, reaction: &Value) -> io::Result<Option<Value>> {
        let part = |key: &str| reaction[key].as_str().unwrap_or_default();
        let who = part("user_id");
        if reaction["message_author_id"] != *self.me || who == self.me {
            return Ok(None);
        }
        let (channel, number) = (id(part("channel_id"))?, id(part("message_id"))?);
        let is_dm = reaction["guild_id"].is_null();
        // In a DM it only says who by number.
        let user = match reaction["member"]["user"].is_object() {
            true => reaction["member"]["user"].clone(),
            false => self.api.get(&format!("/users/{}", id(who)?)).unwrap_or_default(),
        };
        if user["bot"] == true && self.bots != Bots::Yes {
            return Ok(None);
        }
        let name = self.people.meet(&json!({"author": user, "member": reaction["member"]}))?;
        let emoji = &reaction["emoji"];
        let shown = emoji["name"].as_str().unwrap_or("?");
        let shown = if emoji["id"].is_null() { shown.into() } else { format!(":{shown}:") };
        let place = self.place(channel, is_dm);
        let message = self.api.get(&format!("/channels/{channel}/messages/{number}"));
        let said = message.map(|message| self.said(&message)).unwrap_or_default();
        let said: String = said.chars().take(300).collect();
        let to = if said.is_empty() { String::new() } else { format!(": {said}") };
        Ok(Some(json!({
            "on": "discord.reaction", "id": format!("{number}-{who}-{shown}"), "from": who,
            "name": name, "reply_to": {"channel": channel},
            "text": format!("({place}, message {number})\nreacted {shown} to what you said{to}"),
        })))
    }

    /// Where something happened, in words.
    fn place(&mut self, channel: &str, is_dm: bool) -> String {
        if is_dm {
            return format!("a DM, channel {channel}");
        }
        let (name, server) = self
            .channel(channel)
            .map_or(Default::default(), |channel| (channel.name.clone(), channel.server.clone()));
        let server = server.and_then(|id| self.servers.get(&id).cloned());
        let server = server.map(|server| format!(" in {server}")).unwrap_or_default();
        format!("#{name}{server}, channel {channel}")
    }

    pub fn said(&self, message: &Value) -> String {
        said(message, &self.people, |id| self.channels.get(id).map(|channel| channel.name.clone()))
    }

    /// Gets what was sent with it. What can't be had is left out, and [`said`] still names it.
    fn files(&self, message: &Value, number: &str) -> io::Result<Vec<PathBuf>> {
        let mut had = vec![];
        for (at, file) in list(&message["attachments"]).iter().enumerate() {
            let size = file["size"].as_u64().unwrap_or(u64::MAX);
            let (Some(url), true) = (file["url"].as_str(), size <= BIGGEST) else { continue };
            let name = file["filename"].as_str().unwrap_or("file").replace(['/', '\\', ':'], "_");
            // Each in a folder of its own, so the agent sees the name it was sent with.
            let folder = self.files.join(format!("{number}-{at}"));
            match self.api.download(url, BIGGEST) {
                Ok(bytes) => {
                    let path = files::child(&folder, name.trim_start_matches('.'))?;
                    fs::create_dir_all(&folder)?;
                    fs::write(&path, bytes)?;
                    had.push(path);
                }
                Err(error) => eprintln!("couldn't get {name}: {error}"),
            }
        }
        Ok(had)
    }
}

/// A message as someone would read it.
pub fn said(message: &Value, people: &People, channel: impl Fn(&str) -> Option<String>) -> String {
    let mut said = people.readable(message["content"].as_str().unwrap_or_default(), channel);
    let mut add = |more: String| {
        if !said.is_empty() {
            said.push('\n');
        }
        said.push_str(&more);
    };
    for file in list(&message["attachments"]) {
        add(format!("[file: {}]", file["filename"].as_str().unwrap_or("?")));
    }
    for sticker in list(&message["sticker_items"]) {
        add(format!("[sticker: {}]", sticker["name"].as_str().unwrap_or("?")));
    }
    for embed in list(&message["embeds"]) {
        let parts = ["title", "description"].map(|part| embed[part].as_str().unwrap_or_default());
        let parts = parts.join("\n");
        if !parts.trim().is_empty() {
            add(format!("[preview: {}]", parts.trim()));
        }
    }
    said
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn clear_old(folder: &Path) -> io::Result<()> {
    for name in files::list(folder)? {
        let old = folder.join(name);
        let changed = fs::metadata(&old)?.modified()?;
        if SystemTime::now().duration_since(changed).is_ok_and(|age| age > KEEP_FILES) {
            fs::remove_dir_all(old)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ears<'a>(api: &'a Api, folder: &Path, bots: Bots) -> Ears<'a> {
        let mut ears = Ears::new(api, "1", bots, vec!["10".into()], folder).unwrap();
        let server = json!({"id": "5", "name": "Pond",
            "channels": [{"id": "10", "name": "moss", "type": 0},
                {"id": "11", "name": "mud", "type": 0, "parent_id": "10"}],
            "threads": [{"id": "12", "name": "frogs", "type": 11, "parent_id": "10"}],
            "roles": [{"id": "20", "tags": {"bot_id": "1"}}, {"id": "21"}]});
        assert!(ears.hear("GUILD_CREATE", &server).unwrap().is_none());
        ears
    }

    fn message(more: Value) -> Value {
        let mut message = json!({"id": "100", "type": 0, "channel_id": "11", "guild_id": "5",
            "author": {"id": "2", "username": "robin"}, "content": "hi"});
        message.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        message
    }

    #[test]
    fn hears_what_is_for_them() {
        let folder = tempfile::tempdir().unwrap();
        let api = Api::new("http://127.0.0.1:1", "t");
        let mut quiet = ears(&api, folder.path(), Bots::Mention);
        let mut on = |more| {
            let event = quiet.hear("MESSAGE_CREATE", &message(more)).unwrap();
            event.map_or("nothing".into(), |event| event["on"].as_str().unwrap().to_owned())
        };
        let mentions = json!([{"id": "1", "username": "moth"}]);
        assert_eq!(on(json!({})), "nothing", "a channel that wasn't picked");
        assert_eq!(on(json!({"channel_id": "10"})), "discord.message");
        assert_eq!(on(json!({"channel_id": "12"})), "discord.message", "a thread in one");
        assert_eq!(on(json!({"mentions": mentions})), "discord.mention");
        assert_eq!(on(json!({"mention_roles": ["20"]})), "discord.mention");
        assert_eq!(on(json!({"mention_roles": ["21"]})), "nothing");
        assert_eq!(on(json!({"guild_id": null})), "discord.dm");
        assert_eq!(on(json!({"guild_id": null, "type": 7})), "nothing");
        assert_eq!(on(json!({"guild_id": null, "author": {"id": "1"}})), "nothing", "themselves");
        let bot = json!({"id": "3", "username": "newt", "bot": true});
        assert_eq!(on(json!({"channel_id": "10", "author": bot})), "nothing");
        assert_eq!(on(json!({"mentions": mentions, "author": bot})), "discord.mention");
    }

    #[test]
    fn hears_reactions_to_what_they_said() {
        let folder = tempfile::tempdir().unwrap();
        let api = Api::new("http://127.0.0.1:1", "t");
        let mut ears = ears(&api, folder.path(), Bots::No);
        let mut react = |author: &str, who: &str, bot: bool| {
            let user = json!({"id": who, "username": "robin", "bot": bot});
            let reaction = json!({"user_id": who, "channel_id": "10", "message_id": "100",
                "guild_id": "5", "message_author_id": author, "member": {"user": user},
                "emoji": {"id": null, "name": "🌿"}});
            ears.hear("MESSAGE_REACTION_ADD", &reaction).unwrap()
        };
        let event = react("1", "2", false).unwrap();
        assert_eq!((&event["on"], &event["name"]), (&json!("discord.reaction"), &json!("robin")));
        let text = "(#moss in Pond, channel 10, message 100)\nreacted 🌿 to what you said";
        assert_eq!(event["text"], text);
        assert!(react("2", "2", false).is_none(), "someone else's message");
        assert!(react("1", "1", false).is_none(), "their own");
        assert!(react("1", "3", true).is_none(), "a bot");
    }

    #[test]
    fn says_who_where_and_what() {
        let folder = tempfile::tempdir().unwrap();
        let api = Api::new("http://127.0.0.1:1", "t");
        let mut ears = ears(&api, folder.path(), Bots::No);
        let answered = json!({"author": {"id": "1", "username": "moth"}, "content": "moss?"});
        let event = ears.hear(
            "MESSAGE_CREATE",
            &message(json!({"content": "<@1> yes", "type": 19, "referenced_message": answered,
                "mentions": [{"id": "1", "username": "moth"}],
                "sticker_items": [{"name": "frog"}]})),
        );
        let event = event.unwrap().unwrap();
        let text = "(#mud in Pond, channel 11, message 100)\n(answering you: moss?)\n@moth yes\n[sticker: frog]";
        assert_eq!(event["text"], text);
        assert_eq!((&event["from"], &event["name"]), (&json!("2"), &json!("robin")));
        assert_eq!(event["reply_to"], json!({"channel": "11"}));
    }
}
