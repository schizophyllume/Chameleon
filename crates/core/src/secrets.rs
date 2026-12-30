//! Keys, in the system keyring: Secret Service on Linux, Keychain on a Mac, Credential Manager on
//! Windows.

use std::io;

const SERVICE: &str = "chameleon";

fn entry(name: &str) -> io::Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, name).map_err(explain)
}

fn explain(error: keyring::Error) -> io::Error {
    io::Error::other(format!("the system keyring didn't work: {error}"))
}

pub fn get(name: &str) -> io::Result<Option<String>> {
    match entry(name)?.get_password() {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(explain(error)),
    }
}

pub fn set(name: &str, secret: &str) -> io::Result<()> {
    entry(name)?.set_password(secret).map_err(explain)
}

pub fn delete(name: &str) -> io::Result<()> {
    match entry(name)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(explain(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses the real keyring, so it only runs when asked: `cargo test -- --ignored`
    #[test]
    #[ignore = "uses the real system keyring"]
    fn saves_and_deletes() {
        let name = format!("test-{}", std::process::id());
        assert_eq!(get(&name).unwrap(), None);
        set(&name, "hush").unwrap();
        assert_eq!(get(&name).unwrap().as_deref(), Some("hush"));
        delete(&name).unwrap();
        assert_eq!(get(&name).unwrap(), None);
    }
}
