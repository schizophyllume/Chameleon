//! Keeps an import helper away from another app's passwords and keys.

use crate::files::invalid;
use std::io;
use std::path::Path;

const FILES: [&str; 12] = [
    ".ssh",
    ".gnupg",
    "auth.json",
    "id_rsa",
    "id_ed25519",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    "cookies",
    "cookies.sqlite",
    "login data",
];
const ENDINGS: [&str; 7] = [".key", ".pem", ".p12", ".pfx", ".kdbx", ".enc", ".env"];
const PARTS: [&str; 5] = [".env", "client_secret", "credential", "password", "token"];
/// Not anything with these in its name, because surprises are secrets too.
const WHOLE: [&str; 3] = ["secret", "secrets", "vault"];
const CONFIG: [&str; 7] = ["yaml", "yml", "toml", "json", "ini", "conf", "cfg"];
const NAMES: [&str; 7] = ["key", "token", "secret", "password", "auth", "cookie", "credential"];

/// Refuses a file that usually holds keys. `path` is the real one, and only what's inside
/// `source` counts.
pub fn check(path: &Path, source: &Path) -> io::Result<()> {
    let source = source.canonicalize()?;
    let Ok(inside) = path.strip_prefix(source) else { return Ok(()) };
    for part in inside {
        let name = part.to_string_lossy().to_lowercase();
        if FILES.contains(&name.as_str())
            || ENDINGS.iter().any(|end| name.ends_with(end))
            || PARTS.iter().any(|part| name.contains(part))
            || name.split('.').next().is_some_and(|start| WHOLE.contains(&start))
        {
            return Err(invalid(format!(
                "\"{name}\" usually holds passwords or keys, so you can't open it. If it doesn't, \
                 the user can copy it out under another name"
            )));
        }
    }
    Ok(())
}

/// Settings files say how an app was set up, but can have keys and private addresses in them.
pub fn hide(path: &Path, text: String) -> String {
    let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    if !CONFIG.contains(&kind.as_str()) {
        return text;
    }
    let lines = text.lines().map(|line| {
        // Everything after the first, so it doesn't matter how the rest is written.
        let (name, value) = line.split_once([':', '=']).unwrap_or((line, ""));
        let low = name.to_lowercase();
        if value.trim().len() > 3 && NAMES.iter().any(|one| low.contains(one)) {
            return format!("{name}: (hidden)");
        }
        let is_key = |word: &str| {
            word.len() > 23
                && word.contains(|c: char| c.is_ascii_digit())
                && word.contains(|c: char| c.is_ascii_alphabetic())
                && word.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
        };
        if line.split([' ', '"', '\'', ',', ':', '=']).any(is_key) {
            return "(hidden)".into();
        }
        match line.find("://") {
            Some(at) => {
                let host = line[at + 3..].find(['/', '?', '"', '\'', ' ']);
                let end = host.map_or(line.len(), |host| at + 3 + host);
                let host = line[at + 3..end].rsplit('@').next().unwrap_or_default();
                format!("{}://{host}/(hidden)", &line[..at])
            }
            None => line.to_owned(),
        }
    });
    lines.collect::<Vec<_>>().join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn keeps_keys_out() {
        let folder = tempfile::tempdir().unwrap();
        // What's above it doesn't count.
        let source = folder.path().join("secret pond");
        fs::create_dir(&source).unwrap();
        let real = source.canonicalize().unwrap();
        for bad in [
            ".env",
            ".env.bak-setup",
            "auth.json",
            "Secrets/a.md",
            "secret.txt",
            "vault/x",
            "a.pem",
        ] {
            assert!(check(&real.join(bad), &source).is_err(), "{bad}");
        }
        for good in [
            "SOUL.md",
            "memories/MEMORY.md",
            "keepsakes/frog.png",
            "config.yaml",
            "xmas_secret/a.md",
        ] {
            assert!(check(&real.join(good), &source).is_ok(), "{good}");
        }
    }

    #[test]
    fn hides_them_in_settings() {
        let yaml = "name: pond\nurl: \"https://me:pw@moss.example/abc123/mcp\"\n  API_KEY: abc123\n\
                    \"Authorization\": \"Bearer abc123\"\ntoken:\n  - sk-abcdefgh1234567890abcdef\n";
        let hidden = hide(Path::new("config.yaml"), yaml.into());
        assert_eq!(
            hidden,
            "name: pond\nurl: \"https://moss.example/(hidden)\n  API_KEY: (hidden)\n\
             \"Authorization\": (hidden)\ntoken:\n(hidden)\n"
        );
        let notes = "The key: she likes moss.\n";
        assert_eq!(hide(Path::new("MEMORY.md"), notes.into()), notes);
    }
}
