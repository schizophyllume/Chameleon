//! The vault itself. systemd starts one of these for each question, under the vault's own
//! account, with the connection as its input. Nothing here ever gives a key back.

use crate::{Answer, Ask, Key, VERSION, check_https, check_name, install, invalid, send_with};
use rustix::net::sockopt::socket_peercred;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, Permissions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// A request can have a file in it, and base64 makes it longer.
const LONGEST: u64 = crate::send::MOST * 4 / 3 + 100_000;
const MOST_KEYS: usize = 500;
const LONGEST_KEY: usize = 16_000;

#[derive(Serialize, Deserialize)]
struct Kept {
    #[serde(flatten)]
    key: Key,
    value: String,
}

pub fn main() -> ExitCode {
    let step = std::env::args().nth(1);
    let done = match step.as_deref() {
        Some("install") => install::install(),
        Some("remove") => install::remove(),
        Some("serve") => serve(),
        _ => Err(invalid("chameleon-vault install | remove. Both need an admin.")),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> io::Result<()> {
    let connection = io::stdin().as_fd().try_clone_to_owned()?;
    // From the kernel, so nobody can say they're someone else.
    let who = socket_peercred(&connection)?.uid.as_raw();
    let folder = std::env::var_os("STATE_DIRECTORY");
    let folder = PathBuf::from(folder.ok_or_else(|| invalid("systemd has to start this"))?);
    let mut connection = File::from(connection);
    let mut line = vec![];
    BufReader::new((&connection).take(LONGEST)).read_until(b'\n', &mut line)?;
    let answer = match serde_json::from_slice(&line) {
        Ok(question) => {
            answer(&folder, who, question).unwrap_or_else(|error| Answer::Wrong(error.to_string()))
        }
        // Without what was wrong, because that can have part of a key in it.
        Err(_) => Answer::Wrong("the vault didn't understand that, or it was too long".into()),
    };
    let mut said = serde_json::to_vec(&answer)?;
    said.push(b'\n');
    connection.write_all(&said)
}

fn answer(folder: &Path, who: u32, question: Ask) -> io::Result<Answer> {
    // Each user has their own. Held until the end, so two changes at once don't lose one.
    let lock = File::create(folder.join(format!("{who}.lock")))?;
    lock.lock()?;
    let file = folder.join(format!("{who}.json"));
    let mut all: Vec<Kept> = match std::fs::read(&file) {
        Ok(text) => serde_json::from_slice(&text)
            .map_err(|_| invalid("the vault's file is damaged, so it can't be opened"))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => vec![],
        Err(error) => return Err(error),
    };
    match question {
        Ask::List => {
            let keys = all.into_iter().map(|kept| kept.key).collect();
            return Ok(Answer::Keys { version: VERSION, keys });
        }
        Ask::Send { name, call } => {
            drop(lock);
            let kept = all.iter().find(|kept| kept.key.name == name);
            let kept = kept.ok_or_else(|| invalid(format!("there's no {name} in the vault")))?;
            return send_with(&kept.key, &kept.value, call).map(Answer::Reply);
        }
        Ask::Add { mut key, value } => {
            check_name(&key.name)?;
            key.site = check_https(&key.site)?;
            if all.iter().any(|kept| kept.key.name == key.name) {
                return Err(invalid(format!("there's already a {}. Remove it first", key.name)));
            }
            if value.is_empty() || value.len() > LONGEST_KEY || all.len() >= MOST_KEYS {
                return Err(invalid("that key is empty or too long, or the vault is full"));
            }
            all.push(Kept { key, value });
        }
        Ask::Remove { name } => all.retain(|kept| kept.key.name != name),
    }
    let new = folder.join(format!("{who}.new"));
    let mut open = OpenOptions::new();
    let mut writing = open.write(true).create(true).truncate(true).mode(0o600).open(&new)?;
    writing.set_permissions(Permissions::from_mode(0o600))?;
    writing.write_all(&serde_json::to_vec(&all)?)?;
    writing.sync_all()?;
    std::fs::rename(new, file)?;
    Ok(Answer::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Call, Place};

    #[test]
    fn keeps_keys_apart_and_never_gives_one_back() {
        let folder = tempfile::tempdir().unwrap();
        let ask = |who, question| match answer(folder.path(), who, question) {
            Ok(answer) => serde_json::to_string(&answer).unwrap(),
            Err(error) => format!("wrong: {error}"),
        };
        let key = |site: &str| Key {
            name: "POND_KEY".into(),
            site: site.into(),
            place: Place::default(),
        };
        let add = |site: &str| Ask::Add { key: key(site), value: "hush-hush".into() };
        assert!(ask(1, add("http://192.168.1.5")).contains("only sends keys to https"));
        assert_eq!(ask(1, add("pond.example")), "\"done\"");
        assert!(ask(1, add("evil.example")).contains("already"), "it can't be pointed elsewhere");
        let all = ask(1, Ask::List);
        assert!(all.contains("https://pond.example") && !all.contains("hush"), "{all}");
        assert!(!ask(2, Ask::List).contains("POND"), "someone else's");
        let send = |address: &str| Ask::Send {
            name: "POND_KEY".into(),
            call: Call { method: "GET".into(), address: address.into(), ..Call::default() },
        };
        assert!(ask(1, send("https://evil.example/")).contains("only goes to"));
        assert!(ask(2, send("/")).contains("there's no POND_KEY"));
        let mode = |name: &str| folder.path().join(name).metadata().unwrap().permissions().mode();
        assert_eq!(mode("1.json") & 0o777, 0o600);
        assert_eq!(ask(1, Ask::Remove { name: "POND_KEY".into() }), "\"done\"");
        assert!(!ask(1, Ask::List).contains("POND"));
    }
}
