//! The vault: keys that agents can use but not read. It runs under an account of its own, adds a
//! key to a request, sends it to the one site that key is for, and gives back the answer.
//!
//! The keyring kind sends requests the same way, but from the user's own account. See
//! docs/keys.md for what each one stops.

#[cfg(target_os = "linux")]
mod client;
#[cfg(target_os = "linux")]
mod install;
mod send;
#[cfg(target_os = "linux")]
mod serve;
mod site;

#[cfg(target_os = "linux")]
pub use client::{add, list, remove, send, state};
#[cfg(target_os = "linux")]
pub use serve::main;

pub use send::{hide, send_with};
use serde::{Deserialize, Serialize};
pub use site::{check_https, check_site};
use std::io;

/// Goes up when an installed vault is too old for this Chameleon.
pub const VERSION: u32 = 1;
/// The program that `pkexec` runs to install it, next to Chameleon's own.
pub const PROGRAM: &str = "chameleon-vault";

/// What a key is for. Never has the key itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Key {
    /// Such as `GOVEE_KEY`.
    pub name: String,
    /// The only place it's sent, such as `https://openapi.api.govee.com`.
    pub site: String,
    #[serde(default)]
    pub place: Place,
}

/// Where in a request the key goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    /// `before` goes in front of the key, such as `Bearer `.
    Header { name: String, before: String },
    /// At the end of the address, as `?name=key`.
    Address { name: String },
}

impl Default for Place {
    fn default() -> Place {
        Place::Header { name: "Authorization".into(), before: "Bearer ".into() }
    }
}

/// A request, without the key.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub method: String,
    /// The whole address, or everything after the site.
    pub address: String,
    pub headers: Vec<(String, String)>,
    #[serde(with = "as_text")]
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    #[serde(with = "as_text")]
    pub body: Vec<u8>,
}

/// Whether there's a vault here.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Only Linux with systemd can have one so far.
    CantHave,
    NotInstalled,
    /// It works, but this Chameleon needs a newer one.
    Old,
    Ready,
}

/// What the vault is asked. One question for each connection, as a line of JSON.
#[cfg(target_os = "linux")]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Ask {
    List,
    /// Only for a name that isn't taken, so nobody can point a key they can't read somewhere else.
    Add {
        key: Key,
        value: String,
    },
    Remove {
        name: String,
    },
    Send {
        name: String,
        call: Call,
    },
}

#[cfg(target_os = "linux")]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Answer {
    Keys { version: u32, keys: Vec<Key> },
    Done,
    Reply(Reply),
    Wrong(String),
}

pub fn check_name(name: &str) -> io::Result<()> {
    let plain = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
    let good = name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.chars().all(plain);
    // These change how every command works.
    let taken = ["PATH", "HOME", "SHELL", "USER", "BASH_ENV", "ENV", "IFS"].contains(&name)
        || name.starts_with("LD_")
        || name.starts_with("DYLD_");
    match good && !taken {
        true => Ok(()),
        false if taken => Err(invalid(format!("{name} already means something to every command"))),
        false => Err(invalid("a key's name is capital letters, numbers and _, such as GOVEE_KEY")),
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// Bytes, as base64.
mod as_text {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(bytes: &[u8], to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'a, D: Deserializer<'a>>(from: D) -> Result<Vec<u8>, D::Error> {
        STANDARD.decode(String::deserialize(from)?).map_err(D::Error::custom)
    }
}

/// Everywhere else, there's only the keyring kind.
#[cfg(not(target_os = "linux"))]
mod nowhere {
    use super::*;

    fn none<T>() -> io::Result<T> {
        Err(invalid("the vault needs Linux with systemd"))
    }
    pub fn state() -> State {
        State::CantHave
    }
    pub fn list() -> io::Result<Vec<Key>> {
        Ok(vec![])
    }
    pub fn add(_: &Key, _: &str) -> io::Result<()> {
        none()
    }
    pub fn remove(_: &str) -> io::Result<()> {
        none()
    }
    pub fn send(_: &str, _: Call) -> io::Result<Reply> {
        none()
    }
    pub fn main() -> std::process::ExitCode {
        eprintln!("error: the vault needs Linux with systemd");
        std::process::ExitCode::FAILURE
    }
}
#[cfg(not(target_os = "linux"))]
pub use nowhere::{add, list, main, remove, send, state};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_ones_a_command_can_use() {
        for good in ["GOVEE_KEY", "A", "X2"] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in ["", "govee", "2X", "A B", "A=B", "PATH", "LD_PRELOAD", "É"] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }
}
