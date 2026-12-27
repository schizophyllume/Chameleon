//! How the app looks, kept in `~/chameleon/theme.toml` so it's easy to edit or share.

use chameleon_core::profile::Home;
use serde::{Deserialize, Serialize};
use std::{fs, io};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub background: String,
    pub panel: String,
    pub text: String,
    pub muted: String,
    pub accent: String,
    /// The Yes and No buttons on a question. An empty `yes` is the accent.
    pub yes: String,
    pub no: String,
    /// How round corners are, in pixels. 0 is square.
    pub corners: u8,
    /// Any font on this computer. Empty is the system's own.
    pub font: String,
    pub code_font: String,
    pub text_size: u8,
    /// What the side panel shows about an agent. The rest is in their settings.
    pub side: Vec<String>,
    /// Whether the list shows how much of the user's plans is used.
    pub limits: bool,
}

impl Default for Theme {
    fn default() -> Theme {
        Theme {
            background: "#1c2521".into(),
            panel: "#131a17".into(),
            text: "#e8eee6".into(),
            muted: "#94a69b".into(),
            accent: "#a9d46f".into(),
            yes: String::new(),
            no: "#c93636".into(),
            corners: 14,
            font: String::new(),
            code_font: String::new(),
            text_size: 15,
            side: ["model", "effort", "heartbeat", "cache", "context", "tokens"]
                .map(String::from)
                .into(),
            limits: false,
        }
    }
}

impl Theme {
    pub fn load(home: &Home) -> io::Result<Theme> {
        let path = home.path().join("theme.toml");
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text)
                .map_err(|error| io::Error::other(format!("{}: {error}", path.display()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Theme::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, home: &Home) -> io::Result<()> {
        home.prepare()?;
        let text = toml::to_string(self).map_err(io::Error::other)?;
        fs::write(home.path().join("theme.toml"), text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_can_leave_things_out_but_not_misspell_them() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path());
        assert_eq!(Theme::load(&home).unwrap(), Theme::default());
        fs::write(folder.path().join("theme.toml"), "corners = 0\n").unwrap();
        let square = Theme { corners: 0, ..Theme::default() };
        assert_eq!(Theme::load(&home).unwrap(), square);
        fs::write(folder.path().join("theme.toml"), "cornres = 0\n").unwrap();
        assert!(Theme::load(&home).unwrap_err().to_string().contains("cornres"));
        square.save(&home).unwrap();
        assert_eq!(Theme::load(&home).unwrap(), square);
    }
}
