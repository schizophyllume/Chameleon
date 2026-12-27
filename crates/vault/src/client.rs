//! Asking the installed vault.

use crate::{Answer, Ask, Call, Key, Reply, State, VERSION, invalid};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

/// Only an admin can put something here, so nobody can pose as the vault.
pub(crate) const SOCKET: &str = "/run/chameleon-vault.sock";

fn socket() -> PathBuf {
    std::env::var_os("CHAMELEON_VAULT").map_or(SOCKET.into(), PathBuf::from)
}

fn ask(question: &Ask) -> io::Result<Answer> {
    let explain = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => invalid("the vault isn't installed"),
        kind => io::Error::new(kind, format!("the vault didn't answer: {error}")),
    };
    let mut stream = UnixStream::connect(socket()).map_err(explain)?;
    let mut line = serde_json::to_vec(question)?;
    line.push(b'\n');
    // It can refuse something too long before all of it is there, and says so.
    let sent = stream.write_all(&line);
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).and(sent.or(Ok(()))).map_err(explain)?;
    match serde_json::from_str(&answer) {
        Ok(Answer::Wrong(why)) => Err(invalid(why)),
        Ok(answer) => Ok(answer),
        Err(_) => Err(io::Error::other(
            "the vault stopped before it answered. `journalctl -u 'chameleon-vault@*'` says why",
        )),
    }
}

fn odd<T>() -> io::Result<T> {
    Err(io::Error::other("the vault said something this Chameleon doesn't understand"))
}

pub fn state() -> State {
    if !std::path::Path::new("/run/systemd/system").exists() && !socket().exists() {
        return State::CantHave;
    }
    if !socket().exists() {
        return State::NotInstalled;
    }
    match ask(&Ask::List) {
        Ok(Answer::Keys { version, .. }) if version >= VERSION => State::Ready,
        _ => State::Old,
    }
}

/// Every key the user has in it. None if it isn't installed.
pub fn list() -> io::Result<Vec<Key>> {
    if !socket().exists() {
        return Ok(vec![]);
    }
    match ask(&Ask::List)? {
        Answer::Keys { keys, .. } => Ok(keys),
        _ => odd(),
    }
}

pub fn add(key: &Key, value: &str) -> io::Result<()> {
    match ask(&Ask::Add { key: key.clone(), value: value.into() })? {
        Answer::Done => Ok(()),
        _ => odd(),
    }
}

pub fn remove(name: &str) -> io::Result<()> {
    match ask(&Ask::Remove { name: name.into() })? {
        Answer::Done => Ok(()),
        _ => odd(),
    }
}

pub fn send(name: &str, call: Call) -> io::Result<Reply> {
    match ask(&Ask::Send { name: name.into(), call })? {
        Answer::Reply(reply) => Ok(reply),
        _ => odd(),
    }
}
