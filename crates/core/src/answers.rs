//! What an add-on asks the user for, such as a key, and what they answered. Answers are in
//! `profile.toml`. Secrets are in the system keyring, and the profile only says which entry.

use crate::addons::Addon;
use crate::files::invalid;
use crate::secrets;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

const KEPT: &str = "keyring:";

/// `[[settings]]` in `addon.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    pub id: String,
    pub name: String,
    pub about: Option<String>,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub optional: bool,
    /// For a choice. The first is what it is until the user picks.
    #[serde(default)]
    pub choices: Vec<Choice>,
    /// How to get it, a step at a time.
    #[serde(default)]
    pub steps: Vec<String>,
    pub link: Option<Link>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Text,
    Secret,
    /// A button. The add-on's `setup` does the signing in, and what it gets is a secret.
    SignIn,
    Choice,
    /// Any number of the options that `setup` finds.
    Pick,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Answer {
    One(String),
    Many(Vec<String>),
}

/// By the setting's ID.
pub type Answers = BTreeMap<String, Answer>;

impl Asked {
    pub fn check(&self) -> Result<(), String> {
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if self.id.is_empty() || !self.id.chars().all(plain) {
            return Err(format!("the setting \"{}\" needs a plain lowercase id", self.id));
        }
        if self.kind == Kind::Choice && self.choices.is_empty() {
            return Err(format!("the setting \"{}\" has no choices", self.id));
        }
        if self.link.as_ref().is_some_and(|link| !link.url.starts_with("https://")) {
            return Err(format!("the link for \"{}\" has to start with https://", self.id));
        }
        Ok(())
    }

    fn is_secret(&self) -> bool {
        matches!(self.kind, Kind::Secret | Kind::SignIn)
    }

    fn is_needed(&self) -> bool {
        !self.optional && !matches!(self.kind, Kind::Choice | Kind::Pick)
    }
}

impl Answer {
    fn is_empty(&self) -> bool {
        match self {
            Answer::One(one) => one.trim().is_empty(),
            Answer::Many(all) => all.is_empty(),
        }
    }

    /// Its name in the keyring, if that's where it is.
    fn entry(&self) -> Option<&str> {
        match self {
            Answer::One(one) => one.strip_prefix(KEPT),
            Answer::Many(_) => None,
        }
    }

    /// The answer itself. A list has one on each line. Can wait for the user's keyring.
    pub fn read(&self) -> io::Result<String> {
        match (self, self.entry()) {
            (_, Some(entry)) => secrets::get(entry)?
                .ok_or_else(|| invalid("it isn't in the system keyring any more. Add it again")),
            (Answer::One(one), None) => Ok(one.clone()),
            (Answer::Many(all), None) => Ok(all.join("\n")),
        }
    }

    /// Changes a secret where it is, for one that runs out and is replaced.
    pub fn renew(&self, secret: &str) -> io::Result<()> {
        let entry = self.entry().ok_or_else(|| invalid("that isn't in the keyring"))?;
        secrets::set(entry, secret)
    }

    pub fn forget(&self) -> io::Result<()> {
        self.entry().map_or(Ok(()), secrets::delete)
    }
}

impl Addon {
    /// The first thing it needs that isn't there.
    pub fn lacks(&self, answers: &Answers) -> Option<&str> {
        let settings = self.about.settings.iter().filter(|asked| asked.is_needed());
        let mut lacking = settings.filter(|one| answers.get(&one.id).is_none_or(Answer::is_empty));
        lacking.next().map(|asked| asked.name.as_str())
    }

    /// `SETTING_...` for each one that's answered, for its commands.
    pub fn told(&self, answers: &Answers) -> io::Result<Vec<(String, String)>> {
        let mut told = vec![];
        for asked in &self.about.settings {
            let value = match answers.get(&asked.id).filter(|answer| !answer.is_empty()) {
                Some(answer) => answer.read().map_err(|error| {
                    io::Error::new(error.kind(), format!("{}: {error}", asked.name))
                })?,
                None => match asked.choices.first() {
                    Some(first) => first.id.clone(),
                    None => continue,
                },
            };
            told.push((format!("SETTING_{}", asked.id.to_uppercase()), value));
        }
        Ok(told)
    }

    /// `old` with what's new. A secret that's left out stays as it was.
    pub fn merge(&self, old: &Answers, new: Answers) -> Answers {
        let known = |id: &String| self.about.settings.iter().find(|asked| asked.id == *id);
        let mut all = old.clone();
        for (id, answer) in new {
            match known(&id) {
                Some(asked) if answer.is_empty() && asked.is_secret() => {}
                Some(_) if answer.is_empty() => drop(all.remove(&id)),
                Some(_) => drop(all.insert(id, answer)),
                None => {}
            }
        }
        all.retain(|id, _| known(id).is_some());
        all
    }

    /// Moves secrets into the keyring, each to a new entry, so other people's stay as they are.
    pub fn keep_secrets(&self, mut answers: Answers) -> io::Result<Answers> {
        for asked in self.about.settings.iter().filter(|asked| asked.is_secret()) {
            let Some(answer) = answers.get_mut(&asked.id) else { continue };
            let Answer::One(secret) = &*answer else { continue };
            if answer.entry().is_some() {
                continue;
            }
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            let entry = format!("{}/{}/{:x}", self.id, asked.id, now.as_nanos());
            secrets::set(&entry, secret.trim())?;
            *answer = Answer::One(format!("{KEPT}{entry}"));
        }
        Ok(answers)
    }
}

/// Takes the secrets in `old` that `new` doesn't use out of the keyring.
pub fn forget_replaced(old: &Answers, new: &Answers) -> io::Result<()> {
    let gone = |(id, answer): &(&String, &Answer)| new.get(*id) != Some(*answer);
    old.iter().filter(gone).try_for_each(|(_, answer)| answer.forget())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bell() -> Addon {
        let about = toml::from_str(
            r#"
            name = "Bell"
            about = ""
            [[settings]]
            id = "key"
            name = "Key"
            kind = "secret"
            [[settings]]
            id = "tone"
            name = "Tone"
            kind = "choice"
            choices = [{ id = "ding", name = "Ding" }, { id = "dong", name = "Dong" }]
            [[settings]]
            id = "doors"
            name = "Doors"
            kind = "pick""#,
        );
        Addon { id: "bell".into(), folder: "bell".into(), about: about.unwrap() }
    }

    #[test]
    fn says_what_is_missing_and_what_it_is() {
        let bell = bell();
        let one = |text: &str| Answer::One(text.into());
        assert_eq!(bell.lacks(&Answers::new()), Some("Key"));
        let doors = Answer::Many(vec!["a".into(), "b".into()]);
        let new = Answers::from([("key".into(), one("k")), ("doors".into(), doors)]);
        let answers = bell.merge(&Answers::new(), new);
        assert_eq!(bell.lacks(&answers), None);
        let told = [("SETTING_KEY", "k"), ("SETTING_TONE", "ding"), ("SETTING_DOORS", "a\nb")];
        let told = told.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(bell.told(&answers).unwrap(), told);

        let new = [("key", one("")), ("doors", Answer::Many(vec![])), ("other", one("x"))];
        let new = new.map(|(id, answer)| (id.to_owned(), answer)).into();
        let merged = bell.merge(&answers, new);
        assert_eq!(merged, Answers::from([("key".into(), one("k"))]), "only a secret stays");
    }

    /// Uses the real keyring, so it only runs when asked: `cargo test -- --ignored`
    #[test]
    #[ignore = "uses the real system keyring"]
    fn keeps_secrets_out_of_the_profile() {
        let given = Answers::from([("key".into(), Answer::One("hush".into()))]);
        let kept = bell().keep_secrets(given).unwrap();
        assert!(!format!("{kept:?}").contains("hush"));
        assert_eq!(kept["key"].read().unwrap(), "hush");
        kept["key"].renew("shh").unwrap();
        assert_eq!(kept["key"].read().unwrap(), "shh");
        forget_replaced(&kept, &Answers::new()).unwrap();
        assert!(kept["key"].read().is_err());
    }
}
