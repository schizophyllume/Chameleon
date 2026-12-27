//! The user's own keys that agents can use. Most are used for them: a request goes out with the
//! key in it, and only the answer comes back. One that a program has to hold is handed over.
//!
//! `keys.toml` says who can use which. The keys are in the vault or the system keyring.

use crate::files::{self, invalid};
use crate::profile::Home;
use crate::secrets;
use chameleon_vault as vault;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
pub use vault::{Call, Key, Place, Reply, State, hide};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserKey {
    pub name: String,
    /// IDs of who can use it.
    #[serde(default)]
    pub agents: Vec<String>,
    /// The only place it's sent. None if it's handed to their commands instead.
    pub site: Option<String>,
    #[serde(default)]
    pub place: Place,
    /// Where it is in the system keyring. None if it's in the vault.
    pub entry: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    key: Vec<UserKey>,
}

/// A key as the user adds it.
#[derive(Deserialize)]
pub struct New {
    pub name: String,
    pub site: Option<String>,
    #[serde(default)]
    pub place: Place,
    #[serde(default)]
    pub agents: Vec<String>,
}

impl UserKey {
    fn key(&self) -> io::Result<Key> {
        let site = self.site.clone().ok_or_else(|| invalid("that key isn't sent anywhere"))?;
        Ok(Key { name: self.name.clone(), site, place: self.place.clone() })
    }

    pub fn is_handed_over(&self) -> bool {
        self.site.is_none()
    }
}

fn load(home: &Home) -> io::Result<Vec<UserKey>> {
    let path = home.path().join("keys.toml");
    let file: File = toml::from_str(&files::read(&path)?)
        .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
    Ok(file.key)
}

fn save(home: &Home, key: Vec<UserKey>) -> io::Result<()> {
    home.prepare()?;
    let text = toml::to_string(&File { key }).map_err(io::Error::other)?;
    files::write(&home.path().join("keys.toml"), &text)
}

/// Every key. What the vault says about its own counts, because an agent could change the file.
pub fn all(home: &Home) -> io::Result<Vec<UserKey>> {
    let mut all = load(home)?;
    let kept = vault::list()?;
    all.retain(|one| one.entry.is_some() || kept.iter().any(|key| key.name == one.name));
    for key in kept {
        // A name can be in both if it was added from another Chameleon folder.
        match all.iter_mut().find(|one| one.name == key.name) {
            Some(one) if one.entry.is_none() => {
                (one.site, one.place) = (Some(key.site), key.place);
            }
            Some(_) => {}
            None => all.push(UserKey {
                name: key.name,
                agents: vec![],
                site: Some(key.site),
                place: key.place,
                entry: None,
            }),
        }
    }
    all.sort_by(|one, other| one.name.cmp(&other.name));
    Ok(all)
}

pub fn vault() -> State {
    vault::state()
}

/// The ones someone can use.
pub fn of(home: &Home, agent: &str) -> io::Result<Vec<UserKey>> {
    let mut all = load(home)?;
    all.retain(|key| key.agents.iter().any(|id| id == agent));
    Ok(all)
}

/// Keeps a new key: in the vault if there is one and the key only goes to an https:// site, or
/// else in the keyring. Can wait for the user's keyring.
pub fn add(home: &Home, new: New, value: &str) -> io::Result<()> {
    vault::check_name(&new.name)?;
    let value = value.trim();
    if value.is_empty() || value.contains(['\n', '\r', '\0']) {
        return Err(invalid("a key is one line of text"));
    }
    if all(home)?.iter().any(|key| key.name == new.name) {
        return Err(invalid(format!("there's already a {}. Remove it first", new.name)));
    }
    let site = new.site.filter(|site| !site.trim().is_empty());
    let site = site.map(|site| vault::check_site(&site)).transpose()?;
    let mut key =
        UserKey { name: new.name, agents: new.agents, site, place: new.place, entry: None };
    // The key first, so there's never a name without one.
    let fits = key.site.as_deref().is_some_and(|site| vault::check_https(site).is_ok());
    match fits && vault::state() == State::Ready {
        true => vault::add(&key.key()?, value)?,
        false => key.entry = Some(keep(&key.name, value)?),
    }
    let mut keys = load(home)?;
    keys.retain(|one| one.name != key.name);
    keys.push(key.clone());
    save(home, keys).inspect_err(|_| drop(forget(&key)))
}

/// Puts a key in the keyring, and says where.
fn keep(name: &str, value: &str) -> io::Result<String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let entry = format!("keys/{name}/{:x}", now.as_nanos());
    secrets::set(&entry, value).map(|()| entry)
}

fn forget(key: &UserKey) -> io::Result<()> {
    match &key.entry {
        Some(entry) => secrets::delete(entry),
        None => vault::remove(&key.name),
    }
}

pub fn remove(home: &Home, name: &str) -> io::Result<()> {
    if let Some(key) = all(home)?.iter().find(|key| key.name == name) {
        forget(key)?;
    }
    let mut keys = load(home)?;
    keys.retain(|key| key.name != name);
    save(home, keys)
}

/// Changes who can use a key.
pub fn give(home: &Home, name: &str, agents: Vec<String>) -> io::Result<()> {
    let mut all = all(home)?;
    let key = all.iter_mut().find(|key| key.name == name);
    key.ok_or_else(|| invalid(format!("there's no {name}")))?.agents = agents;
    save(home, all)
}

/// For someone who's being deleted.
pub(crate) fn leave(home: &Home, agent: &str) -> io::Result<()> {
    let mut keys = load(home)?;
    if keys.iter().all(|key| !key.agents.iter().any(|id| id == agent)) {
        return Ok(());
    }
    keys.iter_mut().for_each(|key| key.agents.retain(|id| id != agent));
    save(home, keys)
}

/// Moves every key it can from the keyring to the vault. Returns the ones that have to stay.
pub fn move_to_vault(home: &Home) -> io::Result<Vec<String>> {
    let mut stay = vec![];
    for key in load(home)? {
        let Some(entry) = &key.entry else { continue };
        if key.site.as_deref().is_none_or(|site| vault::check_https(site).is_err()) {
            stay.push(key.name);
            continue;
        }
        vault::add(&key.key()?, &value(&key)?)?;
        let mut keys = load(home)?;
        let kept = keys.iter_mut().filter(|one| one.name == key.name);
        kept.for_each(|one| one.entry = None);
        save(home, keys)?;
        secrets::delete(entry)?;
    }
    Ok(stay)
}

fn value(key: &UserKey) -> io::Result<String> {
    let entry = key.entry.as_ref().ok_or_else(|| invalid("the vault doesn't give keys back"))?;
    let value = secrets::get(entry)?;
    value.ok_or_else(|| {
        invalid(format!(
            "{} isn't in the system keyring any more. Remove it and add it again",
            key.name
        ))
    })
}

/// Sends a request with a key that someone can use.
pub fn send(home: &Home, agent: &str, name: &str, call: Call) -> io::Result<Reply> {
    let keys = of(home, agent)?;
    let key = keys.iter().find(|key| key.name == name && !key.is_handed_over());
    let key = key.ok_or_else(|| invalid(format!("you have no key called \"{name}\"")))?;
    match key.entry {
        Some(_) => vault::send_with(&key.key()?, &value(key)?, call),
        None => vault::send(name, call),
    }
}

/// Names and values, and what's wrong with any that are missing.
pub type HandedOver = (Vec<(String, String)>, Vec<String>);

/// The ones that are handed to someone's commands.
pub fn handed_over(home: &Home, agent: &str) -> io::Result<HandedOver> {
    let (mut keys, mut problems) = (vec![], vec![]);
    for key in of(home, agent)?.into_iter().filter(UserKey::is_handed_over) {
        match value(&key) {
            Ok(value) => keys.push((key.name, value)),
            Err(error) => problems.push(error.to_string()),
        }
    }
    Ok((keys, problems))
}

/// What's in a `.env` file, without the values.
#[derive(Debug, PartialEq, Serialize)]
pub struct Found {
    pub name: String,
    /// Whether its name sounds like one.
    pub is_key: bool,
    /// Whether there's already one with that name.
    pub taken: bool,
    /// Where it goes, if Chameleon knows the name.
    pub site: Option<&'static str>,
    pub place: Place,
}

/// Looks for keys to bring in from a `.env` file.
pub fn look(home: &Home, file: &Path) -> io::Result<Vec<Found>> {
    let all = all(home)?;
    let found = variables(file)?.into_iter().map(|(name, _)| {
        let (site, place) = known(&name).unzip();
        Found {
            is_key: ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|part| name.contains(part)),
            taken: all.iter().any(|key| key.name == name),
            site,
            place: place.unwrap_or_default(),
            name,
        }
    });
    let found: Vec<_> = found.collect();
    match found.is_empty() {
        true => Err(invalid("there are no keys in that file. It should have lines like NAME=key")),
        false => Ok(found),
    }
}

/// Brings in the ones the user picked. The file stays as it is.
pub fn bring(home: &Home, file: &Path, picked: Vec<New>) -> io::Result<()> {
    let mut values = variables(file)?;
    for new in picked {
        let at = values.iter().position(|(name, _)| *name == new.name);
        let at = at.ok_or_else(|| invalid(format!("{} isn't in that file any more", new.name)))?;
        let (name, value) = values.swap_remove(at);
        add(home, new, &value)
            .map_err(|error| io::Error::new(error.kind(), format!("{name}: {error}")))?;
    }
    Ok(())
}

/// How to bring some of a file's keys in for one agent without asking where each goes. The ones
/// with names Chameleon knows only go there. The rest are handed to their commands, as they were
/// in the old app.
pub fn plan(home: &Home, file: &Path, agent: &str, names: &[&str]) -> io::Result<Plan> {
    let (all, found) = (all(home)?, look(home, file)?);
    let mut plan = Plan::default();
    for name in names {
        let one = found.iter().find(|one| one.name == *name);
        let one = one.ok_or_else(|| invalid(format!("there's no {name} in that file")))?;
        match all.iter().find(|key| key.name == one.name) {
            Some(key) if key.agents.iter().any(|id| id == agent) => {}
            Some(key) => plan.share.push(key.clone()),
            None => plan.new.push(New {
                name: one.name.clone(),
                site: one.site.map(String::from),
                place: one.place.clone(),
                agents: vec![agent.into()],
            }),
        }
    }
    Ok(plan)
}

#[derive(Default)]
pub struct Plan {
    pub new: Vec<New>,
    /// The user has these already, but the agent can't use them yet.
    pub share: Vec<UserKey>,
}

/// Every `NAME=value`, in order. If a name is there twice, the last one counts.
fn variables(file: &Path) -> io::Result<Vec<(String, String)>> {
    let mut found: Vec<(String, String)> = vec![];
    for line in std::fs::read_to_string(file)?.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((name, value)) = line.split_once('=') else { continue };
        let (name, value) = (name.trim(), value.trim());
        let quoted = ['"', '\''].into_iter().find(|quote| value.starts_with(*quote));
        let value = match quoted {
            Some(quote) => value[1..].split(quote).next(),
            None => value.split(" #").next(),
        };
        let value = value.unwrap_or_default().trim();
        if vault::check_name(name).is_err() || value.is_empty() || value.starts_with('#') {
            continue;
        }
        found.retain(|(other, _)| other != name);
        found.push((name.into(), value.into()));
    }
    Ok(found)
}

/// Where well-known keys go, by the start of their name.
pub fn known(name: &str) -> Option<(&'static str, Place)> {
    const BEARER: (&str, &str) = ("Authorization", "Bearer ");
    const KNOWN: [(&str, &str, (&str, &str)); 11] = [
        ("ANTHROPIC", "https://api.anthropic.com", ("x-api-key", "")),
        ("BRAVE", "https://api.search.brave.com", ("X-Subscription-Token", "")),
        ("DISCORD", "https://discord.com/api", ("Authorization", "Bot ")),
        ("ELEVENLABS", "https://api.elevenlabs.io", ("xi-api-key", "")),
        ("GEMINI", "https://generativelanguage.googleapis.com", ("x-goog-api-key", "")),
        ("GITHUB", "https://api.github.com", BEARER),
        ("GOVEE", "https://openapi.api.govee.com", ("Govee-API-Key", "")),
        ("GROQ", "https://api.groq.com", BEARER),
        ("HF_", "https://huggingface.co", BEARER),
        ("OPENAI", "https://api.openai.com", BEARER),
        ("OPENROUTER", "https://openrouter.ai", BEARER),
    ];
    let known = KNOWN.iter().find(|(start, ..)| name.starts_with(start));
    known.map(|(_, site, (header, before))| {
        (*site, Place::Header { name: header.to_string(), before: before.to_string() })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_env_file() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(".env");
        let text = "# Mine\nGOVEE_API_KEY=old\nexport GOVEE_API_KEY = \"a#b\" # lights\nEMPTY=\n\
                    #OFF_KEY=x\nPOND_TOKEN=abc=d # moss\nMODE=fast\nlower=1\nPATH=/x\nN='it' \n\
                    LATER= # nothing\n";
        std::fs::write(&file, text).unwrap();
        let found = variables(&file).unwrap();
        let expected =
            [("GOVEE_API_KEY", "a#b"), ("POND_TOKEN", "abc=d"), ("MODE", "fast"), ("N", "it")];
        let expected = expected.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(found, expected);
        let govee = known("GOVEE_API_KEY").unwrap();
        assert_eq!(govee.0, "https://openapi.api.govee.com");
        assert_eq!(known("POND_TOKEN"), None);
    }

    #[test]
    fn only_those_with_a_key_can_use_it() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path());
        let key = |name: &str, site: Option<&str>| UserKey {
            name: name.into(),
            agents: vec!["fern".into()],
            site: site.map(String::from),
            place: Place::default(),
            entry: Some("nowhere".into()),
        };
        let keys = vec![key("POND_KEY", Some("https://pond.example")), key("HELD", None)];
        save(&home, keys).unwrap();
        let send = |agent: &str, name: &str| {
            let call = Call { method: "GET".into(), ..Call::default() };
            super::send(&home, agent, name, call).unwrap_err().to_string()
        };
        assert!(send("moth", "POND_KEY").contains("no key called"));
        assert!(send("fern", "HELD").contains("no key called"), "it isn't sent anywhere");
        assert_eq!(of(&home, "fern").unwrap().len(), 2);
        assert_eq!(handed_over(&home, "moth").unwrap(), (vec![], vec![]));
        leave(&home, "fern").unwrap();
        assert!(of(&home, "fern").unwrap().is_empty());
    }

    /// Uses the real keyring, so it only runs when asked: `cargo test -- --ignored`
    #[test]
    #[ignore = "uses the real system keyring"]
    fn keeps_a_key_out_of_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path());
        let new = || New {
            name: "FROG_KEY".into(),
            site: None,
            place: Place::default(),
            agents: vec!["fern".into()],
        };
        add(&home, new(), " hush ").unwrap();
        assert!(add(&home, new(), "x").is_err(), "taken");
        let text = std::fs::read_to_string(folder.path().join("keys.toml")).unwrap();
        assert!(!text.contains("hush"));
        let (held, _) = handed_over(&home, "fern").unwrap();
        assert_eq!(held, [("FROG_KEY".to_owned(), "hush".to_owned())]);
        remove(&home, "FROG_KEY").unwrap();
        assert!(all(&home).unwrap().is_empty());
    }
}
