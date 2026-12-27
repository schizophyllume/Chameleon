//! Which places and people the user lets them have. The connector and the tools both ask here.

use crate::api::{Api, id};
use crate::hear::list;
use chameleon_addon::{invalid, setting};
use serde_json::Value;
use std::io;

#[derive(Clone, Copy, Default, PartialEq)]
enum Who {
    #[default]
    Anyone,
    /// Only the user.
    You,
    /// Only the people and roles in the allow list.
    Listed,
    Nobody,
}

#[derive(Default)]
pub struct Gate {
    /// In servers, and in DMs.
    who: Who,
    dms: Who,
    you: Option<String>,
    people: Vec<String>,
    roles: Vec<String>,
    /// The only servers and channels they have, or empty for all of them. The window puts "none"
    /// in the channels when they have none at all.
    servers: Vec<String>,
    channels: Vec<String>,
}

impl Gate {
    pub fn load() -> Gate {
        Gate::new(setting)
    }

    fn new(setting: impl Fn(&str) -> Option<String>) -> Gate {
        let lines = |key| -> Vec<String> {
            setting(key).unwrap_or_default().lines().map(String::from).collect()
        };
        let (dms, people, roles) = (setting("dms"), setting("people"), lines("roles"));
        let dms = dms.as_deref();
        let who = match setting("who").as_deref() {
            Some("you") => Who::You,
            Some("list") => Who::Listed,
            // The window clears a list that nothing uses, so this is an older or hand-made one.
            _ if dms != Some("list") && (people.is_some() || !roles.is_empty()) => Who::Listed,
            _ => Who::Anyone,
        };
        let dms = match dms {
            Some("no") => Who::Nobody,
            Some("you") => Who::You,
            Some("list") => Who::Listed,
            _ => who,
        };
        let mut channels = lines("only");
        // Where they hear everything counts, or picking it would do nothing.
        if !channels.is_empty() {
            channels.extend(lines("channels"));
        }
        // If what was typed isn't an ID, it lets nobody in rather than everyone.
        let people = ids(&people.unwrap_or_default());
        let you = setting("you").and_then(|you| ids(&you).pop());
        Gate { who, dms, you, people, roles, servers: lines("servers"), channels }
    }

    /// Without a `server`, it's a DM. `parent` is the channel that a thread is in.
    pub fn place(&self, server: Option<&str>, channel: &str, parent: Option<&str>) -> bool {
        let Some(server) = server else { return self.dms != Who::Nobody };
        let has = |all: &[String], id: &str| all.is_empty() || all.iter().any(|one| one == id);
        has(&self.servers, server)
            && (has(&self.channels, channel) || parent.is_some_and(|id| has(&self.channels, id)))
    }

    /// `member` is who they are in the server it happened in. A DM doesn't have one, so it looks
    /// for their roles in all of `servers`.
    pub fn person(
        &self,
        api: &Api,
        who: &str,
        member: Option<&Value>,
        servers: impl FnOnce() -> Vec<String>,
    ) -> bool {
        match if member.is_some() { self.who } else { self.dms } {
            Who::Anyone => return true,
            Who::Nobody => return false,
            Who::You => return self.you.as_deref() == Some(who),
            Who::Listed => {}
        }
        let has = |member: &Value| {
            list(&member["roles"])
                .iter()
                .any(|role| self.roles.iter().any(|one| role == one.as_str()))
        };
        self.people.iter().any(|one| one == who)
            || match member {
                Some(member) => has(member),
                None if self.roles.is_empty() || id(who).is_err() => false,
                None => servers().iter().any(|server| {
                    api.get(&format!("/guilds/{server}/members/{who}")).is_ok_and(|one| has(&one))
                }),
            }
    }

    /// The same, for a message that was looked up. Those don't say who someone is in the server.
    pub fn wrote(&self, api: &Api, server: &str, who: &str) -> bool {
        let by_role = self.who == Who::Listed && !self.roles.is_empty();
        let member = match by_role && id(who).is_ok() && self.people.iter().all(|one| one != who) {
            true => api.get(&format!("/guilds/{server}/members/{who}")).unwrap_or_default(),
            false => Value::Null,
        };
        self.person(api, who, Some(&member), Vec::new)
    }

    /// For the tools, which only get a channel's ID.
    pub fn check(&self, api: &Api, channel: &str) -> io::Result<()> {
        if self.dms == Who::Anyone && self.servers.is_empty() && self.channels.is_empty() {
            return Ok(());
        }
        let found = api.get(&format!("/channels/{}", id(channel)?))?;
        if matches!(found["type"].as_u64(), Some(1 | 3)) {
            return self.check_dm(api, found["recipients"][0]["id"].as_str().unwrap_or_default());
        }
        let parent = found["parent_id"].as_str().filter(|_| is_thread(&found));
        match self.place(Some(found["guild_id"].as_str().unwrap_or_default()), channel, parent) {
            true => Ok(()),
            false => Err(invalid("the user hasn't given you that channel")),
        }
    }

    /// They can only have DMs with people who can send them one.
    pub fn check_dm(&self, api: &Api, who: &str) -> io::Result<()> {
        let servers = || {
            let all = api.get("/users/@me/guilds").unwrap_or_default();
            list(&all).iter().filter_map(|one| one["id"].as_str().map(String::from)).collect()
        };
        match self.dms {
            Who::Nobody => Err(invalid("the user has DMs off")),
            _ if self.person(api, who, None, servers) => Ok(()),
            _ => Err(invalid("the user hasn't let you have DMs with them")),
        }
    }
}

#[cfg(test)]
impl Gate {
    pub fn only_people(people: &[&str]) -> Gate {
        let people = people.iter().map(|one| String::from(*one)).collect();
        Gate { who: Who::Listed, people, ..Gate::default() }
    }
}

/// The user's own ID.
pub fn you() -> Option<String> {
    ids(&setting("you")?).pop()
}

/// For anything else, the parent is only the heading it's under.
pub fn is_thread(channel: &Value) -> bool {
    matches!(channel["type"].as_u64(), Some(10..=12))
}

/// The IDs in what someone typed, however they're separated.
pub fn ids(text: &str) -> Vec<String> {
    let parts = text.split(|c: char| c.is_whitespace() || ",;<@!>".contains(c));
    parts.filter(|part| id(part).is_ok()).map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn gate(settings: &[(&str, &str)]) -> Gate {
        let settings: BTreeMap<_, _> = settings.iter().copied().collect();
        Gate::new(|key| settings.get(key).map(|value| value.to_string()))
    }

    #[test]
    fn keeps_to_places() {
        let open = gate(&[("channels", "10")]);
        assert!(open.place(Some("5"), "11", None) && open.place(None, "9", None));
        let api = Api::new("http://127.0.0.1:1", "t");
        assert!(open.check(&api, "11").is_ok());

        let some = gate(&[("dms", "no"), ("only", "11"), ("channels", "10")]);
        assert!(some.place(Some("5"), "10", None) && some.place(Some("5"), "11", None));
        assert!(some.place(Some("5"), "12", Some("11")), "a thread in one");
        assert!(!some.place(Some("5"), "13", Some("14")) && !some.place(None, "9", None));
        assert!(some.check(&api, "13").is_err(), "it can't tell where that is");

        let server = gate(&[("servers", "5\n6")]);
        assert!(server.place(Some("6"), "10", None) && !server.place(Some("7"), "10", None));
        assert!(server.place(None, "9", None), "a DM isn't in one");
        let both = gate(&[("servers", "5"), ("only", "10")]);
        assert!(both.place(Some("5"), "10", None) && !both.place(Some("5"), "11", None));
        assert!(!both.place(Some("7"), "10", None));
    }

    #[test]
    fn keeps_to_people() {
        let api = Api::new("http://127.0.0.1:1", "t");
        let role = json!({"roles": ["21", "20"]});
        let none = json!({"roles": []});
        // Whether 2 (the user), 3 (listed), 4 (with a role) and 5 are heard in servers, then in DMs.
        let heard = |settings: &[(&str, &str)]| {
            let gate = gate(&[&[("you", "2")], settings].concat());
            let person = |who, member| gate.person(&api, who, member, Vec::new);
            let place = ["2", "3", "4", "5"]
                .map(|who| person(who, Some(if who == "4" { &role } else { &none })) as u8);
            (place, ["2", "3", "5"].map(|who| person(who, None) as u8))
        };
        let lists = [("people", "<@3>"), ("roles", "20")];
        let with = |more: &[(&'static str, &'static str)]| heard(&[&lists, more].concat());
        assert_eq!(heard(&[]), ([1, 1, 1, 1], [1, 1, 1]));
        assert_eq!(heard(&[("who", "you")]), ([1, 0, 0, 0], [1, 0, 0]));
        assert_eq!(heard(&[("dms", "you")]), ([1, 1, 1, 1], [1, 0, 0]));
        assert_eq!(with(&[("who", "list")]), ([0, 1, 1, 0], [0, 1, 0]));
        assert_eq!(with(&[("who", "list"), ("dms", "you")]), ([0, 1, 1, 0], [1, 0, 0]));
        assert_eq!(with(&[("who", "anyone"), ("dms", "list")]), ([1, 1, 1, 1], [0, 1, 0]));
        assert_eq!(with(&[("who", "you"), ("dms", "no")]), ([1, 0, 0, 0], [0, 0, 0]));
        assert_eq!(with(&[("who", "anyone")]), ([0, 1, 1, 0], [0, 1, 0]), "an older one");
        assert_eq!(heard(&[("people", "robin")]), ([0, 0, 0, 0], [0, 0, 0]), "not an ID");
        let gate = gate(&[("who", "you")]);
        assert!(!gate.person(&api, "2", Some(&none), Vec::new), "no ID to go by");
    }
}
