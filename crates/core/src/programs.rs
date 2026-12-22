//! Programs the user turns on and off from Chameleon, in `~/chameleon/programs.toml`.

use crate::files::{self, invalid};
use crate::profile::Home;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

/// It's either a `service` or something to `start`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Program {
    pub name: String,
    /// One of the user's own systemd services.
    pub service: Option<String>,
    /// A command that starts it.
    pub start: Option<String>,
    /// Where that command runs. Usually the user's home folder.
    pub folder: Option<PathBuf>,
    /// What the program is called once it's running. Only for commands that hand over to
    /// something else and finish, such as asking Steam to open a game.
    pub process: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    program: Vec<Program>,
}

pub fn load(home: &Home) -> io::Result<Vec<Program>> {
    let path = home.path().join("programs.toml");
    let explain = |error: String| invalid(format!("{}: {error}", path.display()));
    let file: File =
        toml::from_str(&files::read(&path)?).map_err(|error| explain(error.to_string()))?;
    check(&file.program).map_err(|error| explain(error.to_string()))?;
    Ok(file.program)
}

pub fn save(home: &Home, program: Vec<Program>) -> io::Result<()> {
    check(&program)?;
    home.prepare()?;
    let text = toml::to_string(&File { program }).map_err(io::Error::other)?;
    files::write(&home.path().join("programs.toml"), &text)
}

fn check(programs: &[Program]) -> io::Result<()> {
    let mut names = BTreeSet::new();
    for Program { name, service, start, folder, process } in programs {
        let blank =
            |text: &Option<String>| text.as_ref().is_some_and(|text| text.trim().is_empty());
        if files::slug(name).is_empty() {
            return Err(invalid("a program needs a name with a letter or number in it"));
        }
        if !names.insert(files::slug(name)) {
            return Err(invalid(format!("there's already a program called {name}")));
        }
        if service.is_some() == start.is_some() || blank(service) || blank(start) {
            return Err(invalid(format!("{name} needs a service or a command to start it")));
        }
        if service.is_some() && (folder.is_some() || process.is_some()) {
            return Err(invalid(format!("{name} is a service, so it can't have more settings")));
        }
        if blank(process) {
            return Err(invalid(format!("{name}'s process can't be empty")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_good_ones_and_refuses_the_rest() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("home"));
        assert!(load(&home).unwrap().is_empty());
        let radio = Program {
            name: "Radio".into(),
            service: Some("radio.service".into()),
            ..Program::default()
        };
        let game = Program {
            name: "Game".into(),
            start: Some("steam steam://rungameid/1".into()),
            process: Some("Game.exe".into()),
            ..Program::default()
        };
        save(&home, vec![radio.clone(), game.clone()]).unwrap();
        assert_eq!(load(&home).unwrap(), [radio.clone(), game.clone()]);

        let both = Program { name: "Both".into(), start: game.start.clone(), ..radio.clone() };
        let neither = Program { name: "Neither".into(), ..Program::default() };
        let twice = Program { name: "radio!".into(), ..radio.clone() };
        for bad in [both, neither, twice] {
            assert!(save(&home, vec![radio.clone(), bad]).is_err());
        }
        assert_eq!(load(&home).unwrap().len(), 2, "nothing bad was saved");
    }
}
