//! How many tokens an agent has used in their whole life.

use crate::files;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;

/// Saved as `usage.json` in the profile, so it moves with the agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    /// Seconds since 1970, when counting began.
    pub since: u64,
    /// All input, including cached input.
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

impl Tokens {
    /// Starts counting from now if nothing is saved. A damaged file is an error, because
    /// carrying on would replace the real count.
    pub fn load(profile: &Path, now: u64) -> io::Result<Tokens> {
        let path = profile.join("usage.json");
        match files::read(&path)?.as_str() {
            "" => Ok(Tokens { since: now, ..Tokens::default() }),
            text => serde_json::from_str(text)
                .map_err(|error| files::invalid(format!("{}: {error}", path.display()))),
        }
    }

    pub fn save(&self, profile: &Path) -> io::Result<()> {
        files::write(&profile.join("usage.json"), &serde_json::to_string(self)?)
    }

    pub fn add(&mut self, input: u64, cached: u64, output: u64) {
        self.input += input;
        self.cached += cached;
        self.output += output;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_counting_and_never_replaces_a_damaged_count() {
        let folder = tempfile::tempdir().unwrap();
        let mut tokens = Tokens::load(folder.path(), 100).unwrap();
        tokens.add(10, 4, 1);
        tokens.add(20, 8, 2);
        tokens.save(folder.path()).unwrap();
        let expected = Tokens { since: 100, input: 30, cached: 12, output: 3 };
        assert_eq!(Tokens::load(folder.path(), 999).unwrap(), expected);
        std::fs::write(folder.path().join("usage.json"), "{oops").unwrap();
        assert!(Tokens::load(folder.path(), 999).is_err());
    }
}
