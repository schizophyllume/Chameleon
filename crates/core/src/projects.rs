//! Projects: folders of the user's where Claude Code or Codex work, a session at a time.
//!
//! Only Chameleon's record of each session is kept here. The folder itself is never touched.

use crate::files::{self, invalid};
use crate::profile::Home;
use chameleon_engine::work::{Coder, Freedom};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};
use std::{fs, io};

/// What a session runs on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct How {
    pub engine: Coder,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub freedom: Freedom,
}

/// `project.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    #[serde(skip_deserializing)]
    pub id: String,
    pub name: String,
    pub folder: PathBuf,
    /// The last one used, for the next session.
    pub how: How,
}

/// `session.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    #[serde(skip_deserializing)]
    pub id: String,
    pub title: String,
    /// Seconds since 1970.
    pub started: u64,
    /// The engine's own ID for the chat, once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
    pub how: How,
}

fn load<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    let text = fs::read_to_string(path);
    let text =
        text.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
    toml::from_str(&text).map_err(|error| invalid(format!("{}: {error}", path.display())))
}

fn save(path: &Path, value: &impl Serialize) -> io::Result<()> {
    files::write(path, &toml::to_string(value).map_err(io::Error::other)?)
}

impl Home {
    fn projects_folder(&self) -> PathBuf {
        self.path().join("projects")
    }

    fn project_folder(&self, id: &str) -> io::Result<PathBuf> {
        files::child(&self.projects_folder(), id)
    }

    pub fn session_folder(&self, project: &str, id: &str) -> io::Result<PathBuf> {
        files::child(&self.project_folder(project)?, id)
    }

    /// Everything said in a session.
    pub fn session_record(&self, project: &str, id: &str) -> io::Result<PathBuf> {
        Ok(self.session_folder(project, id)?.join("chat.jsonl"))
    }

    pub fn projects(&self) -> io::Result<Vec<Project>> {
        files::list(&self.projects_folder())?.iter().map(|id| self.project(id)).collect()
    }

    pub fn project(&self, id: &str) -> io::Result<Project> {
        let project: Project = load(&self.project_folder(id)?.join("project.toml"))?;
        Ok(Project { id: id.into(), ..project })
    }

    /// Adds a folder, or finds the project it already is. Returns its ID.
    pub fn add_project(&self, folder: &Path) -> io::Result<String> {
        let folder = std::path::absolute(folder)?;
        if !folder.is_dir() {
            return Err(invalid(format!("{} isn't a folder", folder.display())));
        }
        let projects = self.projects()?;
        if let Some(there) = projects.iter().find(|project| project.folder == folder) {
            return Ok(there.id.clone());
        }
        let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into_owned();
        let slug = files::slug(&name);
        let slug = if slug.is_empty() { "project".into() } else { slug };
        let mut id = slug.clone();
        let mut number = 2;
        while self.project_folder(&id)?.exists() {
            id = format!("{slug}-{number}");
            number += 1;
        }
        fs::create_dir_all(self.project_folder(&id)?)?;
        let how = How { engine: Coder::Claude, model: None, freedom: Freedom::Edit };
        let how = projects.last().map_or(how, |other| other.how.clone());
        self.save_project(&Project { id: id.clone(), name, folder, how })?;
        Ok(id)
    }

    pub fn save_project(&self, project: &Project) -> io::Result<()> {
        save(&self.project_folder(&project.id)?.join("project.toml"), project)
    }

    /// Forgets a project and what was said in its sessions. They have to be stopped first.
    pub fn remove_project(&self, id: &str) -> io::Result<()> {
        fs::remove_dir_all(self.project_folder(id)?)
    }

    /// The newest first.
    pub fn sessions(&self, project: &str) -> io::Result<Vec<Session>> {
        let mut ids = files::list(&self.project_folder(project)?)?;
        ids.retain(|id| id != "project.toml");
        ids.iter().rev().map(|id| self.session(project, id)).collect()
    }

    pub fn session(&self, project: &str, id: &str) -> io::Result<Session> {
        let session: Session = load(&self.session_folder(project, id)?.join("session.toml"))?;
        Ok(Session { id: id.into(), ..session })
    }

    /// Makes a session for the first thing the user said, and returns its ID. The next one starts
    /// the same way.
    pub fn start_session(&self, project: &str, how: How, said: &str) -> io::Result<String> {
        let id = self.new_session(project, how.clone(), said)?;
        self.save_project(&Project { how, ..self.project(project)? })?;
        Ok(id)
    }

    /// The same, without changing how the user's next one starts.
    pub fn new_session(&self, project: &str, how: How, said: &str) -> io::Result<String> {
        let project = self.project(project)?;
        let now = jiff::ZonedDateTime::now();
        let base = now.strftime("%Y-%m-%dT%H-%M-%S").to_string();
        let mut id = base.clone();
        let mut number = 2;
        while let Err(error) = fs::create_dir(self.session_folder(&project.id, &id)?) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            id = format!("{base}-{number}");
            number += 1;
        }
        let first = said.lines().map(str::trim).find(|line| !line.is_empty());
        let title = first.unwrap_or("New session").chars().take(120).collect();
        let started = now.timestamp().as_second().try_into().unwrap_or(0);
        let session = Session { id: id.clone(), title, started, chat: None, how };
        self.save_session(&project.id, &session)?;
        Ok(id)
    }

    pub fn save_session(&self, project: &str, session: &Session) -> io::Result<()> {
        save(&self.session_folder(project, &session.id)?.join("session.toml"), session)
    }

    /// The session has to be stopped first.
    pub fn remove_session(&self, project: &str, id: &str) -> io::Result<()> {
        fs::remove_dir_all(self.session_folder(project, id)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_projects_and_sessions() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path().join("home"));
        let pond = folder.path().join("My Pond");
        fs::create_dir(&pond).unwrap();
        assert!(home.projects().unwrap().is_empty());
        let id = home.add_project(&pond).unwrap();
        assert_eq!((id.as_str(), &home.add_project(&pond).unwrap()), ("my-pond", &id));
        assert!(home.add_project(&pond.join("nope")).is_err());

        let how = How { engine: Coder::Codex, model: Some("m".into()), freedom: Freedom::All };
        let first = home.start_session(&id, how.clone(), "\n Fix the reeds \nplease").unwrap();
        let second = home.start_session(&id, how.clone(), "").unwrap();
        assert_eq!(home.project(&id).unwrap().how, how, "the next one starts the same way");
        let other = How { engine: Coder::Claude, model: None, freedom: Freedom::Look };
        let quiet = home.new_session(&id, other, "").unwrap();
        assert_eq!(home.project(&id).unwrap().how, how, "that one didn't change it");
        home.remove_session(&id, &quiet).unwrap();
        let sessions = home.sessions(&id).unwrap();
        assert_eq!(sessions.iter().map(|s| &s.id).collect::<Vec<_>>(), [&second, &first]);
        assert_eq!(sessions[1].title, "Fix the reeds");

        let changed = Session { chat: Some("abc".into()), ..sessions[1].clone() };
        home.save_session(&id, &changed).unwrap();
        assert_eq!(home.session(&id, &first).unwrap(), changed);
        assert!(home.session(&id, "../../x").is_err());
        home.remove_session(&id, &first).unwrap();
        home.remove_project(&id).unwrap();
        assert!(home.projects().unwrap().is_empty() && pond.is_dir());
    }
}
