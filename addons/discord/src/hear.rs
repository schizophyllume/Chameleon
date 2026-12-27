//! Turning what happens on Discord into events for Chameleon.

use crate::api::{Api, id};
use crate::gate::{self, Gate, is_thread};
use crate::people::People;
use chameleon_addon::user;
use chameleon_core::files;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

/// The most of one file it gets, in bytes.
const BIGGEST: u64 = 25_000_000;
/// The most of a link's picture it gets, in bytes. Models don't take much bigger ones.
const BIGGEST_PREVIEW: u64 = 3_500_000;
const MOST_PREVIEWS: usize = 4;
/// The most of what was said before a mention that comes with it: messages, characters of each,
/// and files.
const MOST_BEFORE: usize = 20;
const LONGEST_BEFORE: usize = 500;
const MOST_FILES_BEFORE: usize = 4;
/// Files are copied when an agent is given them, so they aren't needed for long.
const KEEP_FILES: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long bots aren't heard for in a channel, if nobody else speaks.
const REST: Duration = Duration::from_secs(60 * 60);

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
    /// How many times in a row they hear bots in a channel, or two could go on for ever.
    limit: Option<u32>,
    /// By channel, and when the last one was.
    in_a_row: BTreeMap<String, (u32, Instant)>,
    /// The last message they were given in each channel.
    given: BTreeMap<String, u64>,
    /// The channels where they hear everything. "all" is every channel but the ones with a "-" in
    /// front.
    pub picked: Vec<String>,
    gate: Gate,
    /// The user's own ID, if they gave it.
    you: Option<String>,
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
        limit: Option<u32>,
        picked: Vec<String>,
        gate: Gate,
        data: &Path,
    ) -> io::Result<Ears<'a>> {
        let files = data.join("files");
        clear_old(&files)?;
        Ok(Ears {
            api,
            me: me.into(),
            bots,
            limit,
            in_a_row: BTreeMap::new(),
            given: BTreeMap::new(),
            picked,
            gate,
            you: gate::you(),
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
        let parent = channel["parent_id"].as_str().filter(|_| is_thread(channel));
        let parent = parent.map(String::from);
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

    fn parent(&mut self, channel: &str, is_dm: bool) -> Option<String> {
        self.channel(channel).filter(|_| !is_dm)?.parent.clone()
    }

    /// Whether the user lets this reach them. Without a `server` and a `member`, it's a DM.
    fn lets(
        &self,
        server: Option<&str>,
        channel: &str,
        parent: Option<&str>,
        who: &str,
        member: Option<&Value>,
    ) -> bool {
        let servers = || self.servers.keys().cloned().collect();
        self.gate.place(server, channel, parent) && self.gate.person(self.api, who, member, servers)
    }

    /// Counts a bot that would be heard. None if there have been too many, or if they're still
    /// heard, whether this is the last.
    fn count_bot(&mut self, channel: &str) -> Option<bool> {
        let Some(limit) = self.limit else { return Some(false) };
        let (count, last) = self.in_a_row.entry(channel.into()).or_insert((0, Instant::now()));
        if last.elapsed() >= REST {
            *count = 0;
        }
        if *count >= limit {
            return None;
        }
        (*count, *last) = (*count + 1, Instant::now());
        Some(*count == limit)
    }

    fn message(&mut self, message: &Value) -> io::Result<Option<Value>> {
        let author = message["author"]["id"].as_str().unwrap_or_default();
        // The rest are Discord's own, such as someone joining.
        let is_said = matches!(message["type"].as_u64(), Some(0 | 19));
        if author == self.me || !is_said {
            return Ok(None);
        }
        let channel = id(message["channel_id"].as_str().unwrap_or_default())?;
        let server = message["guild_id"].as_str();
        let is_dm = server.is_none();
        let is_bot = message["author"]["bot"] == true;
        if !is_bot {
            self.in_a_row.remove(channel);
        }
        let to_me = list(&message["mentions"]).iter().any(|user| user["id"] == *self.me)
            || list(&message["mention_roles"]).iter().any(|role| {
                role.as_str().is_some_and(|role| self.roles.iter().any(|mine| mine == role))
            });
        if is_bot && (self.bots == Bots::No || (self.bots == Bots::Mention && !to_me && !is_dm)) {
            return Ok(None);
        }
        let parent = self.parent(channel, is_dm);
        let member = (!is_dm).then_some(&message["member"]);
        if !self.lets(server, channel, parent.as_deref(), author, member) {
            return Ok(None);
        }
        let on = match (is_dm, to_me) {
            (true, _) => "discord.dm",
            (_, true) => "discord.mention",
            _ if self.hears_all(channel, parent.as_deref()) => "discord.message",
            _ => return Ok(None),
        };
        let is_last = match is_bot.then(|| self.count_bot(channel)) {
            Some(None) => return Ok(None),
            Some(Some(is_last)) => is_last,
            None => false,
        };
        let name = self.people.meet(message)?;
        let number = message["id"].as_str().unwrap_or_default();
        let message = &self.with_previews(message, channel, number);
        let place = self.place(channel, is_dm);
        let from = self.from(author);
        let mut text = format!("({place}, message {number}{from})\n");
        let mut files = vec![];
        // Where they hear everything, they've had the rest already.
        if let (Some(server), "discord.mention") = (server, on)
            && !self.hears_all(channel, parent.as_deref())
        {
            match self.before(server, channel, number) {
                Ok((said, sent)) if !said.is_empty() => {
                    text.push_str(&format!("(Said here before that. Times are UTC.\n{said})\n"));
                    files = sent;
                }
                Ok(_) => {}
                Err(error) => eprintln!("couldn't get what was said before: {error}"),
            }
        }
        self.given.insert(channel.into(), number.parse().unwrap_or_default());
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
        if is_last {
            text.push_str("\n(That's a lot of bot messages in a row. You won't hear bots here until a person speaks, or for an hour.)");
        }
        files.extend(self.files(message, number)?);
        Ok(Some(json!({
            "on": on, "id": number, "from": author, "name": name, "text": text,
            "files": files, "reply_to": {"channel": channel},
        })))
    }

    /// What was said in a channel since they last had a message from it, and the newest files.
    /// Only from people who can reach them, and from bots if they're heard like anyone.
    fn before(
        &mut self,
        server: &str,
        channel: &str,
        number: &str,
    ) -> io::Result<(String, Vec<PathBuf>)> {
        let path =
            format!("/channels/{channel}/messages?before={}&limit={MOST_BEFORE}", id(number)?);
        let found = self.api.get(&path)?;
        let given = self.given.get(channel).copied();
        let (mut lines, mut files) = (vec![], vec![]);
        let mut lets = BTreeMap::new();
        // The newest is first.
        for message in list(&found) {
            let number = message["id"].as_str().unwrap_or_default();
            let who = message["author"]["id"].as_str().unwrap_or_default();
            let is_mine = who == self.me;
            let is_old =
                given.map_or(is_mine, |given| number.parse().is_ok_and(|id: u64| id <= given));
            if is_old {
                break;
            }
            let is_bot = message["author"]["bot"] == true;
            if is_mine || (is_bot && self.bots != Bots::Yes) {
                continue;
            }
            let lets = lets.entry(who.to_owned());
            if !*lets.or_insert_with(|| self.gate.wrote(self.api, server, who)) {
                continue;
            }
            let name = self.people.meet(message)?;
            let said: String = self.said(message).chars().take(LONGEST_BEFORE).collect();
            if said.is_empty() {
                continue;
            }
            lines.push(line(message, &name, self.you.as_deref(), &said));
            if files.len() < MOST_FILES_BEFORE {
                files.extend(self.files(message, id(number)?)?);
            }
        }
        files.truncate(MOST_FILES_BEFORE);
        lines.reverse();
        Ok((lines.join("\n"), files))
    }

    fn hears_all(&self, channel: &str, parent: Option<&str>) -> bool {
        let has = |id: &str| self.picked.iter().any(|one| one == id);
        let either = |start: &str| {
            [Some(channel), parent].into_iter().flatten().any(|id| has(&format!("{start}{id}")))
        };
        either("") || (has("all") && !either("-"))
    }

    /// Someone reacting to something they said.
    fn reaction(&mut self, reaction: &Value) -> io::Result<Option<Value>> {
        let part = |key: &str| reaction[key].as_str().unwrap_or_default();
        let who = part("user_id");
        if reaction["message_author_id"] != *self.me || who == self.me {
            return Ok(None);
        }
        let (channel, number) = (id(part("channel_id"))?, id(part("message_id"))?);
        let server = reaction["guild_id"].as_str();
        let is_dm = server.is_none();
        let member = (!is_dm).then_some(&reaction["member"]);
        let parent = self.parent(channel, is_dm);
        if !self.lets(server, channel, parent.as_deref(), who, member) {
            return Ok(None);
        }
        // In a DM it only says who by number.
        let user = match reaction["member"]["user"].is_object() {
            true => reaction["member"]["user"].clone(),
            false => self.api.get(&format!("/users/{}", id(who)?)).unwrap_or_default(),
        };
        if user["bot"] == true && (self.bots != Bots::Yes || self.count_bot(channel).is_none()) {
            return Ok(None);
        }
        let name = self.people.meet(&json!({"author": user, "member": reaction["member"]}))?;
        let from = self.from(who);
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
            "text": format!("({place}, message {number}{from})\nreacted {shown} to what you said{to}"),
        })))
    }

    /// Anyone can call themselves what the user does, so it goes by the ID.
    fn from(&self, who: &str) -> String {
        match self.you.as_deref() == Some(who) {
            true => format!(", from your {}", user()),
            false => String::new(),
        }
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
        said(message, &self.people, &|id| self.channels.get(id).map(|channel| channel.name.clone()))
    }

    /// Gets what was sent with it. What can't be had is left out, and [`said`] still names it.
    fn files(&self, message: &Value, number: &str) -> io::Result<Vec<PathBuf>> {
        let all = |part: &str| -> Vec<&Value> {
            let whole = [message].into_iter().chain(forwarded(message));
            whole.flat_map(|one| list(&one[part])).collect()
        };
        let mut had = vec![];
        for (at, file) in all("attachments").into_iter().enumerate() {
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
        for (at, embed) in all("embeds").into_iter().take(MOST_PREVIEWS).enumerate() {
            // Only Discord's copy: the original could be anywhere, even on the user's network.
            let copy = |part: &str| embed[part]["proxy_url"].as_str();
            let Some(url) = copy("image").or(copy("thumbnail")) else { continue };
            let bytes = match self.api.download(url, BIGGEST_PREVIEW + 1) {
                Ok(bytes) => bytes,
                Err(error) => {
                    eprintln!("couldn't get a link's picture: {error}");
                    continue;
                }
            };
            let Some(kind) = picture(&bytes).filter(|_| bytes.len() as u64 <= BIGGEST_PREVIEW)
            else {
                continue;
            };
            let name = if embed["type"] == "gifv" { "one frame of the GIF" } else { "preview" };
            let folder = self.files.join(format!("{number}-link-{at}"));
            fs::create_dir_all(&folder)?;
            let path = folder.join(format!("{name}.{kind}"));
            fs::write(&path, bytes)?;
            had.push(path);
        }
        Ok(had)
    }

    /// Discord often adds what a link shows, such as a GIF, just after the message.
    fn with_previews(&self, message: &Value, channel: &str, number: &str) -> Value {
        let mut message = message.clone();
        let has_link = message["content"].as_str().is_some_and(|text| text.contains("https://"));
        for _ in 0..2 {
            if !has_link || !list(&message["embeds"]).is_empty() {
                break;
            }
            sleep(Duration::from_secs(1));
            match self.api.get(&format!("/channels/{channel}/messages/{number}")) {
                Ok(mut now) => message["embeds"] = now["embeds"].take(),
                Err(_) => break,
            }
        }
        message
    }
}

/// A message that was looked up, with when it's from and who wrote it.
pub fn line(message: &Value, name: &str, you: Option<&str>, said: &str) -> String {
    let when = message["timestamp"].as_str().unwrap_or_default().get(..16).unwrap_or_default();
    let id = message["author"]["id"].as_str().unwrap_or("?");
    format!(
        "[{}] {name} ({id}{}, message {}): {said}",
        when.replace('T', " "),
        if you == Some(id) { format!(", your {}", user()) } else { String::new() },
        message["id"].as_str().unwrap_or("?"),
    )
}

/// A message as someone would read it.
pub fn said(message: &Value, people: &People, channel: &dyn Fn(&str) -> Option<String>) -> String {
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
    for old in forwarded(message) {
        add(format!("[forwarded]\n{}", self::said(old, people, channel)));
    }
    said
}

/// The messages it forwards. Discord doesn't say who wrote them.
fn forwarded(message: &Value) -> impl Iterator<Item = &Value> {
    list(&message["message_snapshots"]).iter().map(|one| &one["message"])
}

/// What kind of picture it is, going by its first bytes. None if models can't see it.
fn picture(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => None,
    }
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
pub mod tests {
    use super::*;

    fn ears<'a>(api: &'a Api, folder: &Path, bots: Bots) -> Ears<'a> {
        let mut ears =
            Ears::new(api, "1", bots, Some(2), vec!["10".into()], Gate::default(), folder).unwrap();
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
    fn hears_everything_everywhere_but_where_they_dont() {
        let folder = tempfile::tempdir().unwrap();
        let api = Api::new("http://127.0.0.1:1", "t");
        let mut ears = ears(&api, folder.path(), Bots::No);
        ears.picked = vec!["all".into(), "-10".into()];
        assert!(ears.hears_all("11", None) && ears.hears_all("13", Some("11")));
        assert!(!ears.hears_all("10", None) && !ears.hears_all("12", Some("10")));
        ears.picked.push("12".into());
        assert!(ears.hears_all("12", Some("10")), "a thread picked by itself");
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
    fn stops_hearing_bots_that_go_on() {
        let folder = tempfile::tempdir().unwrap();
        let api = Api::new("http://127.0.0.1:1", "t");
        let mut ears = ears(&api, folder.path(), Bots::Yes);
        let mut say = |channel: &str, bot: bool| {
            let author = json!({"id": "3", "username": "newt", "bot": bot});
            let said = message(json!({"channel_id": channel, "author": author,
                "mentions": [{"id": "1", "username": "moth"}]}));
            let event = ears.hear("MESSAGE_CREATE", &said).unwrap();
            event.map(|event| event["text"].as_str().unwrap().contains("in a row"))
        };
        assert_eq!(
            [say("10", true), say("10", true), say("10", true)],
            [Some(false), Some(true), None]
        );
        assert_eq!(say("11", true), Some(false), "somewhere else");
        assert_eq!([say("10", false), say("10", true)], [Some(false), Some(false)]);
        ears.in_a_row.insert("10".into(), (2, Instant::now().checked_sub(REST).unwrap()));
        assert_eq!(ears.count_bot("10"), Some(false), "an hour later");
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

    /// A Discord that gives each of these answers once, and what it was asked.
    pub fn pretend(answers: Vec<Value>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let asked = std::thread::spawn(move || {
            let answer = |body: Value| {
                let mut stream = server.accept().unwrap().0;
                let mut request = [0; 2048];
                let size = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..size]).into_owned();
                let body = body.to_string();
                let head = format!("Content-Length: {}\r\nConnection: close", body.len());
                stream
                    .write_all(format!("HTTP/1.1 200 OK\r\n{head}\r\n\r\n{body}").as_bytes())
                    .unwrap();
                request.split(" HTTP").next().unwrap().to_owned()
            };
            answers.into_iter().map(answer).collect()
        });
        (base, asked)
    }

    #[test]
    fn a_mention_brings_what_was_said_before_it() {
        let old = |id: &str, who: &str, bot: bool, text: &str| {
            json!({"id": id, "content": text, "timestamp": "2026-12-23T22:05:09.1+00:00",
                "author": {"id": who, "username": format!("user{who}"), "bot": bot}})
        };
        let (base, asked) = pretend(vec![
            json!([
                old("99", "2", false, "seen pilot?"),
                old("98", "3", true, "beep"),
                old("97", "4", false, "let me in"),
                old("96", "1", true, "mine"),
                old("95", "2", false, "long ago")
            ]),
            json!([old("101", "2", false, "and newt?"), old("100", "2", false, "hi")]),
        ]);
        let folder = tempfile::tempdir().unwrap();
        let api = Api::new(&base, "t");
        let mut ears = ears(&api, folder.path(), Bots::Mention);
        ears.gate = Gate::only_people(&["2"]);
        let mention = json!([{"id": "1", "username": "moth"}]);
        let mut hear = |more: Value| {
            let event = ears.hear("MESSAGE_CREATE", &message(more)).unwrap().unwrap();
            event["text"].as_str().unwrap().to_owned()
        };
        assert_eq!(
            hear(json!({"content": "<@1>", "mentions": mention})),
            "(#mud in Pond, channel 11, message 100)\n(Said here before that. Times are UTC.\n\
             [2026-12-23 22:05] user2 (2, message 99): seen pilot?)\n@moth"
        );
        let next = hear(json!({"id": "102", "content": "<@1>", "mentions": mention}));
        assert!(next.contains("and newt?") && !next.contains("message 100)"), "{next}");
        // Everything there reaches them anyway, so it doesn't look.
        hear(json!({"id": "103", "channel_id": "10", "mentions": mention}));
        let path = |id| format!("GET /channels/11/messages?before={id}&limit=20");
        assert_eq!(asked.join().unwrap(), [path(100), path(102)]);
    }

    #[test]
    fn a_forwarded_message_comes_whole() {
        let (base, asked) = pretend(vec![json!("the video")]);
        let folder = tempfile::tempdir().unwrap();
        let api = Api::new(&base, "t");
        let mut ears = ears(&api, folder.path(), Bots::No);
        let video = json!({"filename": "tour.mp4", "size": 11, "url": format!("{base}/tour")});
        let old = json!({"content": "my room", "attachments": [video],
            "sticker_items": [{"name": "frog"}]});
        let forward = json!({"guild_id": null, "content": "", "message_reference": {"type": 1},
            "message_snapshots": [{"message": old}]});
        let event = ears.hear("MESSAGE_CREATE", &message(forward)).unwrap().unwrap();
        let said = "[forwarded]\nmy room\n[file: tour.mp4]\n[sticker: frog]";
        assert_eq!(event["text"], format!("(a DM, channel 11, message 100)\n{said}"));
        let file = Path::new(event["files"][0].as_str().unwrap());
        assert_eq!(file.file_name().unwrap(), "tour.mp4");
        assert_eq!(fs::read(file).unwrap(), b"\"the video\"");
        assert_eq!(asked.join().unwrap(), ["GET /tour"]);
    }

    #[test]
    fn sees_what_a_link_shows() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let here = base.clone();
        let asked = std::thread::spawn(move || {
            let mut asked = vec![];
            // The message without its preview, with it, then the pictures.
            for _ in 0..4 {
                let mut stream = server.accept().unwrap().0;
                let mut request = [0; 2048];
                let size = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..size]).into_owned();
                let path = request.split(' ').nth(1).unwrap().to_owned();
                let shows = |part: &str| {
                    json!({"url": format!("{here}/private"),
                    "proxy_url": format!("{here}/{part}")})
                };
                let body = match path.as_str() {
                    "/cat" => b"GIF89a cat".to_vec(),
                    "/page" => b"<html>no</html>".to_vec(),
                    _ if asked.is_empty() => json!({"embeds": []}).to_string().into(),
                    _ => json!({"embeds": [{"type": "gifv", "thumbnail": shows("cat")},
                        {"type": "link", "thumbnail": shows("page")},
                        {"type": "link", "thumbnail": {"url": format!("{here}/private")}}]})
                    .to_string()
                    .into(),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n", body.len());
                stream.write_all(format!("{head}Connection: close\r\n\r\n").as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
                asked.push(path);
            }
            asked
        });
        let folder = tempfile::tempdir().unwrap();
        let api = Api::new(&base, "t");
        let mut ears = ears(&api, folder.path(), Bots::No);
        let said = message(json!({"channel_id": "10", "content": "https://example.com/cat"}));
        let event = ears.hear("MESSAGE_CREATE", &said).unwrap().unwrap();
        let files = list(&event["files"]);
        assert_eq!(files.len(), 1, "{files:?}");
        let file = Path::new(files[0].as_str().unwrap());
        assert_eq!(file.file_name().unwrap(), "one frame of the GIF.gif");
        assert_eq!(fs::read(file).unwrap(), b"GIF89a cat");
        let path = "/channels/10/messages/100";
        assert_eq!(asked.join().unwrap(), [path, path, "/cat", "/page"]);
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
        ears.you = Some("2".into());
        let event = ears.hear("MESSAGE_CREATE", &message(json!({"guild_id": null}))).unwrap();
        assert_eq!(event.unwrap()["text"], "(a DM, channel 11, message 100, from your user)\nhi");
    }
}
