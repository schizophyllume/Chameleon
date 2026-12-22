//! What people are called, so nobody has to read or write `<@1234>`.

use chameleon_core::files;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Everyone who has said something or been mentioned, in a file that the connector and the
/// tools share.
pub struct People {
    file: PathBuf,
    /// Names by ID.
    names: BTreeMap<String, String>,
}

impl People {
    pub fn load(data: &Path) -> io::Result<People> {
        let file = data.join("people.json");
        let names = serde_json::from_str(&files::read(&file)?).unwrap_or_default();
        Ok(People { file, names })
    }

    /// Learns the names in a message. Returns what its author is called.
    pub fn meet(&mut self, message: &Value) -> io::Result<String> {
        let author = called(&message["author"], &message["member"]);
        let mentioned = message["mentions"].as_array().into_iter().flatten();
        let mentioned = mentioned.map(|user| (&user["id"], called(user, &user["member"])));
        let mut new = false;
        for (id, name) in mentioned.chain([(&message["author"]["id"], author.clone())]) {
            let Some(id) = id.as_str().filter(|_| !name.is_empty()) else { continue };
            new |= self.names.insert(id.into(), name.clone()).as_ref() != Some(&name);
        }
        if new {
            files::write(&self.file, &serde_json::to_string(&self.names)?)?;
        }
        Ok(author)
    }

    pub fn called(&self, id: &str) -> Option<&str> {
        self.names.get(id).map(String::as_str)
    }

    /// `<@1234>` as `@Robin`, and `<#5678>` as `#general`.
    pub fn readable(&self, text: &str, channel: impl Fn(&str) -> Option<String>) -> String {
        let mut said = String::new();
        let mut rest = text;
        while let Some(start) = rest.find('<') {
            said.push_str(&rest[..start]);
            rest = &rest[start..];
            let inside = rest.find('>').map(|end| (&rest[1..end], end + 1));
            let known = inside.and_then(|(inside, end)| {
                let name = if let Some(id) = inside.strip_prefix('#') {
                    format!("#{}", channel(id)?)
                } else if let Some(id) = inside.strip_prefix('@') {
                    format!("@{}", self.called(id.trim_start_matches('!'))?)
                } else {
                    // Custom emoji: `<:moss:123>`, or `<a:moss:123>` if it moves.
                    let name = inside.trim_start_matches('a').strip_prefix(':')?.split_once(':')?.0;
                    format!(":{name}:")
                };
                Some((name, end))
            });
            match known {
                Some((name, end)) => {
                    said.push_str(&name);
                    rest = &rest[end..];
                }
                None => {
                    said.push('<');
                    rest = &rest[1..];
                }
            }
        }
        said + rest
    }

    /// `@Robin` as `<@1234>`, for anyone who's known.
    pub fn address(&self, text: &str) -> String {
        let mut said = String::new();
        let mut rest = text;
        while let Some(start) = rest.find('@') {
            let (before, after) = (&rest[..start], &rest[start + 1..]);
            said.push_str(before);
            let starts = !before.ends_with(|c: char| c.is_alphanumeric() || c == '<');
            // The longest, so Ann doesn't get what's for Anna.
            let known = self.names.iter().filter(|(_, name)| starts && begins(after, name));
            match known.max_by_key(|(_, name)| name.len()) {
                Some((id, name)) => {
                    said.push_str(&format!("<@{id}>"));
                    rest = &after[name.len()..];
                }
                None => {
                    said.push('@');
                    rest = after;
                }
            }
        }
        said + rest
    }
}

fn begins(text: &str, name: &str) -> bool {
    text.strip_prefix(name).is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
}

/// What someone goes by there.
fn called(user: &Value, member: &Value) -> String {
    let names = [&member["nick"], &user["global_name"], &user["username"]];
    let name = names.into_iter().find_map(|name| name.as_str().filter(|name| !name.is_empty()));
    name.unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_instead_of_numbers() {
        let folder = tempfile::tempdir().unwrap();
        let mut people = People::load(folder.path()).unwrap();
        let message = json!({
            "author": {"id": "1", "username": "ann", "global_name": "Ann"},
            "member": {"nick": "Anna Bee"},
            "mentions": [{"id": "2", "username": "ann"}, {"id": "3", "username": "moth"}],
        });
        assert_eq!(people.meet(&message).unwrap(), "Anna Bee");
        let people = People::load(folder.path()).unwrap();
        let channel = |id: &str| (id == "9").then(|| "moss".to_owned());
        let text = "hi <@1> <@!3> in <#9> <:leaf:4> <a:hop:5> <@77> 1 < 2 <b>";
        let readable = "hi @Anna Bee @moth in #moss :leaf: :hop: <@77> 1 < 2 <b>";
        assert_eq!(people.readable(text, channel), readable);
        assert_eq!(
            people.address("@ann, @Anna Bee! me@moth.com @moths @moth"),
            "<@2>, <@1>! me@moth.com @moths <@3>"
        );
    }
}
